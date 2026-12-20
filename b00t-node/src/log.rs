//! `~/.b00t/node` layout + daily JSONL channel logs.
//!
//! ```text
//! $B00T_NODE_HOME (default ~/.b00t/node)
//! ├── irc/<chan>/<YYYY-MM-DD>.jsonl     channel scrollback (UTC day)
//! ├── irc/dm/<nick>/<YYYY-MM-DD>.jsonl  direct messages, keyed by recipient
//! ├── leases.json                       lease ledger (see lease.rs)
//! └── leases.lock                       flock target guarding leases.json
//! ```
//! The channel log is BOTH the audit log and the broker-less transport: when
//! NATS is down, agents `tail -F` the channel file.

use crate::irc::{Channel, Line, Target};
use chrono::{NaiveDate, Utc};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct NodeHome {
    pub root: PathBuf,
}

impl NodeHome {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        NodeHome { root: root.into() }
    }

    /// `B00T_NODE_HOME` → `$HOME/.b00t/node`.
    pub fn from_env() -> Self {
        if let Ok(p) = std::env::var("B00T_NODE_HOME")
            && !p.is_empty()
        {
            return Self::new(p);
        }
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        Self::new(Path::new(&home).join(".b00t").join("node"))
    }

    pub fn channel_dir(&self, ch: &Channel) -> PathBuf {
        self.root.join("irc").join(ch.token())
    }

    fn target_dir(&self, t: &Target) -> PathBuf {
        match t {
            Target::Channel(c) => self.channel_dir(c),
            Target::Nick(n) => self.root.join("irc").join("dm").join(n.as_str()),
        }
    }

    pub fn day_file(&self, t: &Target, day: NaiveDate) -> PathBuf {
        self.target_dir(t)
            .join(format!("{}.jsonl", day.format("%Y-%m-%d")))
    }

    pub fn leases_json(&self) -> PathBuf {
        self.root.join("leases.json")
    }
    pub fn leases_lock(&self) -> PathBuf {
        self.root.join("leases.lock")
    }

    /// Append one line to its day file under an exclusive flock.
    /// Returns the file written.
    pub fn append(&self, line: &Line) -> io::Result<PathBuf> {
        let path = self.day_file(&line.target, line.ts.date_naive());
        fs::create_dir_all(path.parent().expect("day file has parent"))?;
        let mut f = OpenOptions::new().create(true).append(true).open(&path)?;
        // 🤓 O_APPEND alone is atomic only up to PIPE_BUF on some FSes; the
        // flock makes long bodies safe for concurrent writers (std ≥1.89).
        f.lock()?;
        let mut buf = line.to_json();
        buf.push('\n');
        let r = f.write_all(buf.as_bytes()).and_then(|_| f.flush());
        f.unlock()?;
        r.map(|_| path)
    }

    /// Last `n` parseable lines of a target's day log (malformed lines skipped).
    pub fn tail(&self, t: &Target, day: NaiveDate, n: usize) -> io::Result<Vec<Line>> {
        let path = self.day_file(t, day);
        let f = match File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(e),
        };
        let lines: Vec<Line> = BufReader::new(f)
            .lines()
            .map_while(Result::ok)
            .filter_map(|l| serde_json::from_str(&l).ok())
            .collect();
        let skip = lines.len().saturating_sub(n);
        Ok(lines.into_iter().skip(skip).collect())
    }

    pub fn tail_today(&self, t: &Target, n: usize) -> io::Result<Vec<Line>> {
        self.tail(t, Utc::now().date_naive(), n)
    }

    /// Delete day files strictly older than `keep_days` before `today`.
    /// Returns removed paths. Only touches `irc/**/YYYY-MM-DD.jsonl`.
    pub fn prune(&self, today: NaiveDate, keep_days: i64) -> io::Result<Vec<PathBuf>> {
        let cutoff = today - chrono::Duration::days(keep_days);
        let mut removed = vec![];
        let mut stack = vec![self.root.join("irc")];
        while let Some(dir) = stack.pop() {
            let rd = match fs::read_dir(&dir) {
                Ok(rd) => rd,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            for ent in rd {
                let ent = ent?;
                let p = ent.path();
                let ft = ent.file_type()?; // does not follow symlinks
                if ft.is_symlink() {
                    continue;
                }
                if ft.is_dir() {
                    stack.push(p);
                    continue;
                }
                let day = p
                    .file_name()
                    .and_then(|s| s.to_str())
                    .and_then(|s| s.strip_suffix(".jsonl"))
                    .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok());
                if matches!(day, Some(d) if d < cutoff) {
                    fs::remove_file(&p)?;
                    removed.push(p);
                }
            }
        }
        removed.sort();
        Ok(removed)
    }
}
