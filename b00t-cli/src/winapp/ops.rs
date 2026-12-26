//! What can be done with a described app: state, health, run and install.

use crate::winapp::host::Host;
use crate::winapp::spec::{AppSpec, Version, find_version};
use anyhow::{Context, Result, anyhow, bail};
use std::path::Path;

/// What the newest installed executable is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Installed(Version),
    TooOld(Version),
    /// The executable exists but its version cannot be read; says why.
    Unverified(String),
    Missing,
}

/// The version in `folder` when it matches the path component `pattern`.
fn folder_version<'a>(folder: &'a str, pattern: &str) -> Option<&'a str> {
    let (prefix, suffix) = pattern.split_once("{version}")?;
    let version = folder.strip_prefix(prefix)?.strip_suffix(suffix)?;
    let numbers = version.split('.').all(|part| part.parse::<u64>().is_ok());
    numbers.then_some(version)
}

/// Find an installed executable (`exe` is a short name): its Windows path and
/// the version in its folder name, newest folder first. The version is empty
/// when the path has no `{version}`.
pub fn locate(
    spec: &AppSpec,
    exe: Option<&str>,
    host: &dyn Host,
) -> Result<Option<(String, String)>> {
    let template = spec.exe_template(exe)?;
    let convert = |win: &str| {
        host.to_wsl(win)
            .with_context(|| format!("{}: expected a convertible path '{win}'", spec.name))
    };
    let parts: Vec<&str> = template.split('\\').collect();
    let Some(at) = parts.iter().position(|part| part.contains("{version}")) else {
        let found = host.exists(&convert(template)?);
        return Ok(found.then(|| (template.to_string(), String::new())));
    };
    let parent = convert(&parts[..at].join(r"\"))?;
    let mut versions: Vec<String> = host
        .subdirs(&parent)
        .iter()
        .filter_map(|folder| folder_version(folder, parts[at]))
        .map(str::to_string)
        .collect();
    versions.sort_by_cached_key(|version| {
        std::cmp::Reverse(
            version
                .split('.')
                .map(|part| part.parse().unwrap_or(0))
                .collect::<Vec<u64>>(),
        )
    });
    for version in versions {
        let win = template.replace("{version}", &version);
        if host.exists(&convert(&win)?) {
            return Ok(Some((win, version)));
        }
    }
    Ok(None)
}

/// Look for the default executable and ask it for its version.
pub fn state(spec: &AppSpec, host: &dyn Host) -> Result<State> {
    let Some((win, _)) = locate(spec, None, host)? else {
        return Ok(State::Missing);
    };
    let exe = host.to_wsl(&win)?;
    let out = match host.capture(&exe, &spec.version_args) {
        Ok(out) => out,
        Err(e) => return Ok(State::Unverified(format!("{e:#}"))),
    };
    if out.code != 0 {
        return Ok(State::Unverified(format!("exit {}", out.code)));
    }
    Ok(match find_version(&out.stdout) {
        Some(v) if v.at_least(&spec.min_version) => State::Installed(v),
        Some(v) => State::TooOld(v),
        None => State::Unverified("no version in output".to_string()),
    })
}

/// Require the minimum version, then run the smoke test in a fresh directory.
pub fn health(spec: &AppSpec, fixtures: &Path, host: &dyn Host) -> Result<Version> {
    let version = match state(spec, host)? {
        State::Installed(v) => v,
        other => {
            let found = match other {
                State::TooOld(v) => v.to_string(),
                State::Unverified(why) => format!("unreadable version ({why})"),
                _ => "no executable".to_string(),
            };
            bail!(
                "{}: version: expected {} or newer, found {found}",
                spec.name,
                spec.min_version
            );
        }
    };
    smoke(spec, fixtures, host).with_context(|| format!("{}: smoke", spec.name))?;
    Ok(version)
}

fn smoke(spec: &AppSpec, fixtures: &Path, host: &dyn Host) -> Result<()> {
    let smoke = &spec.smoke;
    let name = smoke.exe.as_deref();
    let Some((win, _)) = locate(spec, name, host)? else {
        bail!("expected an executable at {}", spec.exe_template(name)?);
    };
    let exe = host.to_wsl(&win)?;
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
    let Some((win, _)) = locate(spec, exe, host).with_context(step)? else {
        let template = spec.exe_template(exe)?;
        bail!("{}: expected an executable at {template}", step());
    };
    let path = host.to_wsl(&win).with_context(step)?;
    let args = convert_args(args, host).with_context(step)?;
    host.stream(&path, &args).with_context(step)
}

/// What `install` has to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallPlan {
    Present(Version),
    /// Command to run elevated.
    Install {
        args: Vec<String>,
    },
}

/// Newest version in `winget show --versions` output that is `min` or newer
/// with the same major, spelled as winget spells it. Prereleases (any
/// letters) are skipped.
pub fn pick_version(winget_versions: &str, min: &str) -> Option<String> {
    let major = find_version(min)?.major;
    winget_versions
        .lines()
        .map(str::trim)
        // The list starts under a dashed rule; the header may contain digits.
        .skip_while(|line| line.is_empty() || !line.chars().all(|c| c == '-'))
        .skip(1)
        .filter(|line| {
            line.chars()
                .all(|c| c.is_ascii_digit() || c == '.' || c == '-')
                && find_version(line).is_some_and(|v| v.major == major && v.at_least(min))
        })
        .max_by_key(|line| {
            line.split(['.', '-'])
                .map(|part| part.parse().unwrap_or(0))
                .collect::<Vec<u64>>()
        })
        .map(str::to_string)
}

/// Decide whether to install, and with which command. Changes nothing.
pub fn plan_install(spec: &AppSpec, host: &dyn Host) -> Result<InstallPlan> {
    let step = || format!("{}: install", spec.name);
    let expected = || {
        format!(
            "{}: expected {} or newer, or no executable",
            step(),
            spec.min_version
        )
    };
    match state(spec, host).with_context(step)? {
        State::Installed(v) => return Ok(InstallPlan::Present(v)),
        State::TooOld(v) => bail!("{}, found {v}", expected()),
        State::Unverified(why) => bail!("{}, found unreadable version ({why})", expected()),
        State::Missing => {}
    }
    let query = ["show", "--id", &spec.winget_id, "-e", "--versions"].map(String::from);
    let out = host
        .capture(Path::new("winget.exe"), &query)
        .with_context(step)?;
    if out.code != 0 {
        bail!(
            "{}: expected winget to list versions of {}, got exit {}",
            step(),
            spec.winget_id,
            out.code
        );
    }
    let version = pick_version(&out.stdout, &spec.min_version).ok_or_else(|| {
        anyhow!(
            "{}: expected winget to offer {} {} or newer",
            step(),
            spec.winget_id,
            spec.min_version
        )
    })?;
    let args = [
        "winget",
        "install",
        "--id",
        &spec.winget_id,
        "-e",
        "--version",
        &version,
    ]
    .map(String::from)
    .to_vec();
    Ok(InstallPlan::Install { args })
}

/// Run `args` elevated and logged through `win_admin`, then require the app to
/// be installed. Returns the Windows path of the transcript, if one is named.
pub fn apply_install(
    spec: &AppSpec,
    args: &[String],
    win_admin: &Path,
    host: &dyn Host,
) -> Result<Option<String>> {
    let step = || format!("{}: install", spec.name);
    let script = win_admin.to_str().with_context(|| {
        format!(
            "{}: expected a UTF-8 script path {}",
            step(),
            win_admin.display()
        )
    })?;
    let mut command = vec![script.to_string(), "logged".to_string()];
    command.extend_from_slice(args);
    let out = host
        .capture_showing_stderr(Path::new("bash"), &command)
        .with_context(step)?;
    print!("{}", out.stdout);
    let log = out
        .stdout
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("log: "))
        .map(|path| path.trim_end().to_string());
    // Failures name the transcript: the caller gets no return value then.
    let see = log
        .as_ref()
        .map(|path| format!(" (log: {path})"))
        .unwrap_or_else(|| " (no transcript)".to_string());
    if out.code != 0 {
        bail!(
            "{}: expected exit 0 from the elevated command, got {}{see}",
            step(),
            out.code
        );
    }
    let found = match state(spec, host).with_context(step)? {
        State::Installed(_) => return Ok(log),
        State::TooOld(v) => v.to_string(),
        State::Unverified(why) => format!("unreadable version ({why})"),
        State::Missing => "no executable".to_string(),
    };
    bail!(
        "{}: expected {} or newer afterwards, found {found}{see}",
        step(),
        spec.min_version
    )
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
            "/c/Program Files/KiCad/11.0/bin/kicad-cli.exe",
        ));
        host
    }

    fn blender() -> AppSpec {
        let specs = load_specs(&repo_winapps()).unwrap();
        find_spec(&specs, "blender").unwrap().clone()
    }

    const BLENDERS: &str = "/c/Program Files/Blender Foundation";

    /// `folders` exist; those in `with_exe` also hold blender.exe.
    fn blenders(folders: &[&str], with_exe: &[&str]) -> FakeHost {
        let mut host = FakeHost::default();
        for v in folders {
            host.folders
                .insert(PathBuf::from(format!("{BLENDERS}/Blender {v}")));
        }
        for v in with_exe {
            host.present
                .insert(PathBuf::from(format!("{BLENDERS}/Blender {v}/blender.exe")));
        }
        host
    }

    #[test]
    fn locate_picks_newest_folder_with_exe() {
        let host = blenders(&["4.5", "5.3", "5.4"], &["5.3"]);
        let (exe, folder) = locate(&blender(), None, &host).unwrap().unwrap();
        assert_eq!(
            exe,
            r"C:\Program Files\Blender Foundation\Blender 5.3\blender.exe"
        );
        assert_eq!(folder, "5.3");
    }

    #[test]
    fn locate_orders_folders_numerically() {
        let host = blenders(&[], &["5.9", "5.10"]);
        let (_, folder) = locate(&blender(), None, &host).unwrap().unwrap();
        assert_eq!(folder, "5.10");
    }

    #[test]
    fn locate_none_when_no_exe() {
        let host = blenders(&["4.5"], &[]);
        assert_eq!(locate(&blender(), None, &host).unwrap(), None);
        assert_eq!(
            locate(&blender(), None, &FakeHost::default()).unwrap(),
            None
        );
        assert_eq!(state(&blender(), &host).unwrap(), State::Missing);
        assert!(host.calls.borrow().is_empty());
    }

    #[test]
    fn state_too_old() {
        let host = blenders(&[], &["5.3"]);
        host.reply(0, "Blender 5.3.0", &[]);
        let State::TooOld(v) = state(&blender(), &host).unwrap() else {
            panic!("not too old");
        };
        assert_eq!(v.to_string(), "5.3.0");
    }

    #[test]
    fn state_accepts_newer_major_minor() {
        let host = blenders(&[], &["5.4"]);
        host.reply(0, "Blender 5.4.0", &[]);
        let got = state(&blender(), &host).unwrap();
        assert!(matches!(got, State::Installed(_)), "{got:?}");
    }

    #[test]
    fn pick_version_same_major_at_least_min() {
        let text = "Version\r\n-------\r\n5.3.0\r\n5.3.1\r\n6.0.0\r\n";
        assert_eq!(pick_version(text, "5.3.1").as_deref(), Some("5.3.1"));
        let old = "Version\r\n-------\r\n5.3.0\r\n";
        assert_eq!(pick_version(old, "5.3.1"), None);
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
        host.reply(0, "11.0.0\r\n", &[]);
        let State::Installed(v) = state(&kicad(), &host).unwrap() else {
            panic!("not installed");
        };
        assert_eq!(v.to_string(), "11.0.0");
        assert_eq!(host.calls.borrow()[0].1, ["version"]);
    }

    #[test]
    fn state_reports_older_version_as_too_old() {
        let host = installed();
        host.reply(0, "8.0.9\r\n", &[]);
        let State::TooOld(v) = state(&kicad(), &host).unwrap() else {
            panic!("not too old");
        };
        assert_eq!(v.to_string(), "8.0.9");
    }

    #[test]
    fn state_unverified_when_version_unreadable() {
        for (code, stdout) in [(1, ""), (0, "no digits"), (1, "11.0.0")] {
            let host = installed();
            host.reply(code, stdout, &[]);
            let got = state(&kicad(), &host).unwrap();
            assert!(matches!(got, State::Unverified(_)), "{got:?}");
        }
    }

    #[test]
    fn health_substitutes_out_and_fixture() {
        let host = installed();
        host.reply(0, "11.0.0\r\n", &[]);
        host.reply(0, "", &["smoke-F_Cu.gtl"]);
        assert_eq!(check(&host).unwrap().to_string(), "11.0.0");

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
        host.reply(0, "11.0.0", &[]);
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
        host.reply(0, "11.0.0", &[]);
        host.reply(3, "", &["smoke-F_Cu.gtl"]);
        let err = format!("{:#}", check(&host).unwrap_err());
        assert!(err.contains("kicad: smoke") && err.contains('3'), "{err}");
    }

    #[test]
    fn health_fails_without_running_smoke_unless_installed() {
        let missing = FakeHost::default();
        let err = format!("{:#}", check(&missing).unwrap_err());
        assert!(err.contains("kicad") && err.contains("11.0"), "{err}");

        let wrong = installed();
        wrong.reply(0, "8.0.9", &[]);
        let err = format!("{:#}", check(&wrong).unwrap_err());
        assert!(
            err.contains("11.0.0 or newer") && err.contains("8.0.9"),
            "{err}"
        );
        assert_eq!(wrong.calls.borrow().len(), 1);
    }

    #[test]
    fn health_uses_fresh_directory() {
        let host = installed();
        host.reply(0, "11.0.0", &[]);
        host.reply(0, "", &["smoke-F_Cu.gtl"]);
        host.reply(0, "11.0.0", &[]);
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
        let path = r"C:\Program Files\KiCad\{version}\bin\kicad-cli.exe";
        assert!(err.contains("kicad: run") && err.contains(path), "{err}");
        assert!(!err.contains('\n'), "{err}");
        assert!(host.calls.borrow().is_empty());
    }

    const VERSIONS: &str = "Found KiCad [KiCad.KiCad]\r\nVersion\r\n-------\r\n10.0.9\r\n11.0.9\r\n11.0.10\r\n12.0.0\r\n";
    const INSTALL: [&str; 7] = [
        "winget",
        "install",
        "--id",
        "KiCad.KiCad",
        "-e",
        "--version",
        "11.0.10",
    ];
    const TRANSCRIPT: &str = "> winget install\r\nlog: C:\\old.log\r\nSuccessfully installed\r\nlog: C:\\x\\admin.log\r\n";

    fn apply(host: &FakeHost) -> Result<Option<String>> {
        let args = INSTALL.map(String::from);
        apply_install(&kicad(), &args, Path::new("/repo/win-admin.sh"), host)
    }

    fn one_line(err: anyhow::Error, parts: &[&str]) {
        let err = format!("{err:#}");
        for part in parts {
            assert!(err.contains(part), "'{part}' not in: {err}");
        }
        assert!(!err.contains('\n'), "{err}");
    }

    #[test]
    fn picks_numerically_newest_patch() {
        assert_eq!(pick_version(VERSIONS, "11.0.0").as_deref(), Some("11.0.10"));
        assert_eq!(pick_version(VERSIONS, "8.0.0"), None);
    }

    #[test]
    fn pick_version_reads_only_the_list_and_skips_prereleases() {
        let text = "Found Tool 11.0.99 [a.b]\r\nVersion\r\n-------\r\n11.0.1\r\n11.0.1-1\r\n11.0.2-rc1\r\n";
        assert_eq!(pick_version(text, "11.0.0").as_deref(), Some("11.0.1-1"));
    }

    #[test]
    fn plan_is_present_when_installed() {
        let host = installed();
        host.reply(0, "11.0.0\r\n", &[]);
        let InstallPlan::Present(v) = plan_install(&kicad(), &host).unwrap() else {
            panic!("not present");
        };
        assert_eq!(v.to_string(), "11.0.0");
        assert_eq!(host.calls.borrow().len(), 1);
    }

    #[test]
    fn plan_builds_exact_args() {
        let host = FakeHost::default();
        host.reply(0, VERSIONS, &[]);
        let InstallPlan::Install { args } = plan_install(&kicad(), &host).unwrap() else {
            panic!("not an install");
        };
        assert_eq!(args, INSTALL);
        for arg in &args {
            assert!(arg != "upgrade" && arg != "--force" && !arg.starts_with("--accept-"));
        }
        let calls = host.calls.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, Path::new("winget.exe"));
        assert_eq!(
            calls[0].1,
            ["show", "--id", "KiCad.KiCad", "-e", "--versions"]
        );
    }

    #[test]
    fn plan_refuses_unverified() {
        let host = installed();
        host.reply(1, "", &[]);
        one_line(
            plan_install(&kicad(), &host).unwrap_err(),
            &["kicad: install", "11.0", "exit 1"],
        );
        assert_eq!(host.calls.borrow().len(), 1);
    }

    #[test]
    fn plan_refuses_too_old() {
        let host = installed();
        host.reply(0, "8.0.9", &[]);
        one_line(
            plan_install(&kicad(), &host).unwrap_err(),
            &["kicad: install", "11.0.0 or newer", "8.0.9"],
        );
        assert_eq!(host.calls.borrow().len(), 1);
    }

    #[test]
    fn plan_fails_when_winget_lacks_version() {
        let host = FakeHost::default();
        host.reply(0, "Version\r\n-------\r\n10.0.9\r\n", &[]);
        one_line(
            plan_install(&kicad(), &host).unwrap_err(),
            &["kicad: install", "11.0", "KiCad.KiCad"],
        );
    }

    #[test]
    fn plan_fails_when_winget_fails() {
        let host = FakeHost::default();
        host.reply(5, VERSIONS, &[]);
        one_line(
            plan_install(&kicad(), &host).unwrap_err(),
            &["kicad: install", "winget", "5"],
        );
    }

    #[test]
    fn apply_returns_transcript_and_rechecks() {
        let host = installed();
        host.reply(0, TRANSCRIPT, &[]);
        host.reply(0, "11.0.10", &[]);
        assert_eq!(apply(&host).unwrap().as_deref(), Some(r"C:\x\admin.log"));

        let calls = host.calls.borrow();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].0, Path::new("bash"));
        assert_eq!(calls[0].1[..2], ["/repo/win-admin.sh", "logged"]);
        assert_eq!(calls[0].1[2..], INSTALL);
        assert_eq!(calls[1].1, ["version"]);
    }

    #[test]
    fn apply_fails_on_exit_code_and_names_transcript() {
        let host = installed();
        host.reply(3, TRANSCRIPT, &[]);
        one_line(
            apply(&host).unwrap_err(),
            &["kicad: install", "exit 0", "3", r"C:\x\admin.log"],
        );
        assert_eq!(host.calls.borrow().len(), 1);
    }

    #[test]
    fn apply_lets_stderr_of_the_elevated_command_through() {
        let host = installed();
        host.reply(0, TRANSCRIPT, &[]);
        host.reply(0, "11.0.10", &[]);
        apply(&host).unwrap();
        // Only the elevated command (call 0), not the version query.
        assert_eq!(*host.shown_stderr.borrow(), [0]);
    }

    #[test]
    fn apply_without_transcript_says_so() {
        // What win-admin prints when the UAC prompt is declined: nothing.
        let host = installed();
        host.reply(1, "", &[]);
        one_line(
            apply(&host).unwrap_err(),
            &["kicad: install", "got 1", "(no transcript)"],
        );

        let host = installed();
        host.reply(0, "", &[]);
        host.reply(0, "11.0.10", &[]);
        assert_eq!(apply(&host).unwrap(), None);
    }

    #[test]
    fn apply_fails_when_exe_still_missing() {
        let host = FakeHost::default();
        host.reply(0, TRANSCRIPT, &[]);
        one_line(
            apply(&host).unwrap_err(),
            &["kicad: install", "11.0", "no executable", r"C:\x\admin.log"],
        );
    }
}
