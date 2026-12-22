# b00t-a2a — A2A-compliant hive agent

Standard **A2A v1 protocol** (official Rust SDK, `a2aproject/a2a-rs`, Linux
Foundation) as the conversation layer, with b00t's proven coordination value
as **extensions on top of the standard** — never replacements.

```
┌─────────────────────────────────────────────────────────────┐
│ b00t extensions                                              │
│  • gossip membership  — MemberAd carries AgentCard URLs      │
│  • claim/dedup gate   — WorkBoard::claim over task fingerprint│
│  • hive extras        — capabilities.extensions (standard)   │
├─────────────────────────────────────────────────────────────┤
│ standard A2A v1 wire (a2a-lf / a2a-client-lf / a2a-server-lf)│
│  • AgentCard @ /.well-known/agent-card.json                  │
│  • JSON-RPC 2.0 + REST bindings, task lifecycle, SSE         │
└─────────────────────────────────────────────────────────────┘
```

Design + salvage map: [`docs/B00T-A2A-DESIGN.md`](../docs/B00T-A2A-DESIGN.md) ·
Eval gates + results: [`docs/COORDINATION-EVAL-PLAN.md`](../docs/COORDINATION-EVAL-PLAN.md) §8.

## Run it

```sh
# Serve this node as an A2A agent (dedup gate on a SQLite board):
cargo run -p b00t-a2a -- serve \
  --name fung1-node \
  --base-url http://127.0.0.1:7878 \
  --bind 127.0.0.1:7878 \
  --skills "echo:Echo:test|dedup" \
  --board /path/to/dedup.db

# Ask it (standard client path: card resolve → send_message → task):
cargo run -p b00t-a2a -- ask http://127.0.0.1:7878 --message "build the release binary"
```

Without `--board` the executor still serves the full standard lifecycle — the
dedup gate is optional. An identical task presented to a gated node comes back
`TASK_STATE_FAILED` with the reason `dedup: task already held or done
(AlreadyCompleted)` — exactly one execution per fingerprint, zero duplicates.

## Speak the raw wire (no SDK required)

The server speaks the plain standard — verified with hand-rolled requests:

```sh
# Discovery (standard well-known path):
curl -s http://127.0.0.1:7878/.well-known/agent-card.json

# Task round-trip (JSON-RPC 2.0; the A2A-Version header is MANDATORY —
# absent means "0.3" per spec §3.6.2 and is rejected):
curl -s -X POST http://127.0.0.1:7878/jsonrpc \
  -H 'content-type: application/json' \
  -H 'a2a-version: 1.0' \
  -d '{"jsonrpc":"2.0","id":1,"method":"SendMessage","params":{
         "message":{"messageId":"m1","role":"ROLE_USER",
                    "parts":[{"text":"build the release binary"}]}}}'
```

🤓 Wire shapes worth memorising: methods are PascalCase (`SendMessage`,
`GetTask`, `ListTasks`); roles serialise as `ROLE_USER`/`ROLE_AGENT`; parts
are field-presence (`{"text": …}` | `{"raw": b64}` | `{"url": …}` | `{"data": …}`);
task states are `TASK_STATE_*`.

## Eval gates (`cargo test -p b00t-a2a`)

| Gate | What it proves | Result |
|---|---|---|
| G1 | Hive card is a *standard* `AgentCard`: wire round-trip identical, standard interfaces, b00t extras via `capabilities.extensions` | ✅ |
| G2 | Full task lifecycle over real HTTP: card resolve → `send_message` → `Completed` + artifact | ✅ |
| G2b | Dedup claim lifecycle: claim released on completion (observers see `AlreadyCompleted`, never a stale in-flight lease) | ✅ |
| G3 ×4 | Gossip membership (salvaged `GossipTable`): bounded hop budget, stale-ghost exclusion, 3-node view convergence; ads carry `card_url` | ✅ |
| G4 ×2 | Claim/dedup (salvaged `WorkBoard`): identical task ⇒ exactly one winner; fingerprint order-insensitive | ✅ |
| G5 | Real-process leg: server + client OS processes over HTTP; raw card fetch, hand-rolled JSON-RPC round-trip, SDK-client round-trip (86 ms), duplicate-task dedup (90 ms) | ✅ |

## Build notes

- Workspace member wiring: root `Cargo.toml` member-add is **uncommitted**,
  same pattern as `b00t-workboard` (branch carries a large CI WIP; the
  member-add lands when that resolves). Remote-node builds use the
  standalone-workspace mirror (`shinydgx:~/wb-standalone`).
- SDK deps: `a2a-lf` 0.4 · `a2a-client-lf` 0.3 · `a2a-server-lf` 0.6
  (published with `-lf` suffix; lib names `a2a` / `a2a_client` / `a2a_server`).
- Salvage: `GossipTable` ported from `b00t-lib-chat/src/gossip.rs` (no
  `ufo_types` dep); claim semantics from `b00t-workboard` (path-dep).

<!-- b00t:map v1
summary: b00t-a2a crate README — standard A2A v1 wire + b00t extensions, run instructions, raw-wire examples, gate results
tags: a2a, protocol, gossip, dedup, agent-card
tier: frontier
cmds: cargo test -p b00t-a2a
complexity: 4
-->