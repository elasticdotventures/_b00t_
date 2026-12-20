//! Advisory CPU/memory admission ledger shared by all agents on a node.
//!
//! Model: the operator declares a node *budget* (the slice of the box agents
//! may collectively use). An agent asks for a lease before heavy work; the
//! ledger grants it iff `sum(live leases) + request <= budget`. Leases carry a
//! TTL and the holder pid; expired or dead-pid leases are reaped on every
//! access, so a crashed agent cannot leak budget for longer than its TTL.
//!
//! Admission is cooperative (agents that skip it are not stopped); actual
//! enforcement of a granted lease is done by `limits.rs`.

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

/// Node-wide budget for agent workloads. `cpu_milli` = 1000 per core.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Budget {
    pub mem_mb: u64,
    pub cpu_milli: u64,
}

impl Budget {
    /// `B00T_NODE_MEM_MB` / `B00T_NODE_CPU_MILLI`, else conservative defaults.
    pub fn from_env() -> Self {
        let get = |k: &str, d: u64| {
            std::env::var(k)
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(d)
        };
        Budget {
            mem_mb: get("B00T_NODE_MEM_MB", 8192),
            cpu_milli: get("B00T_NODE_CPU_MILLI", 4000),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseRequest {
    pub nick: String,
    /// Holder pid. `None` = TTL-only lease (holder renews or it expires);
    /// use this when the requesting process is a short-lived CLI.
    #[serde(default)]
    pub pid: Option<u32>,
    pub mem_mb: u64,
    pub cpu_milli: u64,
    pub ttl_s: i64,
    #[serde(default)]
    pub purpose: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lease {
    pub id: String,
    pub nick: String,
    #[serde(default)]
    pub pid: Option<u32>,
    pub mem_mb: u64,
    pub cpu_milli: u64,
    #[serde(default)]
    pub purpose: String,
    pub granted_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum LeaseError {
    #[error("denied: want mem={want_mem}MB cpu={want_cpu}m, free mem={free_mem}MB cpu={free_cpu}m")]
    Denied {
        want_mem: u64,
        want_cpu: u64,
        free_mem: u64,
        free_cpu: u64,
    },
    #[error("no such lease {0}")]
    Unknown(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ledger {
    pub budget: Budget,
    #[serde(default)]
    pub leases: Vec<Lease>,
    #[serde(default)]
    pub seq: u64,
}

impl Ledger {
    pub fn new(budget: Budget) -> Self {
        Ledger {
            budget,
            leases: vec![],
            seq: 0,
        }
    }

    pub fn used(&self) -> (u64, u64) {
        self.leases
            .iter()
            .fold((0, 0), |(m, c), l| (m + l.mem_mb, c + l.cpu_milli))
    }

    pub fn free(&self) -> (u64, u64) {
        let (m, c) = self.used();
        (
            self.budget.mem_mb.saturating_sub(m),
            self.budget.cpu_milli.saturating_sub(c),
        )
    }

    /// Drop leases that expired or whose holder pid is gone. Returns reaped leases.
    pub fn reap(&mut self, now: DateTime<Utc>, alive: impl Fn(u32) -> bool) -> Vec<Lease> {
        let (keep, gone): (Vec<_>, Vec<_>) = self
            .leases
            .drain(..)
            .partition(|l| l.expires_at > now && l.pid.is_none_or(&alive));
        self.leases = keep;
        gone
    }

    pub fn request(&mut self, req: &LeaseRequest, now: DateTime<Utc>) -> Result<Lease, LeaseError> {
        let (free_mem, free_cpu) = self.free();
        if req.mem_mb > free_mem || req.cpu_milli > free_cpu {
            return Err(LeaseError::Denied {
                want_mem: req.mem_mb,
                want_cpu: req.cpu_milli,
                free_mem,
                free_cpu,
            });
        }
        self.seq += 1;
        let lease = Lease {
            id: format!("{}-{}", req.nick, self.seq),
            nick: req.nick.clone(),
            pid: req.pid,
            mem_mb: req.mem_mb,
            cpu_milli: req.cpu_milli,
            purpose: req.purpose.clone(),
            granted_at: now,
            expires_at: now + Duration::seconds(req.ttl_s.max(1)),
        };
        self.leases.push(lease.clone());
        Ok(lease)
    }

    pub fn renew(&mut self, id: &str, ttl_s: i64, now: DateTime<Utc>) -> Result<Lease, LeaseError> {
        let l = self
            .leases
            .iter_mut()
            .find(|l| l.id == id)
            .ok_or_else(|| LeaseError::Unknown(id.into()))?;
        l.expires_at = now + Duration::seconds(ttl_s.max(1));
        Ok(l.clone())
    }

    pub fn release(&mut self, id: &str) -> Result<Lease, LeaseError> {
        let i = self
            .leases
            .iter()
            .position(|l| l.id == id)
            .ok_or_else(|| LeaseError::Unknown(id.into()))?;
        Ok(self.leases.remove(i))
    }
}

/// Best-effort liveness probe (`kill -0 <pid>`); POSIX on Linux + macOS.
/// EPERM ("not permitted": live pid owned by another user) counts as alive.
pub fn pid_alive(pid: u32) -> bool {
    match std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .output()
    {
        Ok(o) if o.status.success() => true,
        Ok(o) => String::from_utf8_lossy(&o.stderr)
            .to_ascii_lowercase()
            .contains("not permitted"),
        Err(_) => true, // can't probe → assume alive; TTL still bounds it
    }
}

/// Lease id → valid systemd unit-name fragment (`[A-Za-z0-9_-]`).
pub fn unit_safe(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Run `f` on the on-disk ledger under an exclusive flock on `lock_path`,
/// reaping first and persisting atomically (tmp + rename) afterwards.
pub fn with_ledger<T>(
    json_path: &Path,
    lock_path: &Path,
    default_budget: Budget,
    f: impl FnOnce(&mut Ledger) -> T,
) -> io::Result<(T, Vec<Lease>)> {
    if let Some(p) = lock_path.parent() {
        fs::create_dir_all(p)?;
    }
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(lock_path)?;
    lock.lock()?;
    let mut ledger = match fs::read_to_string(json_path) {
        Ok(s) => match serde_json::from_str(&s) {
            Ok(l) => l,
            Err(e) => {
                // torn/corrupt ledger must not wedge every agent: quarantine + restart
                let bad =
                    json_path.with_extension(format!("json.corrupt-{}", Utc::now().timestamp()));
                let _ = fs::rename(json_path, &bad);
                eprintln!(
                    "⚠️ b00t-node: corrupt lease ledger ({e}); moved to {}",
                    bad.display()
                );
                Ledger::new(default_budget)
            }
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ledger::new(default_budget),
        Err(e) => return Err(e),
    };
    // budget is operator config (env), not ledger state: re-apply on every access
    ledger.budget = default_budget;
    let reaped = ledger.reap(Utc::now(), pid_alive);
    let out = f(&mut ledger);
    let tmp = json_path.with_extension("json.tmp");
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(&serde_json::to_vec_pretty(&ledger).map_err(io::Error::other)?)?;
        f.sync_all()?; // durable before rename: a crash never leaves a torn ledger
    }
    fs::rename(&tmp, json_path)?;
    lock.unlock()?;
    Ok((out, reaped))
}
