//! What can be done with a described app: state, health and run.

use crate::winapp::host::Host;
use crate::winapp::spec::{AppSpec, Version, find_version};
use anyhow::{Context, Result, anyhow, bail};
use std::path::Path;

/// What is at the described executable path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Installed(Version),
    WrongVersion(Version),
    /// The executable exists but its version cannot be read; says why.
    Unverified(String),
    Missing,
}

/// Look for the default executable and ask it for its version.
pub fn state(spec: &AppSpec, host: &dyn Host) -> Result<State> {
    let exe = host
        .to_wsl(&spec.exe_path(None)?)
        .with_context(|| format!("{}: state: expected a convertible exe path", spec.name))?;
    if !host.exists(&exe) {
        return Ok(State::Missing);
    }
    let out = match host.capture(&exe, &spec.version_args) {
        Ok(out) => out,
        Err(e) => return Ok(State::Unverified(format!("{e:#}"))),
    };
    if out.code != 0 {
        return Ok(State::Unverified(format!("exit {}", out.code)));
    }
    Ok(match find_version(&out.stdout) {
        Some(v) if v.satisfies(&spec.version) => State::Installed(v),
        Some(v) => State::WrongVersion(v),
        None => State::Unverified("no version in output".to_string()),
    })
}

/// Require the described version, then run the smoke test in a fresh directory.
pub fn health(spec: &AppSpec, fixtures: &Path, host: &dyn Host) -> Result<Version> {
    let version = match state(spec, host)? {
        State::Installed(v) => v,
        other => {
            let found = match other {
                State::WrongVersion(v) => v.to_string(),
                State::Unverified(why) => format!("unreadable version ({why})"),
                _ => "no executable".to_string(),
            };
            bail!(
                "{}: version: expected {}, found {found}",
                spec.name,
                spec.version
            );
        }
    };
    smoke(spec, fixtures, host).with_context(|| format!("{}: smoke", spec.name))?;
    Ok(version)
}

fn smoke(spec: &AppSpec, fixtures: &Path, host: &dyn Host) -> Result<()> {
    let smoke = &spec.smoke;
    let exe = host.to_wsl(&spec.exe_path(smoke.exe.as_deref())?)?;
    // Dropped, and so removed, on return: no run can see an earlier output.
    let dir = host.temp_dir()?;
    let out = host.to_win(dir.path())?;
    let fixture = match &smoke.fixture {
        Some(name) => {
            let source = fixtures.join(name);
            let copy = dir.path().join(name);
            std::fs::copy(&source, &copy)
                .with_context(|| format!("expected a readable fixture {}", source.display()))?;
            Some(host.to_win(&copy)?)
        }
        None => None,
    };
    let args: Vec<String> = smoke
        .args
        .iter()
        .map(|arg| {
            let arg = arg.replace("{out}", &out);
            match &fixture {
                Some(path) => arg.replace("{fixture}", path),
                None => arg,
            }
        })
        .collect();
    let run = host.capture(&exe, &args)?;
    if run.code != 0 {
        return Err(anyhow!("expected exit 0, got {}", run.code));
    }
    if !host.exists(&dir.path().join(&smoke.output)) {
        bail!("expected output {} to be created", smoke.output);
    }
    Ok(())
}

/// Convert each argument that starts with `wsl:` to a Windows path.
pub fn convert_args(args: &[String], host: &dyn Host) -> Result<Vec<String>> {
    args.iter()
        .map(|arg| match arg.strip_prefix("wsl:") {
            Some(path) => host
                .to_win(Path::new(path))
                .with_context(|| format!("expected a convertible path in '{arg}'")),
            None => Ok(arg.clone()),
        })
        .collect()
}

/// Run the app's executable (`exe` is a short name) and return its exit code.
pub fn run(spec: &AppSpec, exe: Option<&str>, args: &[String], host: &dyn Host) -> Result<i32> {
    let step = || format!("{}: run", spec.name);
    let win = spec.exe_path(exe)?;
    let path = host
        .to_wsl(&win)
        .with_context(|| format!("{}: expected a convertible exe path", step()))?;
    if !host.exists(&path) {
        bail!("{}: expected an executable at {win}", step());
    }
    let args = convert_args(args, host).with_context(step)?;
    host.stream(&path, &args).with_context(step)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::winapp::host::FakeHost;
    use crate::winapp::spec::{find_spec, load_specs};
    use std::path::{Path, PathBuf};

    fn repo_winapps() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../winapps")
    }

    fn kicad() -> AppSpec {
        let specs = load_specs(&repo_winapps()).unwrap();
        find_spec(&specs, "kicad").unwrap().clone()
    }

    fn installed() -> FakeHost {
        let mut host = FakeHost::default();
        host.present.insert(PathBuf::from(
            "/c/Program Files/KiCad/9.0/bin/kicad-cli.exe",
        ));
        host
    }

    fn check(host: &FakeHost) -> Result<Version> {
        health(&kicad(), &repo_winapps().join("fixtures"), host)
    }

    #[test]
    fn state_missing_when_exe_absent() {
        let host = FakeHost::default();
        assert_eq!(state(&kicad(), &host).unwrap(), State::Missing);
        assert!(host.calls.borrow().is_empty());
    }

    #[test]
    fn state_reports_installed_version() {
        let host = installed();
        host.reply(0, "9.0.0\r\n", &[]);
        let State::Installed(v) = state(&kicad(), &host).unwrap() else {
            panic!("not installed");
        };
        assert_eq!(v.to_string(), "9.0.0");
        assert_eq!(host.calls.borrow()[0].1, ["version"]);
    }

    #[test]
    fn state_reports_wrong_version() {
        let host = installed();
        host.reply(0, "10.0.1\r\n", &[]);
        let State::WrongVersion(v) = state(&kicad(), &host).unwrap() else {
            panic!("not wrong version");
        };
        assert_eq!(v.to_string(), "10.0.1");
    }

    #[test]
    fn state_unverified_when_version_unreadable() {
        for (code, stdout) in [(1, ""), (0, "no digits"), (1, "9.0.0")] {
            let host = installed();
            host.reply(code, stdout, &[]);
            let got = state(&kicad(), &host).unwrap();
            assert!(matches!(got, State::Unverified(_)), "{got:?}");
        }
    }

    #[test]
    fn health_substitutes_out_and_fixture() {
        let host = installed();
        host.reply(0, "9.0.0\r\n", &[]);
        host.reply(0, "", &["smoke-F_Cu.gtl"]);
        assert_eq!(check(&host).unwrap().to_string(), "9.0.0");

        let dir = host.temp_dirs.borrow()[0].clone();
        let out = host.to_win(&dir).unwrap();
        let fixture = host.to_win(&dir.join("smoke.kicad_pcb")).unwrap();
        assert_eq!(
            host.calls.borrow()[1].1,
            [
                "pcb".to_string(),
                "export".into(),
                "gerbers".into(),
                "--output".into(),
                format!(r"{out}\"),
                fixture,
            ]
        );
        assert_eq!(host.seen.borrow()[1], ["smoke.kicad_pcb"]);
    }

    #[test]
    fn health_fails_without_output() {
        let host = installed();
        host.reply(0, "9.0.0", &[]);
        host.reply(0, "", &[]);
        let err = format!("{:#}", check(&host).unwrap_err());
        for part in ["kicad", "smoke", "smoke-F_Cu.gtl"] {
            assert!(err.contains(part), "{err}");
        }
        assert!(!err.contains('\n'), "{err}");
    }

    #[test]
    fn health_fails_on_smoke_exit_code() {
        let host = installed();
        host.reply(0, "9.0.0", &[]);
        host.reply(3, "", &["smoke-F_Cu.gtl"]);
        let err = format!("{:#}", check(&host).unwrap_err());
        assert!(err.contains("kicad: smoke") && err.contains('3'), "{err}");
    }

    #[test]
    fn health_fails_without_running_smoke_unless_installed() {
        let missing = FakeHost::default();
        let err = format!("{:#}", check(&missing).unwrap_err());
        assert!(err.contains("kicad") && err.contains("9.0"), "{err}");

        let wrong = installed();
        wrong.reply(0, "10.0.1", &[]);
        let err = format!("{:#}", check(&wrong).unwrap_err());
        assert!(err.contains("9.0") && err.contains("10.0.1"), "{err}");
        assert_eq!(wrong.calls.borrow().len(), 1);
    }

    #[test]
    fn health_uses_fresh_directory() {
        let host = installed();
        host.reply(0, "9.0.0", &[]);
        host.reply(0, "", &["smoke-F_Cu.gtl"]);
        host.reply(0, "9.0.0", &[]);
        host.reply(0, "", &[]);
        check(&host).unwrap();
        assert!(check(&host).is_err());
        let dirs = host.temp_dirs.borrow();
        assert_eq!(dirs.len(), 2);
        assert_ne!(dirs[0], dirs[1]);
    }

    #[test]
    fn converts_only_wsl_prefixed_args() {
        let args = ["wsl:/c/a b/x", "--o=wsl:/c/y"].map(String::from);
        assert_eq!(
            convert_args(&args, &FakeHost::default()).unwrap(),
            [r"C:\a b\x", "--o=wsl:/c/y"]
        );
    }

    #[test]
    fn run_passes_spaces_as_one_argument_and_returns_exit_code() {
        let host = installed();
        host.reply(7, "", &[]);
        let args = ["pcb", "--output", r"C:\Program Files\x y", "wsl:/c/a b"].map(String::from);
        assert_eq!(run(&kicad(), None, &args, &host).unwrap(), 7);

        let calls = host.calls.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].1.len(), args.len());
        assert_eq!(calls[0].1[2..], [r"C:\Program Files\x y", r"C:\a b"]);
    }

    #[test]
    fn run_fails_when_exe_missing() {
        let host = FakeHost::default();
        let err = format!("{:#}", run(&kicad(), None, &[], &host).unwrap_err());
        let path = r"C:\Program Files\KiCad\9.0\bin\kicad-cli.exe";
        assert!(err.contains("kicad: run") && err.contains(path), "{err}");
        assert!(!err.contains('\n'), "{err}");
        assert!(host.calls.borrow().is_empty());
    }
}
