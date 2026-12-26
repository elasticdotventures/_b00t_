# winapp doctor Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:subagent-driven-development. Steps are checkboxes.

**Goal:** `winapp doctor <app>` diagnoses an app and its plugins; supporting tools run from Podman images.

**Architecture:** Extend `b00t-cli/src/winapp` (all host access goes through the `Host` trait so it is testable with `FakeHost`). Plugins are declared in `winapps/<app>.toml`. Container components are folders under `winapps/containers/`.

**Tech Stack:** Rust 2024, clap, serde/toml, just, podman 5.7, Python only inside Blender.

**Spec:** docs/superpowers/specs/2026-12-23-winapp-doctor-design.md

## Global Constraints
- Blender `min_version = "5.3.1"`; KiCad `min_version = "9.0.0"`.
- `doctor` never changes anything. Output lines: `PASS  <check>`, `FAIL  <check>: <why>` followed by `      fix: <what to do>`, `SKIP  <check>: <why>`. Exit 1 if any FAIL.
- Never install anything on the Windows host. Host-changing commands print what they would do unless `--apply`; do not run `--apply`.
- Images: `localhost/b00t/<component>:current`. mcp-for-blender version `2.7.0`; env `DISABLE_TELEMETRY=true`, `BLENDERMCP_NO_UPDATE_CHECK=1`, `BLENDER_MCP_SAFE_MODE=1`.
- Tests: `export CARGO_TARGET_DIR=$HOME/.cache/b00t-cargo-target PATH=$HOME/.cargo/bin:$HOME/.local/bin:$PATH; cargo test -p b00t-cli winapp`.
- Commit messages end with `Co-Authored-By: Claude Sonnet 5.6 <noreply@anthropic.com>`. Do not push.

## Review Focus
1. Two version folders, or a leftover folder with no executable (this machine has an empty `Blender 4.5`): the newest folder that has the exe wins; none means Missing, not an error.
2. `podman` absent or the image not built: FAIL with the build command, not a crash.
3. The probe prints noise around its JSON, or Blender crashes: the plugin check FAILs saying so.
4. Port 9876 bound to `0.0.0.0`: FAIL (runs any Python without a password).
5. A caller directory with spaces for the `tool` recipe: mounted intact.

---

### Task 1: Minimum version and version discovery
**Files:** Modify `b00t-cli/src/winapp/{spec,host,ops}.rs`, `b00t-cli/src/commands/winapp.rs`, `winapps/{blender,kicad}.toml`.

**Interfaces — Produces:**
- `AppSpec.min_version: String` (replaces `version`); `AppSpec::exe_template(&self, name: Option<&str>) -> Result<&str>`
- `Host::subdirs(&self, p: &Path) -> Vec<String>` (empty when `p` is absent)
- `ops::locate(spec, exe: Option<&str>, host) -> Result<Option<(String /*windows exe*/, String /*folder version*/)>>`: expand `{version}` by listing the parent of the path component that contains it; newest existing exe first
- `Version::at_least(&self, min: &str) -> bool`; `State::TooOld(Version)` (replaces `WrongVersion`)

- [ ] Failing tests: `locate_picks_newest_folder_with_exe` (folders `4.5` empty, `5.3`, `5.4` empty -> `5.3`), `locate_none_when_no_exe`, `state_too_old` (5.3.0 vs 5.3.1), `state_accepts_newer_major_minor` (5.4.0), `pick_version_same_major_at_least_min` (from `5.3.0, 5.3.1, 6.0.0` pick `5.3.1`; only `5.3.0` -> None)
- [ ] Run them; expect failure
- [ ] Implement; keep `health`, `run`, `plan_install`, `list` working on `locate`. Messages say `5.3.1 or newer`
- [ ] All winapp tests pass
- [ ] Commit `feat(winapp): require a minimum version and find installed version folders`

### Task 2: Container components
**Files:** Create `winapps/containers/mcp-for-blender/Containerfile`, `winapps/containers/kicad-cli/Containerfile`, `winapps/containers/README.md`, `winapps/containers/components.sh`, `winapps/containers/components.test.sh`; modify `winapps/winapp.just`.

**Interfaces — Produces:** recipes `just winapp build <c> [version]`, `just winapp mcp <c>` (`podman run -i --rm --network=host`), `just winapp tool <c> -- args…` (`--network=none`, caller dir at `/work`), `just winapp addon-install <c> [--apply]`. `build` passes `--pull=newer` and `--build-arg VERSION=…` when a version is given, tags `:current`. `addon-install` mounts the Blender user add-ons folder of the installed Blender and runs `install-addon` with `BLENDERMCP_ADDONS_DIR=/addons`.

- [ ] Failing test: `components.test.sh` with a fake `podman` on PATH asserts the exact argv of build/mcp/tool/addon-install dry run; unknown component exits non-zero naming the available ones; a cwd with a space is mounted intact
- [ ] Implement; `ARG VERSION=2.7.0`; non-root user in images where the base allows
- [ ] Test passes; then build both images for real; `just winapp tool kicad-cli -- version` prints 9.x; an MCP `initialize` request piped to `just winapp mcp mcp-for-blender` gets a reply
- [ ] Commit `feat(winapp): podman components for mcp-for-blender and kicad-cli`

### Task 3: doctor
**Files:** Create `b00t-cli/src/winapp/doctor.rs`, `winapps/probes/blender_addons.py`; modify `winapp/{mod,spec}.rs`, `commands/winapp.rs`, `winapps/{blender,kicad}.toml`, `winapps/winapp.just`.

**Interfaces — Consumes:** `ops::locate`, `ops::state`, image name `localhost/b00t/<component>:current`.
**Produces:** `doctor::run(spec, winapps_dir: &Path, host) -> Result<Vec<Check>>`, `Check { name: String, outcome: Outcome }`, `enum Outcome { Pass(String), Fail { why: String, fix: String }, Skip(String) }`; manifest
```toml
[[plugin]]
name = "mcp-for-blender"
component = "mcp-for-blender"
addon_module = "blender_mcp"
port = 9876
enable_hint = "Blender: Edit > Preferences > Add-ons > enable \"MCP for Blender\""
```
`#[serde(default)] plugins: Vec<Plugin>` (renamed `plugin`). Recipe `just winapp doctor <app>`.

Checks, in order: app version; per plugin: `image` (`podman image exists`), `add-on` (probe: `blender --background --python <probe>`, no `--factory-startup`, reads the line starting `B00T-PROBE ` holding `{"addons":[{"module":…,"enabled":…,"version":…}]}`; missing -> fix `just winapp addon-install <component>`; disabled -> `enable_hint`), `port` (Windows `netstat.exe -ano -p TCP`: not listening -> SKIP "start the server in Blender"; listening on a non-loopback address -> FAIL). KiCad has no plugin: report installed packages from `%APPDATA%\kicad\<folder>\installed_packages.json` as PASS with the count.

- [ ] Failing tests in `doctor.rs`: all pass; app missing -> later checks SKIP; image absent; addon missing; addon disabled; probe garbage; port on 0.0.0.0; port not listening; podman absent
- [ ] Implement; `doctor` is logged like `health`
- [ ] All winapp tests pass; run `just winapp doctor kicad` and `just winapp doctor blender` live and record the output
- [ ] Commit `feat(winapp): doctor for apps and their plugins`
