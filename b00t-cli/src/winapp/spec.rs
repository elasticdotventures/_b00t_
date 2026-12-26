//! App descriptions (`winapps/*.toml`) and version comparison.

use anyhow::{Context, Result, anyhow};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

/// One installable Windows app.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppSpec {
    pub name: String,
    pub winget_id: String,
    /// Oldest acceptable `major.minor.patch`.
    pub min_version: String,
    /// Key into `exe` used when the caller names none.
    pub default_exe: String,
    /// Windows paths by short name; `{version}` stands for the version in an
    /// installed folder name.
    pub exe: BTreeMap<String, String>,
    /// Arguments that make the default executable print its version.
    pub version_args: Vec<String>,
    pub smoke: Smoke,
    /// Add-ons `doctor` checks.
    #[serde(default, rename = "plugin")]
    pub plugins: Vec<Plugin>,
    /// The app's list of installed packages, relative to `%APPDATA%`;
    /// `{version}` as in `exe`.
    pub packages: Option<String>,
}

/// An add-on of an app, served by a container component.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plugin {
    pub name: String,
    /// Folder under `winapps/containers`.
    pub component: String,
    /// Module name the app knows the add-on by.
    pub addon_module: String,
    /// Display names the add-on calls itself, for a copy installed under
    /// another module name.
    #[serde(default)]
    pub addon_names: Vec<String>,
    /// TCP port the add-on's server listens on, unless its preferences say.
    pub port: u16,
    /// What to tell the user when the add-on is installed but disabled.
    pub enable_hint: String,
}

/// A headless run that proves the install works.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Smoke {
    pub exe: Option<String>,
    pub args: Vec<String>,
    /// File the run must produce.
    pub output: String,
    /// Input file the run needs.
    pub fixture: Option<String>,
}

impl AppSpec {
    /// The path of an executable, `{version}` not yet replaced.
    pub fn exe_template(&self, name: Option<&str>) -> Result<&str> {
        let name = name.unwrap_or(&self.default_exe);
        let path = self.exe.get(name).ok_or_else(|| {
            let known: Vec<&str> = self.exe.keys().map(String::as_str).collect();
            anyhow!(
                "{}: no executable '{name}' (have: {})",
                self.name,
                known.join(", ")
            )
        })?;
        Ok(path)
    }
}

/// Load every `*.toml` directly in `dir`, sorted by app name.
pub fn load_specs(dir: &Path) -> Result<Vec<AppSpec>> {
    let read = || format!("cannot read {}", dir.display());
    let mut specs = Vec::new();
    for entry in std::fs::read_dir(dir).with_context(read)? {
        let path = entry.with_context(read)?.path();
        if !path.is_file() || path.extension().is_none_or(|e| e != "toml") {
            continue;
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        // toml's Display is a multi-line source excerpt; keep the message only.
        let spec: AppSpec = toml::from_str(&text).map_err(|e| {
            let why: Vec<&str> = e.message().split_whitespace().collect();
            anyhow!("{}: {}", path.display(), why.join(" "))
        })?;
        specs.push(spec);
    }
    specs.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(specs)
}

pub fn find_spec<'a>(specs: &'a [AppSpec], name: &str) -> Result<&'a AppSpec> {
    specs.iter().find(|s| s.name == name).ok_or_else(|| {
        let known: Vec<&str> = specs.iter().map(|s| s.name.as_str()).collect();
        anyhow!("unknown app '{name}' (have: {})", known.join(", "))
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

impl Version {
    /// True when this is `min` or newer; false when `min` names no version.
    pub fn at_least(&self, min: &str) -> bool {
        find_version(min).is_some_and(|m| *self >= m)
    }
}

/// First `major.minor[.patch]` in `text`; a missing patch is 0.
pub fn find_version(text: &str) -> Option<Version> {
    let re = regex::Regex::new(r"(\d+)\.(\d+)(?:\.(\d+))?").expect("static version regex");
    re.captures_iter(text).find_map(|c| {
        Some(Version {
            major: c[1].parse().ok()?,
            minor: c[2].parse().ok()?,
            patch: c.get(3).map_or(Ok(0), |p| p.as_str().parse()).ok()?,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn finds_first_version_in_tool_output() {
        assert_eq!(
            find_version("Blender 4.5.2 LTS\n\tbuild date")
                .unwrap()
                .to_string(),
            "4.5.2"
        );
        assert_eq!(find_version("9.0.0\r\n").unwrap().to_string(), "9.0.0");
        assert!(find_version("no digits here").is_none());
    }

    #[test]
    fn at_least_compares_all_three_parts() {
        let v = find_version("9.0.7").unwrap();
        assert!(v.at_least("9.0.7") && v.at_least("8.9.9"));
        assert!(!v.at_least("9.0.8") && !v.at_least("10.0.0"));
        assert!(!v.at_least("not a version"));
    }

    #[test]
    fn shipped_descriptions_load() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../winapps");
        let specs = load_specs(&dir).unwrap();
        assert_eq!(
            specs.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            ["blender", "kicad"]
        );
        assert_eq!(
            find_spec(&specs, "kicad")
                .unwrap()
                .exe_template(None)
                .unwrap(),
            r"C:\Program Files\KiCad\{version}\bin\kicad-cli.exe"
        );
        assert_eq!(find_spec(&specs, "blender").unwrap().min_version, "5.3.1");
        assert_eq!(find_spec(&specs, "kicad").unwrap().min_version, "11.0.0");
        assert!(
            find_spec(&specs, "nope")
                .unwrap_err()
                .to_string()
                .contains("blender, kicad")
        );
    }

    #[test]
    fn errors_are_one_line() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("bad.toml"), "name = [\n").unwrap();
        let load = format!("{:#}", load_specs(dir.path()).unwrap_err());
        assert!(load.contains("bad.toml") && !load.contains('\n'), "{load}");

        let shipped = Path::new(env!("CARGO_MANIFEST_DIR")).join("../winapps");
        let specs = load_specs(&shipped).unwrap();
        let exe = find_spec(&specs, "kicad")
            .unwrap()
            .exe_template(Some("nope"))
            .unwrap_err()
            .to_string();
        assert!(exe.contains("cli, gui") && !exe.contains('\n'), "{exe}");
    }
}
