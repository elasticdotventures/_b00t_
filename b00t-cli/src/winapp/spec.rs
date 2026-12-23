//! App descriptions (`winapps/*.toml`) and version matching.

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
    /// Required `major.minor`.
    pub version: String,
    /// Key into `exe` used when the caller names none.
    pub default_exe: String,
    /// Windows paths by short name; `{version}` is replaced by `version`.
    pub exe: BTreeMap<String, String>,
    /// Arguments that make the default executable print its version.
    pub version_args: Vec<String>,
    pub smoke: Smoke,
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
    pub fn exe_path(&self, name: Option<&str>) -> Result<String> {
        let name = name.unwrap_or(&self.default_exe);
        let path = self.exe.get(name).ok_or_else(|| {
            let known: Vec<&str> = self.exe.keys().map(String::as_str).collect();
            anyhow!(
                "{}: no executable '{name}' (have: {})",
                self.name,
                known.join(", ")
            )
        })?;
        Ok(path.replace("{version}", &self.version))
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
    /// True when `required` names the same major and minor.
    pub fn satisfies(&self, required: &str) -> bool {
        find_version(required).is_some_and(|r| (r.major, r.minor) == (self.major, self.minor))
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
    fn satisfies_compares_major_and_minor_only() {
        let v = find_version("9.0.7").unwrap();
        assert!(v.satisfies("9.0"));
        assert!(!v.satisfies("9.1"));
        assert!(!v.satisfies("10.0"));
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
            find_spec(&specs, "kicad").unwrap().exe_path(None).unwrap(),
            r"C:\Program Files\KiCad\9.0\bin\kicad-cli.exe"
        );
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
            .exe_path(Some("nope"))
            .unwrap_err()
            .to_string();
        assert!(exe.contains("cli, gui") && !exe.contains('\n'), "{exe}");
    }
}
