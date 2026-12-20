// `b00t status` probes many tools that are legitimately absent on a fresh host.
// Probe stderr must not leak into the dashboard, and `b00t status | head` must
// not panic on the closed pipe.

use std::process::{Command, Stdio};
use tempfile::TempDir;

fn fixture() -> TempDir {
    let dir = TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("absent.cli.toml"),
        r#"
[b00t]
name = "absent"
type = "cli"
hint = "tool that is not installed"
version = "b00t-no-such-tool --version"
"#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("absent-script.bash.toml"),
        r#"
[b00t]
name = "absent-script"
type = "bash"
hint = "script that is not installed"
script = "/bin/true"
version = "; b00t-no-such-script-tool"
"#,
    )
    .unwrap();
    dir
}

fn status_command(dir: &TempDir) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_b00t-cli"));
    cmd.arg("--path").arg(dir.path()).arg("status");
    cmd
}

#[test]
fn status_does_not_leak_probe_stderr() {
    let dir = fixture();
    let out = status_command(&dir).output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);

    assert!(out.status.success(), "status failed: {stderr}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("absent"));
    assert!(
        !stderr.contains("b00t-no-such"),
        "probe stderr leaked: {stderr}"
    );
}

#[test]
fn status_survives_closed_stdout() {
    let dir = fixture();
    let mut child = status_command(&dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Close the read end before the child writes anything.
    drop(child.stdout.take());
    let out = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);

    assert!(!stderr.contains("panicked"), "status panicked: {stderr}");
    assert!(out.status.success(), "status failed: {stderr}");
}
