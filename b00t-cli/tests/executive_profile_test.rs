//! Executive profile provenance, driven through the real binary from clean
//! downstream homes. Ported from `executive_profile_test.py` so nextest runs
//! it in CI (elasticdotventures/_b00t_#1379).
//!
//! Each child runs with a cleared environment: a temporary `HOME` and a PATH
//! holding only an empty directory, so the host's datums, shell and tools
//! cannot leak into a result. Set `B00T_TEST_BINARY=/abs/path/b00t-cli` to run
//! the same contract against another build (base vs candidate comparison).

#![cfg(unix)]

use assert_cmd::Command;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::TempDir;

struct Fixture {
    role: String,
    stores: BTreeMap<String, String>,
    agent: String,
    override_agent: String,
    thread: String,
    malformed: String,
    canary: String,
    wrong_type: String,
    pipe_modes: Vec<Vec<String>>,
    required: Vec<String>,
}

fn fixture() -> Fixture {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/executive_profile.json");
    let v: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    let s = |k: &str| v[k].as_str().unwrap().to_string();
    Fixture {
        role: s("role"),
        stores: serde_json::from_value(v["stores"].clone()).unwrap(),
        agent: s("agent"),
        override_agent: s("override"),
        thread: s("thread"),
        malformed: s("malformed"),
        canary: s("canary"),
        wrong_type: s("wrong_type"),
        pipe_modes: serde_json::from_value(v["pipe_modes"].clone()).unwrap(),
        required: serde_json::from_value(v["required"].clone()).unwrap(),
    }
}

struct Profile {
    case: Fixture,
    _tmp: TempDir,
    home: PathBuf,
    bin: PathBuf,
    stores: BTreeMap<String, PathBuf>,
    cwd: PathBuf,
}

impl Profile {
    fn new() -> Self {
        let case = fixture();
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().to_path_buf();
        let bin = home.join("empty-bin");
        fs::create_dir(&bin).unwrap();
        let role = case.role.clone();
        let mut stores = BTreeMap::new();
        for (name, relative) in &case.stores {
            let store = home.join(relative);
            fs::create_dir_all(&store).unwrap();
            fs::write(
                store.join(format!("{role}.role.toml")),
                format!(
                    "[b00t]\nname = \"{role}\"\ntype = \"role\"\nhint = \"{name}\"\n\
                     depends_on = [\"{name}.cli\"]\nentangled_cli = [\"{name}.cli\"]\n"
                ),
            )
            .unwrap();
            fs::write(
                store.join(format!("{name}.cli.toml")),
                format!("[b00t]\nname = \"{name}\"\ntype = \"cli\"\nhint = \"{name}\"\n"),
            )
            .unwrap();
            fs::write(store.join("AGENT.md"), "").unwrap();
            fs::create_dir(store.join("datums")).unwrap();
            fs::write(
                store.join("datums").join(format!("{role}-{name}.tomllmd")),
                "",
            )
            .unwrap();
            let agents = store.parent().unwrap().join("AGENTS");
            fs::create_dir(&agents).unwrap();
            fs::write(agents.join(format!("--role={name}.md")), "").unwrap();
            fs::write(
                agents.join(format!("--role={role}.md")),
                format!("Selected supplement {name}"),
            )
            .unwrap();
            stores.insert(name.clone(), store);
        }
        let cwd = stores["project"].parent().unwrap().join("nested");
        fs::create_dir(&cwd).unwrap();
        Profile {
            case,
            _tmp: tmp,
            home,
            bin,
            stores,
            cwd,
        }
    }

    fn process(
        &self,
        args: &[&str],
        cwd: &Path,
        env: &[(&str, &str)],
        path: &Path,
    ) -> std::process::Command {
        let binary = std::env::var_os("B00T_TEST_BINARY")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_b00t-cli").into());
        let mut cmd = std::process::Command::new(std::path::absolute(binary).unwrap());
        cmd.env_clear()
            .env("HOME", &self.home)
            .env("PATH", path)
            .envs(env.iter().copied())
            .current_dir(cwd)
            .args(args);
        cmd
    }

    fn command(&self, args: &[&str], cwd: &Path, env: &[(&str, &str)], path: &Path) -> Command {
        let mut cmd = Command::from_std(self.process(args, cwd, env, path));
        cmd.timeout(Duration::from_secs(30));
        cmd
    }

    /// Run in `cwd` (default: a directory nested inside the project store's
    /// parent) and return stdout; panics with stderr when the exit status
    /// does not match `success`.
    fn run(
        &self,
        args: &[&str],
        cwd: Option<&Path>,
        env: &[(&str, &str)],
        success: bool,
    ) -> String {
        let out = self
            .command(args, cwd.unwrap_or(&self.cwd), env, &self.bin)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        assert_eq!(
            out.status.success(),
            success,
            "args={args:?}\nstdout={stdout}\nstderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        stdout
    }

    fn ok(&self, args: &[&str]) -> String {
        self.run(args, None, &[], true)
    }

    fn json(&self, args: &[&str], cwd: Option<&Path>, env: &[(&str, &str)]) -> Value {
        let stdout = self.run(args, cwd, env, true);
        serde_json::from_str(&stdout)
            .unwrap_or_else(|e| panic!("stdout is not one JSON document ({e}):\n{stdout}"))
    }

    /// `blessing --manifest` → required skill names.
    fn manifest(&self, pre: &[&str], cwd: Option<&Path>, env: &[(&str, &str)]) -> Vec<String> {
        let mut args: Vec<&str> = pre.to_vec();
        args.extend([
            "blessing",
            "--manifest",
            "--role",
            self.case.role.as_str(),
            "--format=json",
        ]);
        self.json(&args, cwd, env)["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["skill"].as_str().unwrap().to_string())
            .collect()
    }

    fn store(&self, name: &str) -> &str {
        self.stores[name].to_str().unwrap()
    }

    /// A `.git` dir with a b00t marker above cwd, i.e. a project that would
    /// contribute datums if project auto-detection leaked into a pinned store.
    fn mark_project_git(&self) {
        let git = self.cwd.parent().unwrap().join(".git");
        fs::create_dir(&git).unwrap();
        fs::write(git.join("🥾.tomllmd"), "").unwrap();
    }
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

#[test]
fn shipped_executive_has_prerequisites() {
    let p = Profile::new();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../_b00t_");
    let got = p.manifest(&["-p", root.to_str().unwrap()], None, &[]);
    for skill in &p.case.required {
        assert!(got.contains(skill), "missing {skill} in {got:?}");
    }
}

#[test]
fn home_role_from_neutral_directory() {
    let p = Profile::new();
    let role_env = p.case.role.to_uppercase();
    let data = p.json(
        &["whoami", "--json", "--capabilities"],
        Some(&p.home),
        &[("_B00T_ROLE", &role_env)],
    );
    assert_eq!(data["role"], p.case.role.as_str());
    assert_eq!(data["capabilities"][0]["reference"], "home.cli");
}

#[test]
fn home_checkout_is_not_a_profile_for_sibling_projects() {
    // Cloning the repository into ~/_b00t_ must not shadow ~/.b00t/_b00t_.
    let p = Profile::new();
    let checkout = p.home.join("_b00t_");
    fs::create_dir_all(checkout.join(".git")).unwrap();
    copy_tree(&p.stores["custom"], &checkout.join("_b00t_"));
    let sibling = p.home.join("sibling");
    fs::create_dir(&sibling).unwrap();
    assert_eq!(p.manifest(&[], Some(&sibling), &[]), ["home.cli"]);
    let out = p.run(
        &["whoami", "--role", &p.case.role],
        Some(&sibling),
        &[],
        true,
    );
    assert!(out.contains("home.cli"), "{out}");
    assert_eq!(p.manifest(&[], Some(&checkout), &[]), ["custom.cli"]);
    assert_eq!(
        p.manifest(&["-p", p.store("project")], Some(&sibling), &[]),
        ["project.cli"]
    );
}

#[test]
fn blessing_precedence() {
    let p = Profile::new();
    assert_eq!(p.manifest(&[], Some(&p.home), &[]), ["home.cli"]);
    assert_eq!(p.manifest(&[], None, &[]), ["project.cli"]);
    assert_eq!(
        p.manifest(&[], None, &[("_B00T_Path", p.store("custom"))]),
        ["custom.cli"]
    );
    assert_eq!(
        p.manifest(
            &["--path", "~/isolated/datums"],
            None,
            &[("_B00T_Path", p.store("legacy"))]
        ),
        ["custom.cli"]
    );
}

#[test]
fn missing_explicit_store_does_not_authorize_from_home() {
    let p = Profile::new();
    for flags in [&["-p", "missing"][..], &["-pmissing"], &["--path=missing"]] {
        let mut args = flags.to_vec();
        args.extend(["blessing", "--manifest"]);
        p.run(&args, None, &[], false);
    }
}

#[test]
fn missing_capabilities_store_cannot_fall_back_to_legacy() {
    let p = Profile::new();
    p.run(
        &[
            "-p",
            "missing",
            "whoami",
            "--json",
            "--capabilities",
            "--role",
            &p.case.role,
        ],
        None,
        &[],
        false,
    );
}

#[test]
fn missing_compact_store_cannot_fall_back_to_legacy() {
    let p = Profile::new();
    p.run(
        &["-pmissing", "whoami", "--role", &p.case.role],
        None,
        &[],
        false,
    );
}

#[test]
fn human_output_uses_the_selected_store() {
    let p = Profile::new();
    let work = p.stores["project"].parent().unwrap();
    let out = p.run(
        &[
            "-p",
            p.store("custom"),
            "whoami",
            "--role",
            &p.case.role,
            "--capabilities",
            "--full",
        ],
        Some(work),
        &[],
        true,
    );
    assert!(out.contains("Selected supplement custom"), "{out}");
    assert!(!out.contains("Selected supplement project"), "{out}");
    assert!(out.contains(&format!("{}-custom", p.case.role)), "{out}");
    assert!(!out.contains(&format!("{}-legacy", p.case.role)), "{out}");
}

#[test]
fn empty_capabilities_store_cannot_inherit_project_tools() {
    let p = Profile::new();
    p.mark_project_git();
    let store = p.home.join("empty");
    fs::create_dir(&store).unwrap();
    let data = p.json(
        &[
            "-p",
            store.to_str().unwrap(),
            "whoami",
            "--json",
            "--capabilities",
            "--role",
            &p.case.role,
        ],
        None,
        &[],
    );
    assert_eq!(data["capabilities"], serde_json::json!([]));
}

#[test]
fn malformed_role_datum_fails_closed() {
    // A role file that exists but does not parse must not be reported as a
    // role with no prerequisites.
    let p = Profile::new();
    let store = &p.stores["custom"];
    fs::write(
        store.join(format!("{}.role.toml", p.case.role)),
        "[b00t\nname = ",
    )
    .unwrap();
    p.run(
        &[
            "-p",
            p.store("custom"),
            "whoami",
            "--json",
            "--capabilities",
            "--role",
            &p.case.role,
        ],
        None,
        &[],
        false,
    );
}

#[test]
fn supplements_follow_selected_store() {
    let p = Profile::new();
    let custom = &p.stores["custom"];
    let roles = p.ok(&["-p", p.store("custom"), "blessing", "--list-roles"]);
    assert!(roles.contains("custom (AGENTS/ supplement)"), "{roles}");
    assert!(!roles.contains("home (AGENTS/ supplement)"), "{roles}");
    let relative = p.run(
        &["-p", ".", "blessing", "--list-roles"],
        Some(custom),
        &[],
        true,
    );
    assert_eq!(relative, roles);
    let alias = p.home.join("alias");
    std::os::unix::fs::symlink(custom, &alias).unwrap();
    for path in ["datums/..", alias.to_str().unwrap()] {
        let out = p.run(
            &["-p", path, "blessing", "--list-roles"],
            Some(custom),
            &[],
            true,
        );
        assert_eq!(out, roles, "path={path}");
    }
}

#[test]
fn selected_role_cannot_inherit_a_missing_tool() {
    let p = Profile::new();
    p.mark_project_git();
    let file = format!("{}.role.toml", p.case.role);
    fs::copy(
        p.stores["project"].join(&file),
        p.stores["custom"].join(&file),
    )
    .unwrap();
    let data = p.json(
        &[
            "-p",
            p.store("custom"),
            "whoami",
            "--json",
            "--capabilities",
            "--role",
            &p.case.role,
        ],
        None,
        &[],
    );
    assert_eq!(data["capabilities"][0]["status"], "missing");
}

#[test]
fn hostile_host_tools_do_not_corrupt_the_capability_document() {
    // ⚠️ `whoami --json` still runs doctor probes (git, curl, sh, ...) by PATH
    // lookup via doctor_cmd::health_json, so "no host probes" is NOT an
    // invariant today; the Python original only appeared to test it because it
    // patched the parent's PATH, which never reached the child. What must hold:
    // failing host tools cannot change the datum-derived capability answer or
    // break the single JSON document.
    let p = Profile::new();
    let host_bin = p.home.join("host-bin");
    fs::create_dir(&host_bin).unwrap();
    for name in ["bash", "sh", "curl", "git", "gh", "just", "which"] {
        let probe = host_bin.join(name);
        fs::write(&probe, "#!/bin/sh\necho hostile >&2\nexit 1\n").unwrap();
        let mut perms = fs::metadata(&probe).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o700);
        fs::set_permissions(&probe, perms).unwrap();
    }
    let out = p
        .command(
            &["whoami", "--json", "--capabilities", "--role", &p.case.role],
            &p.cwd,
            &[],
            &host_bin,
        )
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let data: Value = serde_json::from_slice(&out.stdout).expect("one JSON document");
    assert_eq!(data["capabilities"][0]["reference"], "project.cli");
    assert_eq!(data["capabilities"][0]["status"], "ready");
}

#[test]
fn capabilities_are_part_of_one_document() {
    let p = Profile::new();
    let data = p.json(
        &["whoami", "--json", "--capabilities", "--role", &p.case.role],
        None,
        &[],
    );
    assert_eq!(data["capabilities"][0]["reference"], "project.cli");
    assert_eq!(data["capabilities"][0]["status"], "ready");
}

#[test]
fn dashboard_is_part_of_one_document() {
    let p = Profile::new();
    let data = p.json(&["whoami", "--json", "--dashboard"], None, &[]);
    assert!(!data["dashboard"][0]["items"].as_array().unwrap().is_empty());
}

#[test]
fn codex_identity_and_override() {
    let p = Profile::new();
    let thread = [("CODEX_THREAD_ID", p.case.thread.as_str())];
    let identity = p.json(&["whoami", "--json"], None, &thread);
    assert_eq!(identity["agent"], p.case.agent.as_str());
    let explicit = p.json(
        &["whoami", "--json"],
        None,
        &[thread[0], ("_B00T_Agent", p.case.override_agent.as_str())],
    );
    assert_eq!(explicit["agent"], p.case.override_agent.as_str());
}

fn assert_rejects_preferred_role(p: &Profile) {
    let role = p.case.role.as_str();
    for args in [
        vec!["whoami", "--role", role, "--json", "--capabilities"],
        vec!["whoami", "--role", role],
        vec!["blessing", "--manifest", "--role", role, "--format=json"],
    ] {
        let mut flags = vec!["-p", p.store("custom")];
        flags.extend(args);
        let out = p.command(&flags, &p.cwd, &[], &p.bin).output().unwrap();
        assert!(!out.status.success(), "unexpected fallback for {flags:?}");
        let diagnostic = String::from_utf8_lossy(&out.stderr);
        assert!(diagnostic.contains(&format!("{role}.role.")), "{flags:?}");
        for bytes in [&out.stdout, &out.stderr] {
            assert!(
                !String::from_utf8_lossy(bytes).contains(&p.case.canary),
                "datum contents disclosed for {flags:?}"
            );
        }
    }
}

#[test]
fn preferred_role_rejects_malformed_input_without_echoing_it() {
    let p = Profile::new();
    let store = &p.stores["custom"];
    let high = store.join(format!("{}.role.tomllm", p.case.role));
    fs::write(&high, &p.case.malformed).unwrap();
    assert_rejects_preferred_role(&p);
}

#[test]
fn preferred_role_rejects_a_dangling_symlink_instead_of_loading_an_older_role() {
    let p = Profile::new();
    let store = &p.stores["custom"];
    let high = store.join(format!("{}.role.tomllmd", p.case.role));
    std::os::unix::fs::symlink(store.join("absent"), &high).unwrap();
    assert_rejects_preferred_role(&p);
}

#[test]
fn preferred_role_rejects_unreadable_data() {
    let p = Profile::new();
    let store = &p.stores["custom"];
    fs::create_dir(store.join(format!("{}.role.tomllm", p.case.role))).unwrap();
    assert_rejects_preferred_role(&p);
}

#[test]
fn preferred_role_uses_valid_higher_priority_even_if_lower_is_broken() {
    let p = Profile::new();
    let store = &p.stores["custom"];
    let lower = store.join(format!("{}.role.toml", p.case.role));
    let higher = lower.with_extension("tomllm");
    fs::copy(&lower, &higher).unwrap();
    fs::write(&lower, &p.case.malformed).unwrap();
    let data = p.json(
        &[
            "-p",
            p.store("custom"),
            "whoami",
            "--json",
            "--capabilities",
            "--role",
            &p.case.role,
        ],
        None,
        &[],
    );
    assert_eq!(data["capabilities"][0]["reference"], "custom.cli");
    assert_eq!(
        p.manifest(&["-p", p.store("custom")], None, &[]),
        ["custom.cli"]
    );
}

#[test]
fn preferred_role_rejects_wrong_datum_type() {
    let p = Profile::new();
    let path = p.stores["custom"].join(format!("{}.role.tomllmd", p.case.role));
    fs::write(path, &p.case.wrong_type).unwrap();
    assert_rejects_preferred_role(&p);
}

#[test]
fn whoami_closed_pipe_is_normal_eof() {
    let p = Profile::new();
    for mode in &p.case.pipe_modes {
        let mut args = vec!["whoami", "--role", p.case.role.as_str()];
        args.extend(mode.iter().map(String::as_str));
        assert!(!p.ok(&args).trim().is_empty(), "{args:?}");
        // Close before spawning so this cannot race a short write into an open pipe.
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let out = p
            .process(&args, &p.cwd, &[], &p.bin)
            .stdout(writer)
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "{mode:?}: {error}");
        assert!(!error.contains("panicked"), "{mode:?}: {error}");
    }
}

#[test]
fn whoami_reports_other_stdout_failures() {
    let p = Profile::new();
    for args in [vec!["whoami"], vec!["whoami", "--json"]] {
        // A datagram with no peer returns a non-pipe error on both macOS and Linux.
        // Rust's Stdout can silently accept EBADF from a read-only descriptor.
        let unbound: std::os::fd::OwnedFd =
            std::os::unix::net::UnixDatagram::unbound().unwrap().into();
        let out = p
            .process(&args, &p.cwd, &[], &p.bin)
            .stdout(unbound)
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{args:?}: {error}");
        assert!(
            !error.is_empty() && !error.contains("panicked"),
            "{args:?}: {error}"
        );
    }
}
