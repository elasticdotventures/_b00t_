//! Say whether an app and its add-ons work, and if not how to fix it.
//! Changes nothing.

use crate::winapp::host::Host;
use crate::winapp::ops::{self, State};
use crate::winapp::spec::{AppSpec, Plugin};
use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use std::net::SocketAddr;
use std::path::Path;

/// One thing `doctor` looked at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub name: String,
    pub outcome: Outcome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// What was found.
    Pass(String),
    Fail {
        why: String,
        fix: String,
    },
    /// Why it was not checked.
    Skip(String),
}

const PROBE_FILE: &str = "blender_addons.py";
const PROBE_PREFIX: &str = "B00T-PROBE ";

#[derive(Deserialize)]
struct Probe {
    addons: Vec<Addon>,
}

#[derive(Deserialize)]
struct Addon {
    module: String,
    enabled: bool,
    #[serde(default)]
    version: String,
}

#[derive(Deserialize)]
struct Packages {
    packages: Vec<serde::de::IgnoredAny>,
}

fn pass(found: impl Into<String>) -> Outcome {
    Outcome::Pass(found.into())
}

fn fail(why: impl Into<String>, fix: impl Into<String>) -> Outcome {
    Outcome::Fail {
        why: why.into(),
        fix: fix.into(),
    }
}

/// An error chain on one line.
fn one_line(e: anyhow::Error) -> String {
    let text = format!("{e:#}");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Check the app, then each of its add-ons. A check that needs a usable app is
/// skipped without one.
pub fn run(spec: &AppSpec, winapps_dir: &Path, host: &dyn Host) -> Result<Vec<Check>> {
    let version = app_version(spec, host)?;
    let usable = matches!(version, Outcome::Pass(_));
    let mut checks = vec![Check {
        name: "version".to_string(),
        outcome: version,
    }];
    let skip = || Outcome::Skip(format!("needs {} {} or newer", spec.name, spec.min_version));
    let mut add = |name: String, check: &dyn Fn() -> Outcome| {
        let outcome = if usable { check() } else { skip() };
        checks.push(Check { name, outcome });
    };
    for plugin in &spec.plugins {
        add(format!("{} image", plugin.name), &|| image(plugin, host));
        add(format!("{} add-on", plugin.name), &|| {
            addon(spec, plugin, winapps_dir, host)
        });
        add(format!("{} port", plugin.name), &|| port(plugin.port, host));
    }
    if let Some(file) = &spec.packages {
        add("packages".to_string(), &|| packages(spec, file, host));
    }
    Ok(checks)
}

fn app_version(spec: &AppSpec, host: &dyn Host) -> Result<Outcome> {
    let need = format!("need {} or newer", spec.min_version);
    let update = format!(
        "install {} {} or newer on Windows (winget id {})",
        spec.name, spec.min_version, spec.winget_id
    );
    Ok(match ops::state(spec, host)? {
        State::Installed(v) => pass(v.to_string()),
        State::TooOld(v) => fail(format!("found {v}, {need}"), update),
        State::Unverified(why) => fail(
            format!("unreadable version ({why}), {need}"),
            format!(
                "see why: just winapp run {} -- {}",
                spec.name,
                spec.version_args.join(" ")
            ),
        ),
        State::Missing => fail(
            format!("no executable found, {need}"),
            format!("just winapp install {} --apply", spec.name),
        ),
    })
}

/// Is the component's container image built?
fn image(plugin: &Plugin, host: &dyn Host) -> Outcome {
    let image = format!("localhost/b00t/{}:current", plugin.component);
    let build = format!("just winapp build {}", plugin.component);
    let args = ["image", "exists", &image].map(String::from);
    match host.capture(Path::new("podman"), &args) {
        Ok(out) if out.code == 0 => pass(image),
        Ok(out) if out.code == 1 => fail(format!("{image} is not built"), build),
        Ok(out) => fail(
            format!("podman image exists exited {}", out.code),
            format!("check that `podman info` works, then: {build}"),
        ),
        Err(e) => fail(
            format!("cannot run podman ({})", one_line(e)),
            format!("install podman in WSL, then: {build}"),
        ),
    }
}

/// The add-ons the app itself reports.
fn probe(spec: &AppSpec, winapps_dir: &Path, host: &dyn Host) -> Result<Vec<Addon>> {
    let Some((win, _)) = ops::locate(spec, None, host)? else {
        bail!("no executable");
    };
    let exe = host.to_wsl(&win)?;
    // A copy where the app can read it: it may not load a script from WSL.
    let dir = host.temp_dir()?;
    let script = dir.path().join(PROBE_FILE);
    let source = winapps_dir.join("probes").join(PROBE_FILE);
    std::fs::copy(&source, &script).with_context(|| format!("cannot copy {}", source.display()))?;
    // No --factory-startup: the user's enabled add-ons are the question.
    let args = [
        "--background".to_string(),
        "--python".to_string(),
        host.to_win(&script)?,
    ];
    let out = host.capture(&exe, &args)?;
    if out.code != 0 {
        bail!("{} exited {}", spec.name, out.code);
    }
    let json = out
        .stdout
        .lines()
        .find_map(|line| line.strip_prefix(PROBE_PREFIX))
        .ok_or_else(|| anyhow!("no {} line in the output", PROBE_PREFIX.trim_end()))?;
    let probe: Probe = serde_json::from_str(json).context("unreadable result")?;
    Ok(probe.addons)
}

fn addon(spec: &AppSpec, plugin: &Plugin, winapps_dir: &Path, host: &dyn Host) -> Outcome {
    let addons = match probe(spec, winapps_dir, host) {
        Ok(addons) => addons,
        Err(e) => {
            return fail(
                format!("probe failed: {}", one_line(e)),
                format!(
                    "start {} once by hand and fix what it reports, then run doctor again",
                    spec.name
                ),
            );
        }
    };
    // An extension is `bl_ext.<repository>.<module>`. Of two copies, the
    // enabled one is what the app uses.
    let extension = format!(".{}", plugin.addon_module);
    let found = addons
        .iter()
        .filter(|a| {
            a.module == plugin.addon_module
                || (a.module.starts_with("bl_ext.") && a.module.ends_with(&extension))
        })
        .max_by_key(|a| a.enabled);
    match found {
        Some(a) if a.enabled => pass(a.version.clone()),
        Some(_) => fail("installed but disabled", plugin.enable_hint.clone()),
        None => fail(
            "not installed",
            format!("just winapp addon-install {}", plugin.component),
        ),
    }
}

/// Who listens on `port`, by Windows' own account. The add-on runs any Python
/// sent to it without a password, so only loopback is acceptable.
fn port(port: u16, host: &dyn Host) -> Outcome {
    let args = ["-ano", "-p", "TCP"].map(String::from);
    let netstat = match host.capture(Path::new("netstat.exe"), &args) {
        Ok(out) if out.code == 0 => Ok(out.stdout),
        Ok(out) => Err(format!("exit {}", out.code)),
        Err(e) => Err(one_line(e)),
    };
    let netstat = match netstat {
        Ok(text) => text,
        Err(why) => {
            return fail(
                format!("cannot list ports: netstat.exe: {why}"),
                "check that `netstat.exe -ano -p TCP` works from WSL",
            );
        }
    };
    // A listener is told by its foreign port 0: the state column is localized.
    let listeners: Vec<SocketAddr> = netstat
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let (protocol, local, foreign) = (fields.next()?, fields.next()?, fields.next()?);
            let local: SocketAddr = local.parse().ok()?;
            (protocol == "TCP" && foreign.ends_with(":0") && local.port() == port).then_some(local)
        })
        .collect();
    let join = |addresses: Vec<&SocketAddr>| {
        addresses
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let exposed: Vec<&SocketAddr> = listeners.iter().filter(|a| !a.ip().is_loopback()).collect();
    if !exposed.is_empty() {
        fail(
            format!(
                "listening on {}: other machines can run Python without a password",
                join(exposed)
            ),
            "in Blender set the add-on's Bind Address to localhost and restart the server",
        )
    } else if listeners.is_empty() {
        Outcome::Skip(format!(
            "nothing listens on {port}; start the server in Blender"
        ))
    } else {
        pass(join(listeners.iter().collect()))
    }
}

/// Count what the app's own package manager installed.
fn packages(spec: &AppSpec, file: &str, host: &dyn Host) -> Outcome {
    let count = || -> Result<usize> {
        let Some((_, version)) = ops::locate(spec, None, host)? else {
            bail!("no executable");
        };
        let args = ["/c", "echo", "%APPDATA%"].map(String::from);
        let out = host.capture(Path::new("cmd.exe"), &args)?;
        let appdata = out.stdout.trim();
        if out.code != 0 || appdata.is_empty() || appdata.contains('%') {
            bail!("cmd.exe did not report %APPDATA%");
        }
        let file = file.replace("{version}", &version);
        let path = host.to_wsl(&format!(r"{appdata}\{file}"))?;
        // No list means the package manager was never used.
        let Some(text) = host.read(&path)? else {
            return Ok(0);
        };
        let list: Packages = serde_json::from_str(&text)
            .with_context(|| format!("unreadable {}", path.display()))?;
        Ok(list.packages.len())
    };
    match count() {
        Ok(count) => pass(format!("{count} installed")),
        Err(e) => fail(
            one_line(e),
            format!("open {}'s package manager and look there", spec.name),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::winapp::host::FakeHost;
    use crate::winapp::spec::{find_spec, load_specs};
    use std::path::PathBuf;

    const BLENDER: &str = "/c/Program Files/Blender Foundation/Blender 5.3/blender.exe";
    const PROBE: &str = concat!(
        "Blender 5.3.1\r\nnoise {\r\n",
        r#"B00T-PROBE {"addons":[{"module":"io_x","enabled":false,"version":"1.0"},{"module":"blender_mcp","enabled":true,"version":"2.11"}]}"#,
        "\r\nBlender quit\r\n"
    );
    const NETSTAT: &str = "\r\nActive Connections\r\n\r\n  Proto  Local Address          Foreign Address        State           PID\r\n  TCP    0.0.0.0:135            0.0.0.0:0              LISTENING       13\r\n  TCP    127.0.0.1:9876         0.0.0.0:0              LISTENING       42\r\n";

    fn winapps() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../winapps")
    }

    fn spec(name: &str) -> AppSpec {
        let specs = load_specs(&winapps()).unwrap();
        find_spec(&specs, name).unwrap().clone()
    }

    fn installed() -> FakeHost {
        let mut host = FakeHost::default();
        host.present.insert(PathBuf::from(BLENDER));
        host.reply(0, "Blender 5.3.1\r\n", &[]);
        host
    }

    /// Replies for the image, probe and port checks, in that order.
    fn blender(image: i32, probe: &'static str, netstat: &'static str) -> FakeHost {
        let host = installed();
        host.reply(image, "", &[]);
        host.reply(0, probe, &[]);
        host.reply(0, netstat, &[]);
        host
    }

    fn doctor(host: &FakeHost) -> Vec<Check> {
        run(&spec("blender"), &winapps(), host).unwrap()
    }

    fn outcome<'a>(checks: &'a [Check], name: &str) -> &'a Outcome {
        &checks
            .iter()
            .find(|c| c.name == name)
            .unwrap_or_else(|| panic!("no check {name} in {checks:?}"))
            .outcome
    }

    fn failure<'a>(checks: &'a [Check], name: &str) -> (&'a str, &'a str) {
        match outcome(checks, name) {
            Outcome::Fail { why, fix } => (why, fix),
            other => panic!("{name}: {other:?}"),
        }
    }

    fn passes(checks: &[Check], name: &str) -> bool {
        matches!(outcome(checks, name), Outcome::Pass(_))
    }

    const IMAGE: &str = "mcp-for-blender image";
    const ADDON: &str = "mcp-for-blender add-on";
    const PORT: &str = "mcp-for-blender port";

    #[test]
    fn all_pass() {
        let host = blender(0, PROBE, NETSTAT);
        let checks = doctor(&host);
        assert_eq!(
            checks.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            ["version", IMAGE, ADDON, PORT]
        );
        assert!(checks.iter().all(|c| matches!(c.outcome, Outcome::Pass(_))));

        let calls = host.calls.borrow();
        assert_eq!(calls[1].0, Path::new("podman"));
        assert_eq!(
            calls[1].1,
            ["image", "exists", "localhost/b00t/mcp-for-blender:current"]
        );
        assert_eq!(calls[2].0, Path::new(BLENDER));
        assert_eq!(calls[2].1[..2], ["--background", "--python"]);
        assert!(calls[2].1[2].ends_with(r"\blender_addons.py"));
        assert_eq!(calls[2].1.len(), 3);
        assert_eq!(host.seen.borrow()[2], ["blender_addons.py"]);
        assert_eq!(calls[3].0, Path::new("netstat.exe"));
        assert_eq!(calls[3].1, ["-ano", "-p", "TCP"]);
    }

    #[test]
    fn app_missing_skips_the_rest() {
        let host = FakeHost::default();
        let checks = doctor(&host);
        let (why, fix) = failure(&checks, "version");
        assert!(why.contains("5.3.1 or newer"), "{why}");
        assert!(fix.contains("just winapp install blender --apply"), "{fix}");
        assert_eq!(checks.len(), 4);
        for name in [IMAGE, ADDON, PORT] {
            assert!(matches!(outcome(&checks, name), Outcome::Skip(_)));
        }
        assert!(host.calls.borrow().is_empty());
    }

    #[test]
    fn app_too_old_skips_the_rest() {
        let mut host = FakeHost::default();
        host.present.insert(PathBuf::from(BLENDER));
        host.reply(0, "Blender 5.3.0", &[]);
        let checks = doctor(&host);
        assert!(failure(&checks, "version").0.contains("5.3.0"));
        assert!(matches!(outcome(&checks, IMAGE), Outcome::Skip(_)));
        assert_eq!(host.calls.borrow().len(), 1);
    }

    #[test]
    fn image_absent() {
        let checks = doctor(&blender(1, PROBE, NETSTAT));
        let (_, fix) = failure(&checks, IMAGE);
        assert!(fix.contains("just winapp build mcp-for-blender"), "{fix}");
        assert!(passes(&checks, ADDON) && passes(&checks, PORT));
    }

    #[test]
    fn podman_absent() {
        let mut host = installed();
        host.unrunnable.insert(PathBuf::from("podman"));
        host.reply(0, PROBE, &[]);
        host.reply(0, NETSTAT, &[]);
        let checks = doctor(&host);
        let (why, fix) = failure(&checks, IMAGE);
        assert!(why.contains("podman"), "{why}");
        assert!(fix.contains("just winapp build mcp-for-blender"), "{fix}");
        assert!(passes(&checks, ADDON));
    }

    #[test]
    fn addon_missing() {
        let probe =
            r#"B00T-PROBE {"addons":[{"module":"not_blender_mcp","enabled":true,"version":"1"}]}"#;
        let checks = doctor(&blender(0, probe, NETSTAT));
        let (_, fix) = failure(&checks, ADDON);
        assert!(
            fix.contains("just winapp addon-install mcp-for-blender"),
            "{fix}"
        );
    }

    #[test]
    fn addon_disabled() {
        let probe =
            r#"B00T-PROBE {"addons":[{"module":"blender_mcp","enabled":false,"version":"2.11"}]}"#;
        let checks = doctor(&blender(0, probe, NETSTAT));
        let (why, fix) = failure(&checks, ADDON);
        assert!(why.contains("disabled"), "{why}");
        assert_eq!(fix, spec("blender").plugins[0].enable_hint);
    }

    #[test]
    fn addon_enabled_as_extension_counts() {
        let probe = r#"B00T-PROBE {"addons":[{"module":"blender_mcp","enabled":false,"version":"1"},{"module":"bl_ext.user_default.blender_mcp","enabled":true,"version":"2.11"}]}"#;
        let checks = doctor(&blender(0, probe, NETSTAT));
        assert!(passes(&checks, ADDON), "{checks:?}");
    }

    #[test]
    fn probe_garbage_or_crash() {
        let good = r#"B00T-PROBE {"addons":[]}"#;
        for (code, stdout) in [
            (0, "Error: Python: Traceback"),
            (0, "B00T-PROBE not json"),
            (0, r#"B00T-PROBE {"addons":[]} trailing"#),
            (11, good),
        ] {
            let host = installed();
            host.reply(0, "", &[]);
            host.reply(code, stdout, &[]);
            host.reply(0, NETSTAT, &[]);
            let checks = doctor(&host);
            let (why, _) = failure(&checks, ADDON);
            assert!(why.contains("probe"), "{why}");
            assert!(!why.contains('\n'), "{why}");
        }
    }

    #[test]
    fn port_on_all_interfaces_fails() {
        for address in ["0.0.0.0:9876", "192.168.1.5:9876"] {
            let line: &'static str = Box::leak(
                format!("  TCP    {address}   0.0.0.0:0   LISTENING   42\r\n").into_boxed_str(),
            );
            let checks = doctor(&blender(0, PROBE, line));
            let (why, fix) = failure(&checks, PORT);
            assert!(why.contains(address), "{why}");
            assert!(fix.contains("localhost"), "{fix}");
        }
    }

    #[test]
    fn port_not_listening() {
        // Another port that ends alike, and a connection rather than a listener.
        let netstat = "  TCP    0.0.0.0:19876   0.0.0.0:0   LISTENING   1\r\n  TCP    127.0.0.1:9876   127.0.0.1:50000   TIME_WAIT   0\r\n";
        let checks = doctor(&blender(0, PROBE, netstat));
        let Outcome::Skip(why) = outcome(&checks, PORT) else {
            panic!("{checks:?}");
        };
        assert!(why.contains("start the server in Blender"), "{why}");
    }

    #[test]
    fn port_unreadable_fails() {
        let host = installed();
        host.reply(0, "", &[]);
        host.reply(0, PROBE, &[]);
        host.reply(1, "", &[]);
        failure(&doctor(&host), PORT);
    }

    const PACKAGES: &str = "/c/Users/u/AppData/Roaming/kicad/9.0/installed_packages.json";

    fn kicad(packages: Option<&str>) -> Vec<Check> {
        let mut host = FakeHost::default();
        host.present.insert(PathBuf::from(
            "/c/Program Files/KiCad/9.0/bin/kicad-cli.exe",
        ));
        if let Some(text) = packages {
            host.files.insert(PathBuf::from(PACKAGES), text.to_string());
        }
        host.reply(0, "9.0.0\r\n", &[]);
        host.reply(0, "C:\\Users\\u\\AppData\\Roaming\r\n", &[]);
        run(&spec("kicad"), &winapps(), &host).unwrap()
    }

    #[test]
    fn kicad_counts_installed_packages() {
        for (file, count) in [
            (Some(r#"{"packages":[{},{}]}"#), "2 installed"),
            (Some(r#"{"packages":[]}"#), "0 installed"),
            (None, "0 installed"),
        ] {
            let checks = kicad(file);
            assert_eq!(checks.len(), 2);
            assert_eq!(*outcome(&checks, "packages"), Outcome::Pass(count.into()));
        }
    }

    #[test]
    fn kicad_fails_on_an_unreadable_package_list() {
        failure(&kicad(Some("{")), "packages");
    }
}
