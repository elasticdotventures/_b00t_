# failure ledger — dgx-pers0nal E2E integration (feat/dgx-e2e-integration, PR #1349)

Session: 2026-09-27/28 · lead: dgx · tasks #59–#66, #60, #61, #68

| # | Error | Class | Tribal remediation |
|---|---|---|---|
| 1 | `b00t learn typesafe systemone` → clap single-positional reject | contract (fixed #58/PR#1348) | variadic topic + DWIW waterfall; installed 0.10.5 predates fix — use rebuilt binary until merge+release |
| 2 | `grok assimilate` output failed `datum validate` (no `[b00t]` section) | datum integrity | fixed #59 (`795bac37`); interim: `b00t patch apply` to add section live |
| 3 | `datum validate _b00t_/x.toml` → path double-join ENOENT | path resolution | fixed #63 (`4b9cf277`) — resolve_datum_target cascade |
| 4 | `datum search` TYPE `?` on content-tag datums | display | fixed #64 (`430a6876`) — type_label() |
| 5 | `learn --search` empty lesson bodies | data quality (vector DB blank rows) | fixed #65 (`6b9d04de`) — usable_vector_results() filter + fs fallthrough |
| 6 | concurrent `task add` lost 2/4 tasks | race | fixed #66 (`799fa10d`) — with_locked_store() flock, all mutators; ALWAYS add tasks sequentially until deployed |
| 7 | E0425 compile error after assimilate refactor | build (transient) | stale dangling reference mid-refactor; resolved by completing named-arg format! rewrite |
| 8 | worktree builds fail: `vendor/ledgrrr` missing | worktree discipline | recorded ~/.b00t/learn/worktree.md:43 — symlink `vendor/ledgrrr` + `vendor/b00tyverse/ledgrrr` → main checkout; submodules: only runpod-sdk + embed-anything-b00t |
| 9 | z3_examples 8 test failures (both gates) | environmental (pre-existing) | z3 binary absent on h0me; NOT branch-induced — excluded from gates, documented per-run |
| 10 | `b00t mise --register` → "unexpected argument" on installed 0.10.5 | version skew | mise bridge merged after 0.10.5 release; use rebuilt binary from branch |
| 11 | mise.toml double BLOCK_START header after register | idempotency | fixed #68 (`a4793919`); old unit test enshrined the bug — inverted assertion |
| 12 | `mise daemons` → "experimental, enable mise settings experimental=true" | config gap | dgx node setup must set `mise settings experimental=true` before daemons/pitchfork wiring |
| 13 | rhai gates: "Function not found: command_exists" (5+ datums fail-closed for wrong reason) | engine gap | filed #67 — register command_exists in rhai gate engine |
| 14 | SSH egress blocked → git push fails | network | `gh auth setup-git` + HTTPS push (used for PR #1349) |
| 15 | sm0l (localhost:8001) / HelixDB (localhost:6969) down during assimilate | environmental | assimilate degrades gracefully (documented behavior); bring up via dgx daemons before enhanced assimilation |
| 16 | TYPESAFE_API_BASE/KEY placeholders in jev datum | external dependency | #61 delivered env-gated with degrade proofs; wire reconciliation filed #69 pending real credentials |
| 17 | sudo unavailable → nmap SYN/ARP scans incomplete (ESP32-C3 MAC not located) | permissions | user runs sudo commands on request; scan artifacts stale at /tmp/sunder_*.nmap |
| 18 | lfmf-telemetry.jsonl not appended by 0.10.5 | version skew / display | verify against rebuilt binary post-merge; not observed blocking |

## Post-session open items
- #67 rhai `command_exists` registration (P2, engine)
- #69 system0ne wire reconciliation (blocked: TYPESAFE creds)
- ADR-001 phase 2: usage→datum codegen from FLAT-TOPIC KDL
- merge #1348 (learn variadic) then #1349 (this branch); rebaseline installed b00t-cli after release
- dgx node convergence runbook: mise settings experimental=true → hk install → pitchfork daemons (vllm-sm0l, helixdb, raglight) → `b00t mise --register` → `b00t datum health-report` all-green
