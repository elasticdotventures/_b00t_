# winapp doctor and containerized components

Status: approved (approach B, "yes to B as design; then move into execution", 2026-12-23).

## Intent
Each app engine needs supporting tools. `winapp` must say whether an app and its
plugins work, and if not, what is wrong and how to fix it. Supporting tools live in
Podman containers that are easy to update and run as commands.

User's words: minimum Blender "5.3.1 stable"; "use lots of podman to compartmentalize
components and make them easy to update/run as commands".

## Approaches
- A. Outside checks only (files, versions, ports). Simple; a copied but disabled add-on looks fine.
- **B (chosen). A plus a small probe run inside the app** to report what is really enabled.
- C. Run each plugin's own installer. Little code; edits MCP client configs, diagnoses little.

## Decisions
- **Minimum version.** Manifests say `min_version` (Blender `5.3.1`, KiCad `9.0.0`) instead of an
  exact `major.minor`. Installed versions are found by listing the version folders; the newest
  one with the executable wins. `install` picks the newest winget release `>= min_version` with the
  same major (a new major is a deliberate manifest edit).
- **Doctor** changes no app or add-on settings; starts Blender in the background with your add-ons.
  That probe has 120 s, then it is ended and reported as a failure. An add-on is found by its module
  name or by the name it gives itself (a hand-installed copy has another module name). The port
  checked is the one in the add-on's preferences (the manifest's otherwise), and allowing remote
  connections on a non-loopback address fails even when nothing is listening. It prints `PASS` / `FAIL` / `SKIP` per check, a `fix:` line under each
  `FAIL`, and exits 1 if anything failed. A check that depends on a failed one is `SKIP`.
- **Containers.** One folder per component, `winapps/containers/<name>/Containerfile`. Adding a
  component is adding a folder. Images are `localhost/b00t/<name>:current`.
  - `mcp-for-blender` (pinned 2.7.0): stdio MCP server, `--network=host` (WSL uses mirrored
    networking, so `127.0.0.1` reaches Blender on Windows). Telemetry and update check off, safe mode on.
  - `kicad-cli`: official KiCad 9.0 image, headless, `--network=none`, caller's directory mounted.
- **Host changes** (installing Blender, copying the add-on) stay dry runs unless `--apply`, which the
  user runs. Enabling the add-on is done in Blender's UI; doctor says how.

## Non-goals
pingap and `podman kube play` (no long-running service yet); GPU in containers; MCP client
registration; enabling add-ons from the command line.

## Known limits
Image dependencies are not locked. Whether the Blender add-on itself sends usage data when the
server's telemetry is off is unverified.
