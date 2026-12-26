# Design: shared runner for Windows-native apps on lappyx86

Status: approved.

## Intent
lappyx86 is becoming a test/development node. Upcoming projects need a series of
Windows-native apps (Blender, KiCad, more later) installed reproducibly and driven
by agents working in WSL. Adding an app should mean adding one description file,
not writing new scripts.

"Package" here means install and drive, not building installers (assumption,
confirm at approval).

## Goals
- One description file per app; one runner with `list`, `health`, `install`, `run`.
- Blender and KiCad as the first two apps.
- Command-line/headless use first. GUI only through Windows-MCP, where no CLI exists.
- Every elevated step is visible: UAC prompt plus transcript.
- `just` recipes stay thin; logic lives in the Rust subcommand (repo convention).

## Non-goals
- Building or redistributing installers.
- Model hosting (NOCA, Foundry Local). It gets its own design.
- Native Linux or macOS apps.
- Automatic upgrades or uninstall.

## Anti-goals
- Silently upgrading or replacing an app the owner already installed.
- Per-app shell scripts that drift apart.
- Admin commands with hard-coded targets.

## Current facts (checked 2026-12-23)
- Windows 11 Pro, user is not elevated; sessions run in WSL2 and reach Windows via interop.
- winget 1.30 is present. It offers KiCad.KiCad 10.0.9 and BlenderFoundation.Blender 5.3.1.
- KiCad 9.0.0 is installed (winget knows it) at `C:\Program Files\KiCad\9.0\bin\`, with `kicad-cli.exe`.
- Blender is NOT installed (corrected 2026-12-23): `Blender 4.5` holds only leftover
  folders and no `blender.exe`. Its smoke test has never run.
- `just win-admin logged <cmd> [args...]` already runs one PowerShell command elevated
  with a transcript (`_b00t_/scripts/win-admin.sh`).
- Windows programs started from WSL consume the caller's stdin unless given `</dev/null`,
  and take Windows paths, not WSL paths.

## Approaches
1. **Shared description + runner (chosen by the owner).** More design up front; adding
   an app is one file.
2. **One just module per app.** Quickest for two apps; duplicated logic drifts.
3. **winget configuration (DSC) file.** Good at installing, but has no notion of finding
   executables, headless use or smoke tests.

## Design

### App description (TOML, one per app)
| Field | Meaning |
|---|---|
| `name` | short id, e.g. `kicad` |
| `winget_id` | package id |
| `version` | required major.minor, e.g. `9.0` (the installed KiCad), `4.5` (Blender, not yet installed) |
| `exe` | named executables, each a Windows path template containing `{version}` |
| `version_args` | arguments that print the version headlessly |
| `smoke` | arguments for a headless test that must create a named output file |

### Runner
A Rust subcommand, `b00t-cli winapp`, run from WSL, with `just winapp ...` wrappers.
Rust follows the owner's scripting preference.

- `list`: every description with installed / wrong version / missing.
- `health <app>`: exe exists, reports the required version, smoke test writes its output.
  Read-only apart from a temporary directory on the Windows side. Needs no elevation.
- `install <app>`: does nothing if the required version is present. Otherwise it prints
  the elevated winget command (latest patch of the required major.minor) and stops.
  With `--apply` it runs it through the logged, elevated path, then re-checks the
  version. An agent may use `--apply`; the UAC prompt is the owner's gate. It never
  passes upgrade, force or licence-accepting flags, so licences are answered by the
  owner. Other installed versions are left alone. If winget cannot satisfy the
  version, fail and say so. (Builder-check call.)
- `run <app> [--exe NAME] -- args...`: runs the executable, streams output, returns its
  exit code. Arguments pass through unchanged, except `wsl:<path>`, which is converted
  with `wslpath -w`. Stdin is closed by default.
  Exit codes are limited to 0-255: WSL keeps only the low 8 bits of a Windows exit code.

Presence is decided by the executable and its reported version, not by `winget list`,
so manually installed apps count.

### Invocation record
Each `health`, `install` and `run` appends one JSON line to a local log: time, app,
arguments, exit code, duration, transcript path if any, and `B00T_SESSION` if set.
No session tracker integration in this version; this record is what one would read.
(Builder-check call.)

### Smoke tests
- KiCad: `kicad-cli pcb export gerbers` on a tiny checked-in `.kicad_pcb`.
- Blender: `blender --background --factory-startup --python-expr` that saves a `.blend`.

### GUI work
Out of the runner. Agents use Windows-MCP (strict policy) after `run` or manually.

### Errors
Non-zero exit with one line naming the app, the step and what was expected. No retries.

## Testing
Unit tests for description parsing, version matching and argument conversion, with no
Windows dependency. `health kicad` and `health blender` on lappyx86 are the acceptance
test. `install` is verified by a dry run that prints the elevated command; no test runs a real
elevated install.

## Left to the builder
File location and datum type (must pass `b00t-cli datum validate --graph`), module
layout, output formatting, fixture board content.

## Later
Model endpoint as configuration (one OpenAI-compatible base URL and model name) for
whatever drives the GUI. Open: how `shinydgx` and `sm3lly` are reached (neither name
resolves from WSL). NOCA only controls Ubuntu desktops, so it is a separate Linux lane.
lappyx86 has a GTX 1050 (4 GB), which limits local vision models.
