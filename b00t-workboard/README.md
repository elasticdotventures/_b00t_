# b00t-workboard

**Eval-gated seed for multi-agent coordination** — the "simple working system" that
`docs/COORDINATION-EVAL-PLAN.md` evolves from. Implements the four transport-agnostic
primitives on a **single-writer SQLite** board, so dedup is *correct by construction*
(a `PRIMARY KEY` on the task fingerprint serialises claims — no consensus, no gossip).

> Status: **Rungs 0-2 built & passing** (16 unit + 6 integration eval, `cargo test -p
> b00t-workboard`). Rung 3 (cross-machine / real concurrency), the Rung 4 transport
> bake-off, and Rung 5 (org structure) are deliberately *not* built yet — each must be
> earned by an eval before it ships.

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
# prove Rungs 0-2 (22 tests, hermetic + deterministic)
cargo test -p b00t-workboard

# run the ladder and print the metrics table + held-out (OOD) gate
cargo run -p b00t-workboard -- bench --ood

# machine-readable artifact
cargo run -p b00t-workboard -- bench --json
```

## What the eval proves

| Rung | Config | Result (seed 1337) |
|---|---|---|
| **0** | no coordination | 80 dups (dup_rate 0.667), 60 misroutes — *the problem is real* |
| **1** | + claim/lease | **0 dups** (≥90% cut), no false contention |
| **2** | + capability routing | **0 misroutes**, every distinct task executed once |
| **OOD** | held-out workload | gain holds (generalisation gap 0.0000) — **not memorisation** |

## Anti-mud (the cost-weighted gate)

A coordination op (SQLite claim) is ~1000× cheaper than a task execution (LLM call),
modelled by `metrics::COORD_COST_PER_OP`. The gate reports the **break-even** at which
coordination stops paying for itself; at the documented cost the margin is ~600×. If a
future change pushes coordination cost above break-even, the gate **fails** and the
change is killed.

## Honesty notes

- The simulation is **sequential & deterministic** (no threads/sleeps) — a hermetic
  *logic* proof of Rungs 0-2. True concurrent/race correctness is proved separately by
  `board::tests::concurrent_claim_yields_exactly_one_winner` (32 processes, one file,
  exactly one winner). Real cross-machine concurrency is **Rung 3**, not yet built.
- Every spike (NATS, litellm, mistralrs, HarnessRouter, agentgateway, OpenHarness) is a
  **candidate, not gospel**. This crate distils the *concepts*; Rung 4 decides the
  *transport* by measurement.