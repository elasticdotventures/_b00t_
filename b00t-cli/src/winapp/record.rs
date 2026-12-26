//! One JSON line per invocation of the runner.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};

/// What one invocation did.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Record {
    pub time: String,
    pub app: String,
    pub command: String,
    pub args: Vec<String>,
    pub exit_code: i32,
    pub duration_ms: u128,
    pub transcript: Option<String>,
    pub session: Option<String>,
}

/// Add `record` to the log at `path` as one line.
pub fn append(path: &Path, record: &Record) -> Result<()> {
    let failed = || {
        format!(
            "{}: record: expected to append to {}",
            record.app,
            path.display()
        )
    };
    let mut line = serde_json::to_string(record).with_context(failed)?;
    line.push('\n');
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).with_context(failed)?;
    }
    // One write, so concurrent invocations do not interleave within a line.
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    // Arguments are logged, so a new log is readable by its owner only.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
        .open(path)
        .and_then(|mut log| log.write_all(line.as_bytes()))
        .with_context(failed)
}

/// `$B00T_WINAPP_LOG`, else `$HOME/.b00t/winapp/invocations.jsonl`.
pub fn log_path() -> PathBuf {
    match std::env::var_os("B00T_WINAPP_LOG") {
        Some(path) => PathBuf::from(path),
        None => PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
            .join(".b00t/winapp/invocations.jsonl"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(exit_code: i32) -> Record {
        Record {
            time: "2026-12-23T10:00:00Z".to_string(),
            app: "kicad".to_string(),
            command: "run".to_string(),
            args: vec!["a b".to_string(), "two\nlines".to_string()],
            exit_code,
            duration_ms: 12,
            transcript: None,
            session: Some("s1".to_string()),
        }
    }

    #[cfg(unix)]
    #[test]
    fn append_creates_a_log_only_the_owner_can_read() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("invocations.jsonl");
        append(&path, &record(0)).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn append_writes_one_json_line_per_record() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new/deeper/invocations.jsonl");
        append(&path, &record(0)).unwrap();
        append(&path, &record(7)).unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.ends_with('\n'));
        let records: Vec<Record> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(records.len(), 2);
        assert!(records.iter().all(|r| r.app == "kicad"));
        assert_eq!(records[1].exit_code, 7);
    }
}
