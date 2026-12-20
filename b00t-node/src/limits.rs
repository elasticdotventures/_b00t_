//! Lease → OS enforcement argv. Pure functions: callers exec the result.
//!
//! | OS    | mechanism                                   | memory | cpu  |
//! |-------|---------------------------------------------|--------|------|
//! | Linux | `systemd-run --user --scope` (cgroup v2)    | hard   | hard |
//! | macOS | `taskpolicy -c <clamp>` (QoS clamp)         | none ⚠️ | soft |
//! | other | passthrough                                 | none   | none |
//!
//! ⚠️ macOS has no public per-process-tree hard memory cap (Apple DTS,
//! developer.apple.com/forums/thread/856087); `RLIMIT_AS` is unreliable on
//! Apple silicon. The lease is still admission-controlled; overruns are
//! detected by RSS sampling (spec §5.4), not by the kernel.

use crate::lease::{Lease, unit_safe};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Linux,
    MacOs,
    Other,
}

impl Os {
    pub fn current() -> Self {
        match std::env::consts::OS {
            "linux" => Os::Linux,
            "macos" => Os::MacOs,
            _ => Os::Other,
        }
    }
}

/// macOS QoS clamp chosen from requested CPU share: small asks stay
/// `utility`, anything ≥ 2 cores is pushed to `background` so the
/// interactive user (and other agents) keep the P-cores.
pub fn macos_clamp(cpu_milli: u64) -> &'static str {
    if cpu_milli >= 2000 {
        "background"
    } else {
        "utility"
    }
}

/// Linux: can this shell reach a systemd user manager? (`systemd-run --user`
/// fails in containers, CI, ssh sessions without linger.)
pub fn systemd_user_available() -> bool {
    std::process::Command::new("systemctl")
        .args(["--user", "show-environment"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Enforcement OS for this host; Linux degrades to passthrough when no user
/// manager exists. Returns (os, degraded_reason).
pub fn effective_os() -> (Os, Option<&'static str>) {
    match Os::current() {
        Os::Linux if !systemd_user_available() => (
            Os::Other,
            Some("no systemd user manager; running UNENFORCED"),
        ),
        os => (os, None),
    }
}

pub fn enforce_argv(os: Os, lease: &Lease, cmd: &[String]) -> Vec<String> {
    let mut v: Vec<String> = match os {
        Os::Linux => {
            let mem = lease.mem_mb.max(16); // MemoryMax=0 would OOM-kill instantly
            let high = mem * 9 / 10;
            vec![
                "systemd-run".into(),
                "--user".into(),
                "--scope".into(),
                "--quiet".into(),
                format!("--unit=b00t-lease-{}", unit_safe(&lease.id)),
                "-p".into(),
                format!("MemoryHigh={high}M"),
                "-p".into(),
                format!("MemoryMax={mem}M"),
                "-p".into(),
                "MemorySwapMax=0".into(),
                "-p".into(),
                // CPUQuota is % of ONE cpu: 1500 milli → 150%
                format!("CPUQuota={}%", (lease.cpu_milli / 10).max(1)),
                "--".into(),
            ]
        }
        Os::MacOs => vec![
            "taskpolicy".into(),
            "-c".into(),
            macos_clamp(lease.cpu_milli).into(),
        ],
        Os::Other => vec![],
    };
    v.extend(cmd.iter().cloned());
    v
}
