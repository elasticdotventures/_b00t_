//! Say whether an app and its add-ons work, and if not how to fix it.
//! Changes no app or add-on settings; starts Blender in the background with
//! your add-ons.

use crate::winapp::host::Host;
use crate::winapp::ops::{self, State};
use crate::winapp::spec::{AppSpec, Plugin};
use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use std::cell::OnceCell;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::time::Duration;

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
/// Longest the app may take to start and answer the probe.
const PROBE_LIMIT: Duration = Duration::from_secs(120);

#[derive(Deserialize)]
struct Probe {
    addons: Vec<Addon>,
}

#[derive(Deserialize)]
struct Addon {
    module: String,
    /// `bl_info` name.
    #[serde(default)]
    name: String,
    enabled: bool,
    #[serde(default)]
    version: String,
    /// From the add-on's preferences; absent unless it is enabled and has them.
    port: Option<u16>,
    bind_address: Option<String>,
    allow_remote_connections: Option<bool>,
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
    // Blender starts once, however many checks ask.
    let probed = OnceCell::new();
    let addons = || {
        probed
            .get_or_init(|| probe(spec, winapps_dir, host).map_err(one_line))
            .as_ref()
    };
    for plugin in &spec.plugins {
        add(format!("{} image", plugin.name), &|| image(plugin, host));
        add(format!("{} add-on", plugin.name), &|| match addons() {
            Ok(addons) => addon(plugin, find(addons, plugin)),
            Err(why) => fail(
                format!("probe failed: {why}"),
                format!(
                    "start {} once by hand and fix what it reports, then run doctor again",
                    spec.name
                ),
            ),
        });
        add(format!("{} port", plugin.name), &|| {
            let found = addons().ok().and_then(|addons| find(addons, plugin));
            port(plugin.port, found, host)
        });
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
    let out = host.capture_within(&exe, &args, PROBE_LIMIT)?;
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

/// The plugin's add-on among what the app sees.
fn find<'a>(addons: &'a [Addon], plugin: &Plugin) -> Option<&'a Addon> {
    // An extension is `bl_ext.<repository>.<module>`. A copy installed by hand
    // has whatever module name its file has, so its own name counts too. Of
    // two copies, the enabled one is what the app uses.
    let extension = format!(".{}", plugin.addon_module);
    addons
        .iter()
        .filter(|a| {
            a.module == plugin.addon_module
                || (a.module.starts_with("bl_ext.") && a.module.ends_with(&extension))
                || plugin.addon_names.contains(&a.name)
        })
        .max_by_key(|a| a.enabled)
}

fn addon(plugin: &Plugin, found: Option<&Addon>) -> Outcome {
    match found {
        Some(a) if a.enabled => pass(a.version.clone()),
        Some(_) => fail("installed but disabled", plugin.enable_hint.clone()),
        None => fail(
            "not installed",
            format!("just winapp addon-install {}", plugin.component),
        ),
    }
}

/// A TCP socket Windows listens on.
struct Listener {
    address: SocketAddr,
    pid: Option<u32>,
}

fn is_loopback(ip: IpAddr) -> bool {
    ip.to_canonical().is_loopback()
}

/// Who listens on `port`, by Windows' own account.
fn listeners(port: u16, host: &dyn Host) -> Result<Vec<Listener>> {
    // No `-p TCP`: that would leave out IPv6.
    let args = ["-ano".to_string()];
    let out = host
        .capture(Path::new("netstat.exe"), &args)
        .context("netstat.exe")?;
    if out.code != 0 {
        bail!("netstat.exe: exit {}", out.code);
    }
    let mut rows = 0;
    let mut listeners = Vec::new();
    for line in out.stdout.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let ["TCP", local, foreign, rest @ ..] = fields.as_slice() else {
            continue;
        };
        let Ok(address) = local.parse::<SocketAddr>() else {
            continue;
        };
        rows += 1;
        // A listener is told by its foreign port 0: the state column is localized.
        if foreign.ends_with(":0") && address.port() == port {
            let pid = rest.last().and_then(|pid| pid.parse().ok());
            listeners.push(Listener { address, pid });
        }
    }
    if rows == 0 {
        bail!("netstat.exe printed no TCP rows");
    }
    Ok(listeners)
}

fn describe<'a>(listeners: impl IntoIterator<Item = &'a Listener>) -> String {
    listeners
        .into_iter()
        .map(|l| match l.pid {
            Some(pid) => format!("{} (PID {pid})", l.address),
            None => l.address.to_string(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The bind address the add-on is set to open to other machines, if it is.
fn remote_bind(addon: &Addon) -> Option<&str> {
    let bind = addon.bind_address.as_deref()?.trim();
    let local =
        bind.eq_ignore_ascii_case("localhost") || bind.parse::<IpAddr>().is_ok_and(is_loopback);
    (addon.allow_remote_connections == Some(true) && !local).then_some(bind)
}

/// Is the add-on's server, or its configuration, open to other machines? It
/// runs any Python sent to it without a password, so only loopback is
/// acceptable. `fallback` is the port when the add-on does not say.
fn port(fallback: u16, addon: Option<&Addon>, host: &dyn Host) -> Outcome {
    let port = addon.and_then(|a| a.port).unwrap_or(fallback);
    let listeners = listeners(port, host);
    let exposed: Vec<&Listener> = listeners
        .iter()
        .flatten()
        .filter(|l| !is_loopback(l.address.ip()))
        .collect();
    let remote = addon.and_then(remote_bind);
    let fix = "in Blender set the add-on's Bind Address to localhost, turn off \
               Allow Remote Connections and restart the server";
    if !exposed.is_empty() {
        return fail(
            format!(
                "listening on {}: other machines can run Python without a password",
                describe(exposed)
            ),
            fix,
        );
    }
    if let Some(bind) = remote {
        let now = match &listeners {
            Ok(found) if !found.is_empty() => format!("; now listening on {}", describe(found)),
            _ => String::new(),
        };
        return fail(
            format!(
                "Allow Remote Connections is on with Bind Address {bind}: \
                 other machines can run Python without a password{now}"
            ),
            fix,
        );
    }
    match listeners {
        Err(e) => fail(
            format!("cannot list ports: {}", one_line(e)),
            "check that `netstat.exe -ano` works from WSL",
        ),
        Ok(found) if found.is_empty() => Outcome::Skip(format!(
            "nothing listens on {port}; start the server in Blender"
        )),
        Ok(found) => pass(describe(&found)),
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
        let folder = host.to_wsl(appdata)?;
        if !host.exists(&folder) {
            bail!("the %APPDATA% folder {} does not exist", folder.display());
        }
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
    use std::time::Duration;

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
        assert_eq!(calls[3].1, ["-ano"]);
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
    fn addon_installed_by_hand_is_found_by_its_name() {
        for name in ["MCP for Blender", "Blender MCP"] {
            let probe: &'static str = Box::leak(
                format!(r#"B00T-PROBE {{"addons":[{{"module":"addon","name":"{name}","enabled":true,"version":"1.2"}}]}}"#)
                    .into_boxed_str(),
            );
            let checks = doctor(&blender(0, probe, NETSTAT));
            assert_eq!(
                *outcome(&checks, ADDON),
                Outcome::Pass("1.2".into()),
                "{name}"
            );
        }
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
    fn a_probe_that_hangs_fails_and_is_not_started_twice() {
        let mut host = installed();
        host.hangs.insert(PathBuf::from(BLENDER));
        host.reply(0, "", &[]);
        host.reply(0, "", &[]);
        host.reply(0, NETSTAT, &[]);
        let checks = doctor(&host);
        let (why, _) = failure(&checks, ADDON);
        assert!(why.contains("no answer within 120 s"), "{why}");
        assert!(passes(&checks, PORT));
        assert_eq!(*host.limits.borrow(), [(2, Duration::from_secs(120))]);
        assert_eq!(host.calls.borrow().len(), 4);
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

    /// A probe line for one enabled add-on with these preferences.
    fn prefs(port: u16, bind: &str, remote: bool) -> &'static str {
        Box::leak(
            format!(r#"B00T-PROBE {{"addons":[{{"module":"blender_mcp","enabled":true,"version":"2.11","port":{port},"bind_address":"{bind}","allow_remote_connections":{remote}}}]}}"#)
                .into_boxed_str(),
        )
    }

    const ELSEWHERE: &str = "  TCP    0.0.0.0:135   0.0.0.0:0   LISTENING   13\r\n";

    #[test]
    fn port_is_the_one_configured_in_the_addon() {
        // 9876 is exposed but is not the add-on's port; 9999 is.
        let netstat = "  TCP    0.0.0.0:9876   0.0.0.0:0   LISTENING   1\r\n  TCP    127.0.0.1:9999   0.0.0.0:0   LISTENING   7\r\n";
        let checks = doctor(&blender(0, prefs(9999, "localhost", false), netstat));
        assert_eq!(
            *outcome(&checks, PORT),
            Outcome::Pass("127.0.0.1:9999 (PID 7)".into())
        );
    }

    #[test]
    fn remote_connections_allowed_fails_even_when_nothing_listens() {
        for bind in ["0.0.0.0", "192.168.1.5"] {
            let checks = doctor(&blender(0, prefs(9876, bind, true), ELSEWHERE));
            let (why, fix) = failure(&checks, PORT);
            assert!(why.contains(bind), "{why}");
            assert!(fix.contains("Allow Remote Connections"), "{fix}");
        }
    }

    #[test]
    fn loopback_bind_or_no_opt_in_is_not_exposed() {
        for (bind, remote) in [("localhost", true), ("127.0.0.1", true), ("0.0.0.0", false)] {
            let checks = doctor(&blender(0, prefs(9876, bind, remote), NETSTAT));
            assert!(passes(&checks, PORT), "{bind} {remote}: {checks:?}");
        }
    }

    #[test]
    fn port_listeners_on_ipv6_are_seen() {
        for address in ["[::]:9876", "[fe80::1%12]:9876"] {
            let line: &'static str = Box::leak(
                format!("  TCP    {address}   [::]:0   LISTENING   42\r\n").into_boxed_str(),
            );
            let checks = doctor(&blender(0, PROBE, line));
            let (why, _) = failure(&checks, PORT);
            assert!(why.contains("(PID 42)"), "{why}");
        }
        let loopback = "  TCP    [::1]:9876   [::]:0   LISTENING   5\r\n";
        assert!(passes(&doctor(&blender(0, PROBE, loopback)), PORT));
    }

    #[test]
    fn netstat_without_a_tcp_row_fails() {
        for netstat in [
            "",
            "Active Connections\r\n",
            "  UDP    0.0.0.0:123   *:*   4\r\n",
        ] {
            let checks = doctor(&blender(0, PROBE, netstat));
            let (why, _) = failure(&checks, PORT);
            assert!(why.contains("no TCP"), "{why}");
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

    const PACKAGES: &str = "/c/Users/u/AppData/Roaming/kicad/11.0/installed_packages.json";

    fn kicad(packages: Option<&str>) -> Vec<Check> {
        let mut host = FakeHost::default();
        host.present.insert(PathBuf::from(
            "/c/Program Files/KiCad/11.0/bin/kicad-cli.exe",
        ));
        if let Some(text) = packages {
            host.files.insert(PathBuf::from(PACKAGES), text.to_string());
        }
        host.present
            .insert(PathBuf::from("/c/Users/u/AppData/Roaming"));
        host.reply(0, "11.0.0\r\n", &[]);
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
    fn kicad_fails_when_appdata_is_not_there() {
        let mut host = FakeHost::default();
        host.present.insert(PathBuf::from(
            "/c/Program Files/KiCad/11.0/bin/kicad-cli.exe",
        ));
        host.reply(0, "11.0.0\r\n", &[]);
        host.reply(0, "C:\\Users\\gone\\AppData\\Roaming\r\n", &[]);
        let checks = run(&spec("kicad"), &winapps(), &host).unwrap();
        let (why, _) = failure(&checks, "packages");
        assert!(why.contains("does not exist"), "{why}");
    }

    #[test]
    fn kicad_fails_on_an_unreadable_package_list() {
        failure(&kicad(Some("{")), "packages");
    }
}
