//! All access to Windows goes through [`Host`].

use anyhow::{Context, Result, anyhow, bail};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Result of a program run to completion.
#[derive(Debug, Clone)]
pub struct Captured {
    /// Exit code; -1 when the program was ended by a signal.
    pub code: i32,
    pub stdout: String,
}

/// The Windows machine as seen from WSL.
pub trait Host {
    fn to_wsl(&self, win: &str) -> Result<PathBuf>;
    fn to_win(&self, wsl: &Path) -> Result<String>;
    fn exists(&self, p: &Path) -> bool;
    /// Names of the directories in `p`; empty when `p` is absent.
    fn subdirs(&self, p: &Path) -> Vec<String>;
    /// The text of a file; `None` when it does not exist.
    fn read(&self, p: &Path) -> Result<Option<String>>;
    /// Run and collect stdout; stderr is discarded.
    fn capture(&self, exe: &Path, args: &[String]) -> Result<Captured>;
    /// Like `capture`, but a program still running after `limit` is ended and
    /// reported as an error. Only that program is ended, not ones it started.
    fn capture_within(&self, exe: &Path, args: &[String], limit: Duration) -> Result<Captured>;
    /// Like `capture`, but stderr is passed through to the caller's.
    fn capture_showing_stderr(&self, exe: &Path, args: &[String]) -> Result<Captured>;
    /// Run with stdout and stderr passed through; returns the exit code.
    fn stream(&self, exe: &Path, args: &[String]) -> Result<i32>;
    /// New empty directory that Windows programs can write to.
    fn temp_dir(&self) -> Result<tempfile::TempDir>;
}

/// Windows reached through WSL interop.
pub struct WslHost;

/// Stdin is closed: Windows programs would otherwise consume the caller's.
fn command(exe: &Path, args: &[String]) -> Command {
    let mut command = Command::new(exe);
    command.args(args).stdin(Stdio::null());
    command
}

fn wslpath(flag: &str, path: &str) -> Result<String> {
    let out = command(Path::new("wslpath"), &[flag.to_string(), path.to_string()])
        .output()
        .context("cannot run wslpath")?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr);
        let why: Vec<&str> = why.split_whitespace().collect();
        bail!("wslpath {flag} '{path}' failed: {}", why.join(" "));
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .trim_end_matches(['\r', '\n'])
        .to_string())
}

/// Run to completion; stderr is discarded unless `command` says otherwise.
fn collect(mut command: Command, exe: &Path) -> Result<Captured> {
    let out = command
        .output()
        .with_context(|| format!("cannot run {}", exe.display()))?;
    Ok(Captured {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
    })
}

/// `collect` with a deadline. Ending a Windows program's interop process ends
/// the Windows process too.
fn collect_within(mut command: Command, exe: &Path, limit: Duration) -> Result<Captured> {
    let cannot = || format!("cannot run {}", exe.display());
    let deadline = Instant::now() + limit;
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .with_context(cannot)?;
    let mut pipe = child.stdout.take().expect("stdout is piped");
    let (send, receive) = mpsc::channel();
    // Not joined: a process the program started may hold the pipe open.
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = pipe.read_to_end(&mut bytes).map(|_| bytes);
        let _ = send.send(read);
    });
    let stdout = receive.recv_timeout(limit);
    // Stdout can close before the program exits.
    let status = loop {
        if let Some(status) = child.try_wait().with_context(cannot)? {
            break Some(status);
        }
        if Instant::now() >= deadline {
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let (Some(status), Ok(stdout)) = (status, stdout) else {
        // Fails when the program has already exited.
        let _ = child.kill();
        child.wait().with_context(cannot)?;
        bail!(
            "no answer within {} s from {}",
            limit.as_secs(),
            exe.display()
        );
    };
    Ok(Captured {
        code: status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&stdout.with_context(cannot)?).into_owned(),
    })
}

/// `ancestor_win` followed by the components of `rest`, `\`-separated.
fn join_missing(ancestor_win: &str, rest: &Path) -> String {
    let mut joined = ancestor_win.trim_end_matches('\\').to_string();
    for part in rest.components().filter(|c| *c != Component::CurDir) {
        joined.push('\\');
        joined.push_str(&part.as_os_str().to_string_lossy());
    }
    joined
}

fn utf8(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| anyhow!("path is not UTF-8: {}", path.display()))
}

impl Host for WslHost {
    fn to_wsl(&self, win: &str) -> Result<PathBuf> {
        wslpath("-u", win).map(PathBuf::from)
    }

    fn to_win(&self, wsl: &Path) -> Result<String> {
        if wsl.exists() {
            return wslpath("-w", utf8(wsl)?);
        }
        // wslpath -w rejects missing paths: convert what exists, append the rest.
        let full = std::path::absolute(wsl)
            .with_context(|| format!("cannot resolve {}", wsl.display()))?;
        let ancestor = full
            .ancestors()
            .find(|a| a.exists())
            .ok_or_else(|| anyhow!("no part of {} exists", full.display()))?;
        let rest = full.strip_prefix(ancestor)?;
        Ok(join_missing(&wslpath("-w", utf8(ancestor)?)?, rest))
    }

    fn exists(&self, p: &Path) -> bool {
        p.exists()
    }

    fn subdirs(&self, p: &Path) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(p) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter(|entry| entry.path().is_dir())
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect()
    }

    fn read(&self, p: &Path) -> Result<Option<String>> {
        match std::fs::read_to_string(p) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("cannot read {}", p.display())),
        }
    }

    fn capture(&self, exe: &Path, args: &[String]) -> Result<Captured> {
        collect(command(exe, args), exe)
    }

    fn capture_within(&self, exe: &Path, args: &[String], limit: Duration) -> Result<Captured> {
        collect_within(command(exe, args), exe, limit)
    }

    fn capture_showing_stderr(&self, exe: &Path, args: &[String]) -> Result<Captured> {
        let mut command = command(exe, args);
        command.stderr(Stdio::inherit());
        collect(command, exe)
    }

    fn stream(&self, exe: &Path, args: &[String]) -> Result<i32> {
        let status = command(exe, args)
            .status()
            .with_context(|| format!("cannot run {}", exe.display()))?;
        Ok(status.code().unwrap_or(-1))
    }

    fn temp_dir(&self) -> Result<tempfile::TempDir> {
        let args = ["/c", "echo", "%TEMP%"].map(String::from);
        let out = self.capture(Path::new("cmd.exe"), &args)?;
        let win = out.stdout.trim();
        if out.code != 0 || win.is_empty() || win.contains('%') {
            bail!("cmd.exe did not report %TEMP%");
        }
        let parent = self.to_wsl(win)?;
        tempfile::Builder::new()
            .prefix("winapp-")
            .tempdir_in(&parent)
            .with_context(|| format!("cannot create a directory in {}", parent.display()))
    }
}

#[cfg(test)]
pub(crate) use fake::FakeHost;

#[cfg(test)]
mod fake {
    use super::*;
    use std::cell::RefCell;
    use std::collections::{HashMap, HashSet, VecDeque};

    /// What the next program run does.
    #[derive(Default)]
    pub(crate) struct Reply {
        pub code: i32,
        pub stdout: &'static str,
        /// Files to create in the newest temp dir while the program "runs".
        pub creates: &'static [&'static str],
    }

    /// Maps `C:\` to `/c/` and any other WSL path to `W:\`.
    #[derive(Default)]
    pub(crate) struct FakeHost {
        /// WSL paths under `/c/` that exist.
        pub present: HashSet<PathBuf>,
        /// Directories under `/c/` that exist but hold nothing.
        pub folders: HashSet<PathBuf>,
        /// Contents of files under `/c/`.
        pub files: HashMap<PathBuf, String>,
        /// Programs that cannot be started.
        pub unrunnable: HashSet<PathBuf>,
        /// Programs that never finish a run that has a deadline.
        pub hangs: HashSet<PathBuf>,
        /// Index into `calls` and deadline of each such run.
        pub limits: RefCell<Vec<(usize, Duration)>>,
        pub replies: RefCell<VecDeque<Reply>>,
        pub calls: RefCell<Vec<(PathBuf, Vec<String>)>>,
        pub temp_dirs: RefCell<Vec<PathBuf>>,
        /// File names in the newest temp dir when each program started.
        pub seen: RefCell<Vec<Vec<String>>>,
        /// Indices into `calls` of the captures that passed stderr through.
        pub shown_stderr: RefCell<Vec<usize>>,
    }

    impl FakeHost {
        pub fn reply(&self, code: i32, stdout: &'static str, creates: &'static [&'static str]) {
            self.replies.borrow_mut().push_back(Reply {
                code,
                stdout,
                creates,
            });
        }

        fn run(&self, exe: &Path, args: &[String]) -> Result<Reply> {
            self.calls
                .borrow_mut()
                .push((exe.to_path_buf(), args.to_vec()));
            if self.unrunnable.contains(exe) {
                return Err(anyhow::anyhow!("cannot run {}", exe.display()));
            }
            let reply = self
                .replies
                .borrow_mut()
                .pop_front()
                .ok_or_else(|| anyhow::anyhow!("unexpected run of {}", exe.display()))?;
            let mut seen = Vec::new();
            if let Some(dir) = self.temp_dirs.borrow().last()
                && dir.exists()
            {
                for entry in std::fs::read_dir(dir)? {
                    seen.push(entry?.file_name().to_string_lossy().into_owned());
                }
                for name in reply.creates {
                    std::fs::write(dir.join(name), "made")?;
                }
            }
            self.seen.borrow_mut().push(seen);
            Ok(reply)
        }
    }

    impl Host for FakeHost {
        fn to_wsl(&self, win: &str) -> Result<PathBuf> {
            let rest = win
                .strip_prefix(r"C:\")
                .ok_or_else(|| anyhow::anyhow!("not on C: {win}"))?;
            Ok(PathBuf::from(format!("/c/{}", rest.replace('\\', "/"))))
        }

        fn to_win(&self, wsl: &Path) -> Result<String> {
            let text = wsl.to_string_lossy();
            Ok(match text.strip_prefix("/c/") {
                Some(rest) => format!(r"C:\{}", rest.replace('/', r"\")),
                None => format!("W:{}", text.replace('/', r"\")),
            })
        }

        fn exists(&self, p: &Path) -> bool {
            self.present.contains(p) || p.exists()
        }

        fn subdirs(&self, p: &Path) -> Vec<String> {
            let below = |path: &PathBuf, depth: usize| {
                let rest = path.strip_prefix(p).ok()?;
                let first = rest.components().next()?;
                (rest.components().count() >= depth)
                    .then(|| first.as_os_str().to_string_lossy().into_owned())
            };
            // A present file directly in `p` is not a directory.
            let names: std::collections::BTreeSet<String> = self
                .present
                .iter()
                .filter_map(|path| below(path, 2))
                .chain(self.folders.iter().filter_map(|path| below(path, 1)))
                .collect();
            names.into_iter().collect()
        }

        fn read(&self, p: &Path) -> Result<Option<String>> {
            Ok(self.files.get(p).cloned())
        }

        fn capture(&self, exe: &Path, args: &[String]) -> Result<Captured> {
            let reply = self.run(exe, args)?;
            Ok(Captured {
                code: reply.code,
                stdout: reply.stdout.to_string(),
            })
        }

        fn capture_within(&self, exe: &Path, args: &[String], limit: Duration) -> Result<Captured> {
            self.limits
                .borrow_mut()
                .push((self.calls.borrow().len(), limit));
            let got = self.capture(exe, args)?;
            if self.hangs.contains(exe) {
                anyhow::bail!("no answer within {} s", limit.as_secs());
            }
            Ok(got)
        }

        fn capture_showing_stderr(&self, exe: &Path, args: &[String]) -> Result<Captured> {
            self.shown_stderr
                .borrow_mut()
                .push(self.calls.borrow().len());
            self.capture(exe, args)
        }

        fn stream(&self, exe: &Path, args: &[String]) -> Result<i32> {
            Ok(self.run(exe, args)?.code)
        }

        fn temp_dir(&self) -> Result<tempfile::TempDir> {
            let dir = tempfile::tempdir()?;
            self.temp_dirs.borrow_mut().push(dir.path().to_path_buf());
            Ok(dir)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn capture_showing_stderr_collects_only_stdout() {
        let args = ["-c", "echo out; echo stderr-passes-through >&2; exit 3"].map(String::from);
        let got = WslHost
            .capture_showing_stderr(Path::new("sh"), &args)
            .unwrap();
        assert_eq!((got.code, got.stdout.as_str()), (3, "out\n"));
    }

    #[cfg(unix)]
    #[test]
    fn capture_within_collects_what_finishes_in_time() {
        let args = ["-c", "echo out; exit 3"].map(String::from);
        let got = WslHost
            .capture_within(Path::new("sh"), &args, Duration::from_secs(30))
            .unwrap();
        assert_eq!((got.code, got.stdout.as_str()), (3, "out\n"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn capture_within_ends_the_program_it_started() {
        let dir = tempfile::tempdir().unwrap();
        let note = dir.path().join("pid");
        let script = format!("echo $$ > '{}'; exec sleep 60", note.display());
        let started = std::time::Instant::now();
        let e = WslHost
            .capture_within(
                Path::new("sh"),
                &["-c".to_string(), script],
                Duration::from_secs(1),
            )
            .unwrap_err();
        assert!(e.to_string().contains("no answer within 1 s"), "{e}");
        assert!(started.elapsed() < Duration::from_secs(30));
        let pid = std::fs::read_to_string(&note).unwrap();
        assert!(!Path::new("/proc").join(pid.trim()).exists(), "{pid}");
    }

    #[test]
    fn subdirs_lists_directories_only() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("5.3")).unwrap();
        std::fs::write(dir.path().join("5.4"), "a file").unwrap();
        assert_eq!(WslHost.subdirs(dir.path()), ["5.3"]);
        assert!(WslHost.subdirs(&dir.path().join("absent")).is_empty());
    }

    #[test]
    fn to_win_keeps_missing_leaf() {
        assert_eq!(
            join_missing(r"C:\w", Path::new("a b/out.stl")),
            r"C:\w\a b\out.stl"
        );
        assert_eq!(join_missing(r"C:\", Path::new("out.stl")), r"C:\out.stl");
    }
}
