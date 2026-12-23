# Windows App Runner Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `just winapp list|health|install|run` installs and drives Windows-native apps from WSL, one TOML file per app, starting with KiCad and Blender.

**Architecture:** A `winapp` module in `b00t-cli` with all Windows access behind a `Host` trait, so logic is tested with a fake host. Descriptions live in `winapps/` at the repo root (not under `_b00t_/`, where the datum scanner reads every `.toml`).

**Tech Stack:** Rust 2024, clap, serde, toml, serde_json, anyhow, chrono, tempfile (all already dependencies of `b00t-cli`).

**Spec:** `docs/superpowers/specs/2026-12-23-winapp-runner-design.md`

## Global Constraints

- Work in this worktree on branch `feat/windows-mcp-vendor`.
- Before any cargo command: `export CARGO_TARGET_DIR="$HOME/.cache/b00t-cargo-target"`.
- Versions are major.minor: KiCad `9.0`, Blender `4.5`.
- `install` never passes upgrade, force or licence-accepting flags; without `--apply` it runs nothing elevated.
- No test or task step performs a real elevated install.
- Every Windows program started from WSL gets closed stdin.
- `just` recipes stay thin; logic lives in Rust.
- Errors are one line naming the app, the step and what was expected. No retries.
- `b00t-cli datum validate --graph` still passes (the commit hook runs it).

## Review Focus

- A `wsl:` path for an output file that does not exist yet converts correctly (Task 2).
- winget lists `9.0.10` and `9.0.9`: the numerically newest patch is chosen (Task 4).
- The executable exists but its version cannot be read: `install` fails instead of installing over it (Task 4).
- Paths and arguments with spaces (`C:\Program Files\...`) arrive as single arguments (Task 3).
- A smoke test never passes on output left by an earlier run (Task 2).

---

## File Structure

| File | Responsibility |
|---|---|
| `b00t-cli/src/winapp/mod.rs` | module declarations |
| `b00t-cli/src/winapp/spec.rs` | description format, versions |
| `b00t-cli/src/winapp/host.rs` | `Host` trait, `WslHost`, test `FakeHost` |
| `b00t-cli/src/winapp/ops.rs` | state, health, run, install |
| `b00t-cli/src/winapp/record.rs` | invocation log |
| `b00t-cli/src/commands/winapp.rs` | clap surface and output |
| `winapps/{kicad,blender}.toml`, `winapps/fixtures/smoke.kicad_pcb` | app data |
| `winapps/winapp.just` | thin recipes |

All tests are `#[cfg(test)]` modules inside these files. Test command: `cargo test -p b00t-cli --lib winapp`.

---

### Task 1: Descriptions and versions

**Files:**
- Create: `b00t-cli/src/winapp/{mod.rs,spec.rs}`, `winapps/kicad.toml`, `winapps/blender.toml`
- Modify: `b00t-cli/src/lib.rs` (add `pub mod winapp;`)

**Interfaces:**
- Produces:
  - `struct AppSpec { name, winget_id, version: String, default_exe: String, exe: BTreeMap<String,String>, version_args: Vec<String>, smoke: Smoke }`
  - `struct Smoke { exe: Option<String>, args: Vec<String>, output: String, fixture: Option<String> }`
  - `fn load_specs(dir: &Path) -> Result<Vec<AppSpec>>` (sorted by name, only `*.toml` directly in `dir`)
  - `fn find_spec<'a>(specs: &'a [AppSpec], name: &str) -> Result<&'a AppSpec>`
  - `AppSpec::exe_path(&self, name: Option<&str>) -> Result<String>` (substitutes `{version}`)
  - `struct Version { major: u32, minor: u32, patch: u32 }` (`Ord`, `Display`), `fn find_version(text: &str) -> Option<Version>`, `Version::satisfies(&self, required: &str) -> bool`

- [ ] **Step 1: Write the failing tests** in `spec.rs`

```rust
#[test]
fn finds_first_version_in_tool_output() {
    assert_eq!(find_version("Blender 4.5.2 LTS\n\tbuild date").unwrap().to_string(), "4.5.2");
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
    assert_eq!(specs.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["blender", "kicad"]);
    assert_eq!(
        find_spec(&specs, "kicad").unwrap().exe_path(None).unwrap(),
        r"C:\Program Files\KiCad\9.0\bin\kicad-cli.exe"
    );
    assert!(find_spec(&specs, "nope").unwrap_err().to_string().contains("blender, kicad"));
}
```

- [ ] **Step 2:** Run `cargo test -p b00t-cli --lib winapp`. Expected: compile failure, items not found.

- [ ] **Step 3: Implement** the interfaces and write the two descriptions:

```toml
# winapps/kicad.toml
name = "kicad"
winget_id = "KiCad.KiCad"
version = "9.0"
default_exe = "cli"
version_args = ["version"]

[exe]
cli = 'C:\Program Files\KiCad\{version}\bin\kicad-cli.exe'
gui = 'C:\Program Files\KiCad\{version}\bin\kicad.exe'

[smoke]
args = ["pcb", "export", "gerbers", "--output", '{out}\', "{fixture}"]
fixture = "smoke.kicad_pcb"
output = "smoke-F_Cu.gtl"
```

```toml
# winapps/blender.toml
name = "blender"
winget_id = "BlenderFoundation.Blender"
version = "4.5"
default_exe = "blender"
version_args = ["--version"]

[exe]
blender = 'C:\Program Files\Blender Foundation\Blender {version}\blender.exe'

[smoke]
args = ["--background", "--factory-startup", "--python-exit-code", "1", "--python-expr", "import bpy; bpy.ops.wm.save_as_mainfile(filepath=r'{out}\\smoke.blend')"]
output = "smoke.blend"
```

- [ ] **Step 4:** Run the tests. Expected: 3 passed.
- [ ] **Step 5: Commit** `feat(winapp): app descriptions and version matching`

---

### Task 2: Host, state and health

**Files:**
- Create: `b00t-cli/src/winapp/{host.rs,ops.rs}`, `winapps/fixtures/smoke.kicad_pcb` (smallest board `kicad-cli` will plot, with `F.Cu`, `B.Cu`, `Edge.Cuts`)

**Interfaces:**
- Consumes: Task 1.
- Produces:
  - `struct Captured { code: i32, stdout: String }`
  - `trait Host { fn to_wsl(&self, win: &str) -> Result<PathBuf>; fn to_win(&self, wsl: &Path) -> Result<String>; fn exists(&self, p: &Path) -> bool; fn capture(&self, exe: &Path, args: &[String]) -> Result<Captured>; fn stream(&self, exe: &Path, args: &[String]) -> Result<i32>; fn temp_dir(&self) -> Result<tempfile::TempDir>; }`
  - `struct WslHost;` implementing it: `wslpath`; `Stdio::null()` for stdin; `temp_dir` under `cmd.exe /c echo %TEMP%`. `to_win` of a missing path converts the nearest existing ancestor and appends the rest with `\` (`wslpath -w` rejects missing paths).
  - `#[cfg(test)] struct FakeHost`: maps `C:\` to `/c/`, records every `(exe, args)`, answers `capture` from a queue, can create named files in the last temp dir when `capture` runs.
  - `enum State { Installed(Version), WrongVersion(Version), Unverified(String), Missing }`
  - `fn state(spec: &AppSpec, host: &dyn Host) -> Result<State>`
  - `fn health(spec: &AppSpec, fixtures: &Path, host: &dyn Host) -> Result<Version>`

- [ ] **Step 1: Write the failing tests**
  - `to_win_keeps_missing_leaf` (host.rs): a pure helper `join_missing(ancestor_win: &str, rest: &Path) -> String` gives `join_missing(r"C:\w", Path::new("a b/out.stl")) == r"C:\w\a b\out.stl"`.
  - `state_missing_when_exe_absent` → `State::Missing`, and no program was run.
  - `state_reports_wrong_version`: exe exists, output `10.0.1` → `WrongVersion`.
  - `state_unverified_when_version_unreadable`: exit 1, empty output → `Unverified`.
  - `health_substitutes_out_and_fixture`: recorded smoke args contain the Windows temp path for `{out}` and a copy of the fixture inside that temp dir for `{fixture}`; passes when the fake creates `output`.
  - `health_fails_without_output`: smoke exits 0 and creates nothing → error containing `kicad`, `smoke` and `smoke-F_Cu.gtl`.
  - `health_uses_fresh_directory`: two `health` calls get different temp dirs; the second fails when only the first produced output.

- [ ] **Step 2:** Run tests. Expected: compile failure.
- [ ] **Step 3: Implement** the interfaces.
- [ ] **Step 4:** Run tests. Expected: all pass.
- [ ] **Step 5: Commit** `feat(winapp): host abstraction, state and health`

---

### Task 3: Run and invocation record

**Files:**
- Modify: `b00t-cli/src/winapp/ops.rs`
- Create: `b00t-cli/src/winapp/record.rs`

**Interfaces:**
- Produces:
  - `fn convert_args(args: &[String], host: &dyn Host) -> Result<Vec<String>>` (only a leading `wsl:` is converted)
  - `fn run(spec: &AppSpec, exe: Option<&str>, args: &[String], host: &dyn Host) -> Result<i32>`
  - `struct Record { time: String, app: String, command: String, args: Vec<String>, exit_code: i32, duration_ms: u128, transcript: Option<String>, session: Option<String> }` (serde)
  - `fn append(path: &Path, record: &Record) -> Result<()>` (creates parent directories, one JSON line)
  - `fn log_path() -> PathBuf`: `$B00T_WINAPP_LOG`, else `$HOME/.b00t/winapp/invocations.jsonl`

- [ ] **Step 1: Write the failing tests**
  - `converts_only_wsl_prefixed_args`: `["wsl:/c/a b/x", "--o=wsl:/c/y"]` → `[r"C:\a b\x", "--o=wsl:/c/y"]`.
  - `run_passes_spaces_as_one_argument_and_returns_exit_code`: fake `stream` returns 7; result is 7; recorded args equal the input length.
  - `run_fails_when_exe_missing`: error names the app and the path; nothing executed.
  - `append_writes_one_json_line_per_record`: two appends → two lines, each parses with `app == "kicad"`.
- [ ] **Step 2:** Run tests. Expected: compile failure.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** Run tests. Expected: all pass.
- [ ] **Step 5: Commit** `feat(winapp): run and invocation log`

---

### Task 4: Install

**Files:** Modify `b00t-cli/src/winapp/ops.rs`

**Interfaces:**
- Produces:
  - `fn pick_version(winget_versions: &str, required: &str) -> Option<String>`
  - `enum InstallPlan { Present(Version), Install { args: Vec<String> } }`
  - `fn plan_install(spec: &AppSpec, host: &dyn Host) -> Result<InstallPlan>`; runs `winget.exe show --id <id> -e --versions`; `args` is exactly `["winget","install","--id",<id>,"-e","--version",<v>]`
  - `fn apply_install(spec: &AppSpec, args: &[String], win_admin: &Path, host: &dyn Host) -> Result<Option<String>>`; captures `bash <win_admin> logged <args...>`, prints its output, returns the path after the last `log: ` line, then requires `state` to be `Installed`

- [ ] **Step 1: Write the failing tests**
  - `picks_numerically_newest_patch`: input `"Found KiCad [KiCad.KiCad]\r\nVersion\r\n-------\r\n10.0.9\r\n9.0.9\r\n9.0.10\r\n9.0.0\r\n"`, required `9.0` → `Some("9.0.10")`; required `8.0` → `None`.
  - `plan_is_present_when_installed`: winget is never run.
  - `plan_builds_exact_args`: the argument list above, with no `upgrade`, `--force` or `--accept-`.
  - `plan_refuses_unverified`: `State::Unverified` → error, winget never run.
  - `plan_fails_when_winget_lacks_version` → error containing `9.0`.
  - `apply_returns_transcript_and_rechecks`: fake output ends `log: C:\x\admin.log`; returns it; a non-zero code or a still-missing exe is an error.
- [ ] **Step 2:** Run tests. Expected: compile failure.
- [ ] **Step 3: Implement.** `WrongVersion` is also an error: something else occupies the path.
- [ ] **Step 4:** Run tests. Expected: all pass.
- [ ] **Step 5: Commit** `feat(winapp): logged install with dry run by default`

---

### Task 5: CLI, recipes and acceptance on lappyx86

**Files:**
- Create: `b00t-cli/src/commands/winapp.rs`, `winapps/winapp.just`
- Modify: `b00t-cli/src/commands/mod.rs`, `b00t-cli/src/main.rs` (`Winapp` variant, dispatched like `Session` at main.rs:2733), `justfile` (`mod winapp 'winapps/winapp.just'`)

**Interfaces:**
- Produces: `b00t-cli winapp --dir <winapps> <list | health <app> | install <app> [--apply] | run <app> [--exe <name>] -- <args>...>`; `fn execute(&self) -> anyhow::Result<i32>`, and `main` exits with that code.
- `win_admin` is `<dir>/../_b00t_/scripts/win-admin.sh`; fixtures are `<dir>/fixtures`.
- `health`, `install` and `run` append a `Record`, on failure too (`session` from `B00T_SESSION`); `list` does not.

- [ ] **Step 1: Write the failing test** `parses_run_passthrough`: `["winapp","--dir","d","run","kicad","--","version","--help"]` parses with `args == ["version","--help"]`.
- [ ] **Step 2:** Run tests. Expected: compile failure.
- [ ] **Step 3: Implement** the command and recipes. Each recipe is one line calling `cargo run -q -p b00t-cli --bin b00t-cli -- winapp --dir "{{source_directory()}}" …`, with `[positional-arguments]` and `"$@"`.
- [ ] **Step 4:** Run tests. Expected: all pass.
- [ ] **Step 5: Acceptance.** Expected results:
  - `just winapp list` → `blender` installed 4.5.x, `kicad` installed 9.0.0.
  - `just winapp health kicad` and `just winapp health blender` → exit 0. If KiCad names the copper layer file differently, correct `output` in `kicad.toml`.
  - `just winapp run kicad -- version` → prints `9.0.0`.
  - `just winapp install kicad` → says already present; runs nothing elevated.
  - The log file has one line for each health, run and install above.
- [ ] **Step 6:** Run `cargo run -q -p b00t-cli --bin b00t-cli -- --path _b00t_ datum validate --graph`. Expected: `datum graph: valid`.
- [ ] **Step 7: Commit** `feat(winapp): CLI and just recipes`
