# b00t-a2a — A2A-compliant coordination design

Status: implemented + validated (living doc) · Date: 2026-12-22 · Branch: `task/workboard-rungs-0-2`

## Decision

Converge the b00t agent-to-agent stack on the **standard A2A v1 protocol**
(`a2aproject/a2a-rs`, Linux Foundation) for the wire and conversation layer.
Everything b00t adds — epidemic membership, claim/dedup routing, hive
specialisation — becomes an **extension on top of the standard**, never a
replacement of it.

### Why (evidence, not taste)

- Probe 2026-12-22: the existing A2A-ish stack was dead in production —
  44 ghost agents from local TOML scans, zero live daemons, fire-and-forget
  messages ("✅ sent" with no listener), NATS transport auth-broken.
- `b00t-c0re-a2a` (2694 LOC, committed `a549e54c`) is a *hand-rolled
  interpretation*: custom `Task` shape, `POST /task` route,
  `/.well-known/agent-cards` (non-standard path). Not wire-compatible with
  any external A2A agent — the exact failure mode the A2A authors warn about.
- The official Rust SDK exists and is maintained (`a2a-lf` 0.4.4,
  `a2a-client-lf` 0.3.1, `a2a-server-lf` 0.6.1): JSON-RPC 2.0 + REST +
  gRPC bindings, `/.well-known/agent-card.json`, full task lifecycle,
  streaming. Reimplementing it is a DRY+NRtW violation; adopting it and
  extending is the hive law.

## Architecture

```
┌─────────────────────────────────────────────────────────────┐
│ b00t extensions (this crate)                                 │
│  • gossip membership  — MemberAd carries AgentCard URLs      │
│  • claim/dedup gate   — WorkBoard::claim over task fingerprint│
│  • hive extras        — reputation/recruitment over the card │
├─────────────────────────────────────────────────────────────┤
│ standard A2A v1 wire (a2a-lf ecosystem, official SDK)        │
│  • AgentCard @ /.well-known/agent-card.json                  │
│  • JSON-RPC / REST bindings, task lifecycle, SSE streaming   │
│  • AgentCardResolver + A2AClientFactory                      │
└─────────────────────────────────────────────────────────────┘
```

### Extension 1 — gossip membership (salvaged)

`GossipTable` (ported from `b00t-lib-chat/src/gossip.rs`, ~140 LOC,
`ufo_types::Stereotyped` dependency dropped) becomes transport-agnostic
epidemic membership whose advertisement (`MemberAd`) carries the agent's
**AgentCard base URL**. Discovery model:

- Nodes advertise by gossip (bounded hop budget — no heartbeat storms).
- Consumers fetch the card from the URL: **the agent is the source of
  truth**; the old valkey registry hash is demoted to an optional cache.
- This kills the ghost problem structurally: a ghost is an ad whose card
  fetch fails, and card fetch failure is observable at discovery time.

**Completion (2026-12-22)**: the loop now *runs*. `src/discover.rs` adds
the transport seam — `AdBoard` (publish/poll) is the only code touching a
wire; v1 is `FileBoard` (one `<agent_id>.json` per agent, atomic
write-then-rename, zero deps — no redis/valkey client crate exists in this
workspace, verified by grep). `serve --advertise <dir>` publishes on start
and refreshes at ttl/3 (seq bump keeps consumers' dedup meaningful);
`discover --board <dir>` polls → folds through `GossipTable` → fetches
every card through the STANDARD resolver → reports LIVE / GHOST (with
reason), exit 1 when no live peers. valkey (`HSET`/`HGETALL` on one hash)
and NATS are drop-in replacements at the trait seam; no consumer changes.

### Extension 2 — claim/dedup gate (salvaged)

`b00t-workboard`'s `WorkBoard` trait (SQLite, PK-atomic claims, WAL +
`synchronous=NORMAL`) gates task execution: the executor fingerprints the
incoming task (skill id + message parts, sha2) and atomically claims it
before running. Two agents presented with the identical task → exactly one
winner. The A2A-standard response path carries the outcome (task status /
message); no custom frames.

### Extension 3 — hive extras

Reputation, recruitment scoring (`b00t-c0re-a2a::recruitment`) and skill
specialisation ride on the standard `AgentCard`. Resolved 2026-12-22 against
`a2a-rs` source (`a2a/src/agent_card.rs`): the card has **no top-level
`metadata` field**, but `capabilities.extensions: Option<Vec<AgentExtension>>`
is the standard extension point — `AgentExtension { uri, description,
required, params: HashMap<String, Value> }`. Hive extras go there under a
b00t extension URI. The card also carries `signatures: Option<Vec<
AgentCardSignature>>` (JWS) — the standard's answer to self-asserted
capability claims; hive nodes may sign cards once an identity story exists.

## Crate layout

```
b00t-a2a/
  src/lib.rs        module map + standard-type re-exports
  src/gossip.rs     MemberAd + GossipTable (salvaged port) + AdFrame
  src/discover.rs    AdBoard seam + FileBoard + discovery loop (G6)
  src/dedup.rs      task fingerprint + ClaimGate over WorkBoard
  src/card.rs       hive AgentCard builder (name/skills/base_url → card)
  src/executor.rs   HiveExecutor: skill dispatch + dedup gate + lifecycle
  src/server.rs     serve: DefaultRequestHandler + routers (axum)
  src/main.rs       binary: `serve` + `discover` + `ask` subcommands
  tests/eval.rs     hermetic gates G1–G6 (G5 = real-process leg)
```

Workspace wiring: member of the dotfiles workspace (same uncommitted
member-add pattern as `b00t-workboard`); remote-node builds use the
standalone-workspace mirror pattern (see `shinydgx:~/wb-standalone`).

## Salvage map

| From | To | Change |
|---|---|---|
| `b00t-lib-chat/src/gossip.rs` `GossipTable` | `b00t-a2a/src/gossip.rs` | port; `AgentPresence` → `MemberAd` (carries `card_url`); drop `ufo_types` |
| `b00t-workboard` `WorkBoard` trait | `b00t-a2a/src/dedup.rs` | path-dep, wrapped as executor gate |
| `b00t-c0re-a2a` `SkillRegistry` concept | `b00t-a2a/src/executor.rs` | dispatch on standard skill ids |
| `b00t-c0re-a2a` wire types, `http_transport` | **superseded** | legacy, untouched until consumers migrate |
| `b00t-lib-chat` mesh NATS frames (discovery) | **superseded** | gossip table ported; NATS transport optional later |

## Eval gates (hermetic, `cargo test -p b00t-a2a`)

- **G1 card**: agent serves a valid standard `AgentCard`; client resolver
  fetches + validates it (skills present, interfaces listed).
- **G2 lifecycle**: `message/send` round-trip → `submitted → working →
  completed` with artifact; failure path → `failed`; correlation via
  task/context ids.
- **G3 gossip convergence**: 3 simulated nodes advertise; bounded-fanout
  relay converges all views; stale ads expire; no ghosts (every live
  member's card URL is fetchable in the real-process leg).
- **G4 dedup**: identical task to two claim gates → exactly one winner,
  zero duplicates (workboard semantics preserved on the standard wire).
- **G5 real-process** (node leg): two OS processes, HTTP, card fetch +
  task round-trip transcript; stretch: cross-node over tailnet.
- **G6 discovery**: ad board round-trip (seq bump on re-publish,
  malformed entries skipped); discovery classifies LIVE (card verified via
  the standard resolver) / GHOST (fetch failure + reason) / stale
  (filtered by the salvaged table's TTL).

## Open questions — resolved at compile/run time (2026-12-22)

1. **AgentCard extension field**: resolved against `a2a-rs` 0.4.4 source —
   no top-level `metadata`; `capabilities.extensions: Vec<AgentExtension>`
   is the standard extension point (hive extras ride it; see Extension 3).
2. **Gossip transport v1**: in-process/hermetic (G3 gates); the table is
   transport-agnostic by design. NATS relay stays optional — blocked on
   broker auth (probe 2026-12-22: `Authorization Violation`).
3. **TaskStore persistence**: `InMemoryTaskStore` ships; the dedup ledger
   (the durable part) is SQLite via `b00t-workboard`. File-backed task
   store only if durability is earned by a later eval.

## Results (2026-12-22)

**Hermetic gates: 9/9 green** (`cargo test -p b00t-a2a`, 0.10 s):

- G1 card conformance · G2 lifecycle round-trip over real HTTP ·
  G2b claim released on completion (observer sees `AlreadyCompleted`) ·
  G3 gossip ×4 (hop budget, ghost exclusion, 3-node convergence) ·
  G4 dedup ×2 (exactly-one-winner, order-insensitive fingerprint).

**Real-process leg (G5, fung1)** — server PID 581906 + client processes:

1. Raw `curl` of `/.well-known/agent-card.json` → standard camelCase card,
   `protocolVersion: 1.0`, hive extension URI, JSONRPC + HTTP+JSON interfaces.
2. Hand-rolled JSON-RPC 2.0 `SendMessage` (no SDK; `A2A-Version: 1.0` header
   mandatory per spec §3.6.2) → `TASK_STATE_COMPLETED` + artifact +
   `ROLE_USER` history.
3. SDK-client round-trip: fresh task → `Completed` + artifact, **86 ms**.
4. Identical task from a separate process → `Failed` with
   `dedup: task already held or done (AlreadyCompleted)`, **90 ms**,
   zero duplicate work — the dedup extension on the real wire.

**Cross-node leg (G5e/f)** — sm3lly (100.88.206.37) → fung1 tailnet
(100.65.187.40:7879): card fetch + raw JSON-RPC `SendMessage` over the
tailnet → `TASK_STATE_COMPLETED` + artifact `cross-node a2a probe`. Two
real machines, standard wire, no SDK on the client, no binary deployment.

**Discovery loop (G6 + real processes, 2026-12-22)** — the answer to
"how does an agent discover or use this?":

1. `serve disc-a --advertise <board>` → `advertised: disc-a @
   http://127.0.0.1:7881 (role specialist, ttl 60s)`.
2. `discover --board <board>` (separate process) → `LIVE disc-a` (skills
   echo, build; card verified via the standard resolver) + `GHOST
   ghost-b` (reason: card fetch failure at the dead advertised URL);
   exit 0. `--json` for machine consumers.
3. `ask <the discovered URL>` → `Completed` + artifact + `PASS: task
   round-trip completed` — the discovered URL feeds the standard client
   path with no extra knowledge.
4. Failure modes are observable, never silent: kill both servers → both
   ads flip to GHOST with fetch reasons and `discover` exits 1 (`no live
   peers`); a fresh empty board exits 1. Hermetic suite now **11/11**
   (G6 ×2 added: board round-trip/seq-bump/malformed-ignored;
   live/ghost/stale classification).

**Superseded**: `b00t-c0re-a2a` wire types + `http_transport` remain
untouched (legacy consumers); the new crate is the migration target.

<!-- b00t:map v1
summary: b00t-a2a design — standard A2A v1 wire + b00t extensions (gossip membership, claim/dedup)
tags: a2a, protocol, gossip, dedup, agent-card, interoperability
tier: frontier
cmds: cargo test -p b00t-a2a
complexity: 6
-->