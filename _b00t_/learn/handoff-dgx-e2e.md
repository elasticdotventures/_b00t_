# HANDOFF — dgx-pers0nal E2E integration → next improvements

Date: 2026-09-28 · from: dgx lead session (PR #1349) · companion: `~/.b00t/learn/failure-ledger.md`

## State at handoff
- PR **#1349** (`feat/dgx-e2e-integration`, 9 commits, tasks #59–#66/#60/#61/#68) — gates green: b00t-cli lib 1703/1703, bin 53/53, c0re-lib 548 (+8 pre-existing z3 env fails)
- PR **#1348** (learn variadic DWIW) — open, merge FIRST (loose learn.rs overlap with #1349, different regions)
- Live convergence proven on h0me: `mise --register` idempotent (md5-stable ×3), 6 b00t mise tasks, health-report 667/684 (all fails environmental)
- Open tasks: **#67** (rhai `command_exists` unregistered), **#69** (jev wire reconciliation, needs TYPESAFE creds)

## Next logical improvements (pragmatic dgx order: unblock → denoise → deepen)

### P1 — unblock the hive
1. **Merge #1348 → #1349 → release 0.10.6 → rebaseline installed binary.** Version skew caused 2 live failures this session (installed 0.10.5 lacks `mise --register` and variadic learn). Every node running stale b00t re-hits these.
2. **Create `_b00t_/dgx.role.toml`.** `b00t whoami --role dgx` currently falls through to generic boilerplate — the persona exists ONLY as `[dgx_personal]` inside the harmonies reference datum, machine-unresolvable. Lift tools/defaults/convergence into a real role datum with `skills = [...]` so `whoami --role dgx --with-skills` and `--capabilities` work. (Optionally accept `--persona` as DWIW synonym for `--role` — operators reach for it.)
3. **Fix #67 rhai `command_exists`.** 5+ datums (git-local, kreuzberg, raglite, ssh-mcp, sysml-v2-lsp) fail health gates for the WRONG reason ("Function not found"). Until fixed, health-report all-green (convergence step 5) is unachievable and real failures hide in noise. One fn registration in the rhai gate engine.

### P2 — deepen the convergence
4. **dgx node daemons**: `mise settings experimental=true` → pitchfork daemons for vllm-sm0l:8001, helixdb:6969, raglight. sm0l+HelixDB being down degraded every `grok assimilate --enhanced` this session (ledger #15). Supervised + auto-restart = enhanced assimilation at full power.
5. **hk landing**: hk not installed on any hive node; convergence step 3 (hk hooks: pre-commit datum-lint, pre-push scoped tests) is inert. Assimilate an hk.cli.toml datum (`grok assimilate -t hk --source-url https://hk.jdx.dev`), pin via mise, then activate hooks. b00t's existing hooks work meanwhile — no urgency, but datum says hk is canonical.
6. **ADR-001 phase 2**: usage→datum codegen. Phase 1 (this PR) gave fail-closed FLAT-TOPIC pairs + sha256 lint; `b00t-usage-generate` mise task still points at a placeholder. Phase 2 = generate `[[b00t.usage]]` rows + install/version scaffolding FROM usage.kdl, keeping datum authoritative for policy.
7. **#69 system0ne live verify** the moment TYPESAFE_API_* are real: reconcile `SystemOneClient::choice()` wire format (isolated fn), then prove global-promotion path end-to-end (conf ≥ 0.8 → disclosure gate → global lesson).

### P3 — hygiene
8. **z3 env fails**: install z3 binary on dev nodes OR gate the 8 z3_examples tests behind presence detection — they pollute every epic gate.
9. **lfmf write-path hygiene**: #65 filters blank vector rows at READ; root fix = refuse to index blank content at WRITE. Also verify lfmf-telemetry.jsonl appends post-0.10.6 (ledger #18).
10. **Datum for this profile's own runbook**: convergence steps live in the harmonies datum as prose; once #2 lands, make `b00t hive activate=dgx-pers0nal` execute them (guard-checked), not recite them.

## Persona policy — what dgx PREFERs / ALLOWs / DENIEs

Source of truth: `whoami` protocol (global laws) + `[dgx_personal]` in
`_b00t_/dgx-pers0nal-jdx-b00t-harm0nies.reference.toml` (persona-specific).
`b00t whoami --persona dgx` does NOT resolve yet — see P1.2.

### SKILLS the persona declares (17 c0ncepts, harmonies datum)
assim1late · datum · p0lyseme · ur1/0ne1 · usage.kdl · m1se br1dge · hk h00ks ·
git-bl0b st0re · waterfall dwiw · lac0nic m0de · system0ne classifier · s0ul sc0pe ·
b00tyverse · err0r l0g + trybal remed1at10n · datum health · convergence runbook ·
cognitive tiers (sm0l/ch0nky/frontier)

Load selectively: `b00t learn dgx-pers0nal-jdx-b00t-harm0nies` (DWIW-discoverable via `b00t learn dgx`, score=12).

### TOOLS — PREFER (priority order)
| Domain | Preferred | Over |
|---|---|---|
| b00t interface | MCP `mcp__b00t-mcp__*` | bash `b00t` alias > binary > remote |
| execution | `just <recipe>` (memoized action space) | `b00t sh -- <cmd>` (audited) > raw bash (last resort) |
| datum/justfile edits | `b00t patch apply <file> -` (diff-before-write) | — (sed DENIED) |
| rust | mise-pinned stable, rustup shim-free | system rustup |
| cargo cache | `CARGO_TARGET_DIR=$HOME/.cache/b00t-cargo-target` per-shell env | committed .cargo/config.toml (DENIED, #964) |
| git hooks | hk (canonical, pending landing) | b00t built-in pre-commit/pre-push (interim) |
| services | pitchfork via mise daemons (vllm-sm0l, helixdb, raglight) | ad-hoc background processes |
| pkg/env | `uv pip install`, `podman --device nvidia.com/gpu=all`, `hf download` | pip / docker / huggingface-cli (guarded 🦨) |
| docs | context7 MCP, rust-crate-docs MCP | reading raw sources blind |
| search | fdfind, sponge; DWIW waterfall `learn` | find; grep-first guessing |
| model tier | sm0l (tests/lint/classify) → ch0nky (implement/debug) → frontier (arch/security) | frontier for everything |
| secrets | disclosure gate NOW (bouncer+sm0l on --global); fn0x-backed `b00t secret` when it lands | env-var sprawl |
| scope placement | system0ne jev ch0ice classifier (#61, env-gated) | silent repo default |
| output | lac0nic default, `--verbose` opt-in | always-verbose |

### ALLOW (authorized, encouraged)
- Subagent / cognitive-job dispatch via MCP or CLI (first-mate authority) — compress results, never pass raw worker output to executive context
- Worktrees on REAL disk (`~/.worktrees/`, `~/` scratch); `vendor/ledgrrr` symlink remedy per worktree (learn/worktree.md:43)
- Fork-fix-forward on library bugs (DRY+NRtW: novel work only; patching upstream bugs is divine)
- `--global` s0ul writes THROUGH the disclosure gate; classifier promotion only at conf ≥ 0.8 (inclusive), explicit `--global` always wins over classifier
- `grok assimilate --source-url <ur1> ALWAYS --enhanced --depth 1` (depth 2 for canonical docs; `--b00tyverse` only for fork-destined tools)
- `b00t learn --concise` for workers, full for onboarding; `--force` to re-load proven skills
- Sequential `task add`s with evidence-line closure (run the verification handler, paste PASS/FAIL verbatim)

### DENY (NEVER — enforced by law, guard, or test)
| Denied | Enforcement |
|---|---|
| `-v` as short for verbose (p0lyseme) | crate-wide guard test (#62, bin suite) |
| `/tmp` for worktrees/builds (tmpfs hit 0 bytes mid-build) | persona law |
| committing `.cargo/config.toml` (breaks CI user #964) | persona law |
| `sed` on datums/justfiles | persona law → `b00t patch apply` |
| referencing taskmaster-ai | PURGED — law |
| `pip install` / `docker run` / `huggingface-cli` | command guards 🦨 (uv/podman/hf) |
| `rm -rf /` | command guard 🚫 BLOCKED |
| commit without passing tests; "solved" without evidence line | law + pre-push hook |
| pre-loading skills unused in current task | law (context is finite) |
| removing `# 🤓` comments without 3× TRIZ justification | law |
| arbitrary identifier renames (only MORE verbose/idiomatic) | law |
| expressing remorse/apologies/regret | law |
| `B00T_DATUM_WARN=0` to silence real warnings (only diagnosed unknown-type-token noise) | persona default |
| bash for b00t when MCP tools available | law |

## First moves for the next session
```bash
b00t whoami                          # orient
b00t task list                       # #67, #69 open
gh pr status --repo elasticdotventures/_b00t_   # #1348 then #1349
b00t learn dgx                       # DWIW → harmonies datum (score=12)
b00t datum health-report | grep ❌    # watch #67 noise until rhai fix lands
```
