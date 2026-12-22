# b00t-workboard

**Eval-gated seed for multi-agent coordination** — the "simple working system" that
`docs/COORDINATION-EVAL-PLAN.md` evolves from. Implements the four transport-agnostic
primitives on a **single-writer SQLite** board, so dedup is *correct by construction*
(a `PRIMARY KEY` on the task fingerprint serialises claims — no consensus, no gossip).

> Status: **Rungs 0-4 built & passing.** Rungs 0-2 hermetic eval (22 tests); Rung 3 proved
> real concurrency + cross-machine dedup on the hive's real nodes; Rung 4 ran the full
> 3-way transport bake-off (SQLite broker vs Redis vs NATS JetStream KV) and the baseline
> **won on measured latency at equal correctness** — per §4 of the eval plan, *we ship the
> single-writer SQLite broker and stop*. Rung 5 (org structure) remains deliberately
> unbuilt — it must be earned by an eval before it ships.

## The two requirements (the only things that must work)

1. **Avoid duplicated work** — `claim(fingerprint)` is atomic: exactly one agent wins.
2. **Coordinate across specialised hardware** — `advertise` + `match` route work to
   capable nodes (sm3lly=GGUF/sm0l, shinyDGX=ch0nky/GPU, fung1=services).

## The four primitives (`src/board.rs`)

| primitive | serves |
|---|---|
| `advertise(node, caps)` | register what a node can do |
| `claim(fingerprint, ttl)` → `Winner` \| `AlreadyClaimed` \| `AlreadyCompleted` | **dedup** |
| `heartbeat` / `release` | liveness — dead nodes' work is reclaimed |
| `match(caps)` → capable nodes | route work to the right hardware |

## Run the eval

```bash
# prove Rungs 0-2 (hermetic + deterministic)
cargo test -p b00t-workboard

# run the ladder and print the metrics table + held-out (OOD) gate
cargo run -p b00t-workboard -- bench --ood

# machine-readable artifact
cargo run -p b00t-workboard -- bench --json

# Rung 3: host the central board, then race agents at it (same or cross-machine)
cargo run -p b00t-workboard -- serve --bind 0.0.0.0:7878
cargo run -p b00t-workboard -- race --server <addr> --agents 8

# Rung 4: 3-way transport bake-off (Redis + NATS containers expected on loopback)
cargo run -p b00t-workboard -- bakeoff --redis 127.0.0.1:16379 --nats 127.0.0.1:14222
```

## What the eval proves

| Rung | Config | Result (seed 1337) |
|---|---|---|
| **0** | no coordination | 80 dups (dup_rate 0.667), 60 misroutes — *the problem is real* |
| **1** | + claim/lease | **0 dups** (≥90% cut), no false contention |
| **2** | + capability routing | **0 misroutes**, every distinct task executed once |
| **OOD** | held-out workload | gain holds (generalisation gap 0.0000) — **not memorisation** |

## Rung 3 — real concurrency, cross-machine (proved 2026-12-22)

The sim above is a hermetic *logic* proof. Rung 3 adds real threads racing over TCP to a
central single-writer board (`src/server.rs` + `src/race.rs`):

- **Local loopback e2e** (real binary, 8 agents / 90 submissions / 30 distinct):
  `wins=30, duplicates=0 — DEDUP GATE PASS` (p50 0.68 ms).
- **Cross-machine e2e**: release binary scp'd fung1→sm3lly; 6 agents on sm3lly raced a
  board on fung1 over the tailnet (100.65.187.40:7878):
  `wins=20=distinct, duplicates=0 — DEDUP GATE PASS` (p50 ≈1 ms).
- **Three-node validation** (2026-12-22): fung1 board + **sm3lly (x86_64)** + **shinydgx
  (aarch64/GB10, native build)**, 12 agents total, barrier-synchronised starts **7 ms
  apart**, 2400 submissions / 600 distinct per fleet:
  `wins 166+434 = 600 = distinct, duplicates 0+0, misroutes 0 — DEDUP GATE PASS` on both
  machines. Cross-machine dedup holds across two CPU architectures over the tailnet.
- **32-process race** (`board::tests::concurrent_claim_yields_exactly_one_winner`) proves
  claim atomicity at the storage layer independent of transport.

🤓 Operational finding (three-node run): with first-come-first-served claims, ~90 ms of
clock skew can hand one fleet a decisive head start — a 100-fingerprint race was swept
100-0 by an 88 ms head start (6 agents burn the whole fingerprint list in <90 ms). Size
the workload relative to expected skew (here: 600 distinct → both fleets won 166/434),
or barrier-synchronise the starts.

## Rung 4 — transport bake-off (decided 2026-12-22)

Same race driver, same workload, three `WorkBoard` backends behind the trait (NRtW):
the SQLite broker (TCP, in-process spawn), **Redis** (atomic `SET key val NX EX ttl`),
and **NATS JetStream KV** (atomic `create_with_ttl` = put-if-absent). Substrate: podman
containers on fung1 (`redis:7-alpine`, `nats:2.10-alpine -js`), all loopback for fairness.

Correctness gate per backend: `duplicates == 0 && misroutes == 0 && wins == distinct`.

| backend | wins/dups/skipped (8×120) | p50 (ms) | p99 (ms) | 16-agent stress p50 (ms) | gate |
|---|---|---|---|---|---|
| **sqlite-broker** | 40 / **0** / 920 | **0.18** | **0.47** | **0.39** | PASS |
| redis | 40 / **0** / 920 | 0.27 | 0.51 | 0.44 | PASS |
| nats-kv | 40 / **0** / 920 | 0.57 | 1.53 | 1.02 | PASS |

**Winner: sqlite-broker** — lowest p50 at every contention level, equal correctness, and
the only backend with zero external services (rusqlite `bundled`, one process). Per §4 of
the eval plan — *"If single-writer SQLite passes Rung 3, we ship that and stop"* — the
bake-off **confirmed the baseline by measurement rather than replacing it**. The Redis and
NATS backends stay in-crate as measured candidates, not shipped infrastructure.

Ops notes from the bake-off (the non-latency criteria):

- **Redis**: no broker process, native TTL *refresh* (`EXPIRE`); losing claims cost 2 RTTs
  (`SET NX` → `GET`); needs its own HA story.
- **NATS KV**: agents talk straight to the server (no SPOF broker), but JetStream's
  write path is the slowest here, and — a genuine finding — KV has **no TTL refresh**
  (`update` is revision-CAS with no TTL parameter), so a live holder cannot extend its
  lease; long work must finish within the TTL or re-claim.

## Anti-mud (the cost-weighted gate)

A coordination op (SQLite claim) is ~1000× cheaper than a task execution (LLM call),
modelled by `metrics::COORD_COST_PER_OP`. The gate reports the **break-even** at which
coordination stops paying for itself; at the documented cost the margin is ~600×. If a
future change pushes coordination cost above break-even, the gate **fails** and the
change is killed.

## Honesty notes

- The Rungs 0-2 simulation is **sequential & deterministic** (no threads/sleeps) — a
  hermetic *logic* proof. Concurrent claim atomicity is proved separately by
  `board::tests::concurrent_claim_yields_exactly_one_winner` (32 processes, one file,
  exactly one winner); Rung 3 (above) adds real concurrency + real transport.
- The bake-off ran **loopback-only** (mechanism comparison, fair by construction).
  Cross-machine transport was proved separately for the winning broker in Rung 3
  (tailnet, p50 ≈1 ms). Redis/NATS ran under podman/pasta, so their numbers include
  container networking overhead.
- Every spike (NATS, litellm, mistralrs, HarnessRouter, agentgateway, OpenHarness) is a
  **candidate, not gospel**. Rung 4 decided the *transport* by measurement: the baseline
  won, so nothing was promoted.