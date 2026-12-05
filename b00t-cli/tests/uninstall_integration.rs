//! Integration tests for `b00t-cli uninstall`, driven through the real binary.
//!
//! # 🤓 These MUST live under `tests/` (an integration-test target), not in a
//!   `#[cfg(test)]` module inside `src/`. Cargo only exports the
//!   `CARGO_BIN_EXE_<name>` env vars to integration tests, examples and
//!   benches -- never to lib/bin unit-test targets -- and assert_cmd >= 2.2
//!   hard-panics on `Command::cargo_bin("b00t-cli")` when that var is unset
//!   ("`CARGO_BIN_EXE_b00t-cli` is unset ... move it to an integration test").
//!   CI installs an unpinned cargo-nextest; the same tests passed on #1366
//!   (2026-10-25) and failed on #1367/#1368/#1369 (2026-12) from the same
//!   merge base, so the runner-side toolchain changed, not this code.

use assert_cmd::Command;
use std::fs;
use tempfile::TempDir;

fn write_uninstall_datum(dir: &TempDir, name: &str, script: &str) {
    let content = format!(
        "[b00t]\nname = {:?}\ntype = \"cli\"\nhint = \"test\"\nuninstall = {:?}\n",
        name, script
    );
    fs::write(dir.path().join(format!("{}.cli.toml", name)), content).unwrap();
}

#[test]
fn test_uninstall_command_not_found() {
    let dir = TempDir::new().unwrap();
    let mut cmd = Command::cargo_bin("b00t-cli").unwrap();
    cmd.args([
        "--path",
        dir.path().to_str().unwrap(),
        "uninstall",
        "--yes",
        "nonexistent",
    ]);
    let output = cmd.output().unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("not found"), "got: {}", stderr);
}

#[test]
fn test_uninstall_command_executes() {
    let dir = TempDir::new().unwrap();
    let marker = dir.path().join("removed.txt");
    write_uninstall_datum(&dir, "mytool", &format!("touch {}", marker.display()));
    let mut cmd = Command::cargo_bin("b00t-cli").unwrap();
    cmd.args([
        "--path",
        dir.path().to_str().unwrap(),
        "uninstall",
        "--yes",
        "mytool",
    ]);
    cmd.assert().success();
    assert!(marker.exists());
}
