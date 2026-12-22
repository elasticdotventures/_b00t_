# Minimal Multi-Agent Coordination — Eval-Driven Build Plan

> Status: **governing plan**. Supersedes the prior integration docs as *foundations* —
> those (`HARNESSROUTER-INTEGRATION.md`, `HIVE-INSTANTIATION-COORDINATION-QUOTA.md`) are
> retained as **candidate references / spikes**, not baselines to build on.
>
> 🤓 **Principle:** every existing piece (NATS, litellm, mistralrs, vLLM, HarnessRouter,
> agentgateway, OpenHarness, A2A SDK, budget_controller) is a **spike, not gospel** — never
> thoroughly tested, none past the spike stage. We distil **concepts**, then **test
> implementations**. A complex system evolves from a *simple working one*; each addition must
> be **proved** by an eval before it ships. Coordination overhead must always be **less than
> the work it saves** — otherwise it is mud.

---

## §0 The two requirements (the only things that must work)

1. **Avoid duplicated work** — an agent must know "is someone already doing this?" and atomically
   claim it so no two agents redo it.
2. **Coordinate across specialised hardware** — agents on different machines (sm3lly=GGUF/sm0l,
   shinyDGX=ch0nky/GPU, fung1=services) discover each other, know each other's *capability*,
   route work to the right hardware, and track completion + liveness.

Everything else is optional. These two are the acceptance criteria.

---

## §1 Minimal core — four primitives (distilled concepts, transport-agnostic)

| Primitive | Requirement it serves | Definition |
|---|---|---|
| `advertise(node, capabilities[])` | coord. across hardware | register what a node can do (model class, hw type) |
| `claim(task_fingerprint, node, ttl)` | **dedup** | atomically take a task; returns `Winner` or `AlreadyClaimed` |
| `heartbeat(task_id, node)` / `release` | liveness | extend/abandon a lease so dead nodes' work is reclaimed |
| `match(task_spec) -> capable_nodes[]` | coord. across hardware | assignment hint: which nodes can take this task |

**Simplicity first:** run these on a **single-writer work-board** (one process / SQLite / one
Redis). A single writer serialises claims, so **dedup is correct by construction** — no
consensus, no gossip, no locks-to-lock. Only go multi-writer/distributed if an eval (Rung 3/4)
*proves* the single writer is the bottleneck. That is the "simple system that evolves."

---

## §2 The eval ladder — build up, prove each gain, kill what fails

Each rung has a **hypothesis**, a **change**, a **metric**, a **pass threshold**, and a
**kill criterion** (if it doesn't beat the prior rung, it is dropped — this is the anti-mud
gate). Every rung ends in a reproducible `PASS`/`FAIL` eval run (trace-or-filler).

| Rung | Hypothesis | Change | Pass threshold | Kill criterion |
|---|---|---|---|---|
| **0 — Baseline** | the problem is real & measurable | 2+ agents, duplicate-prone + hw-specialised task stream, **no** coordination | reproduces failure: dup>0, misroute>0 | — (establishes the "before" numbers) |
| **1 — Dedup** | atomic claim → dup≈0 | add `claim`/`heartbeat`/`release` | dup ↓≥90% vs R0; false-contention <5%; overhead < work-time budget | coordination overhead ≥ savings, or false-contention high |
| **2 — Capability routing** | registry routes to right hw | add `advertise` + `match`/assign | misroute ↓≥90%; hw saturation improves; no throughput regression | routing latency/overhead ≥ misroute savings |
| **3 — Cross-machine** | primitives hold over the network | run R1–2 on real nodes (sm3lly+shinyDGX+fung1) | dup & misroute stay ≈0; node-death reclaims leases, **0 orphan/dup work** | partitions cause dup work or split-brain claims |
| **4 — Transport bake-off** | one transport wins on *measured* criteria | same primitives over 2–3 transports | pick winner on correctness+latency+ops, **not hype** | any transport that fails to beat the baseline transport |
| **5 — Org structure (late, gated)** | hierarchy/roles beat flat at scale | add roles / sub-boards / delegation | dup/misroute/throughput **beat flat R3/R4** | does not beat flat → it is mud, drop it |

🤓 **Rung 5 tests your org-structure intuition deliberately last.** We try it, measure it
against the flat system, and keep it *only if it wins* — directly addressing "b00t made gains
early but later complexity failed to benefit." Complexity that doesn't beat a simpler rung is
deleted, not maintained.

---

### §2.1 Regularization — the RRSI lesson (why gates + held-out + pruning fix "complexity that didn't pay")

Google's **RRSI** (arXiv 2609.24972, `google-research/rrsi`) names b00t's failure mode exactly:
*unregularized recursive self-improvement **overfits by memorising the training tasks** — large
in-distribution gains that **shrink or vanish out-of-distribution**.* That is precisely "b00t made
gains in early harnesses, but subsequent advancements failed to benefit from its complexity." The
antidote is **regularization**, and our ladder already half-has it — make it explicit:

| RRSI mechanism | Our ladder equivalent | Strengthen |
|---|---|---|
| annealed proposer budget (limit edits bundled) | one primitive per rung | keep: never bundle two changes in one rung |
| critic (screen benchmark-specific proposals) | the workload generator *is* the benchmark | add: reject changes that only help the generated workload |
| pruner (drop too-small / too-costly / no-longer-useful) | kill criteria | formalise: a rung that misses its threshold is **deleted** |
| OOD gains on held-out benchmarks | — (**missing!**) | **add a held-out workload gate** (below) |

🤓 **The one addition RRSI forces on us: a held-out (OOD) gate.** A change validated only on the
workload it was built against may be memorisation, not improvement. So every rung's `PASS` must
**also hold on a held-out workload** (different task mix / duplicate density / hardware split) the
change was *not* tuned on. A rung that improves the tuning workload but regresses or fails OOD is
**killed** — this is the concrete guard against "muddying the waters." RRSI's payoff metric maps to
ours: they report gains *and* a **30% token reduction**; we report dup/misroute gains *and* the
coordination-overhead budget.

> 🚩 Even Google's Harness² README warns its executor runs with the sandbox **disabled** and
> benchmark rubrics may be reachable online — their eval has a contamination footgun. Our
> deterministic, hermetic workload generator is the antidote; keep every eval isolated.

---

## §3 Metrics (what "working" means, measured)

| Metric | Definition | Target |
|---|---|---|
| **Duplication rate** | % tasks executed >1× | → ~0 |
| **Wasted work** | tokens/compute spent on duplicates | ↓ vs baseline |
| **Misroute rate** | % tasks sent to incapable hardware | → ~0 |
| **False-contention rate** | % claims that wrongly block valid work | low |
| **Throughput / latency** | tasks/hr; queue→done | ≥ baseline |
| **Hardware saturation** | per-node: is sm3lly doing sm0l, shinyDGX ch0nky? | specialised |
| **Recovery** | after node death: % leases reclaimed; orphan work | 0 orphan |
| **Coordination overhead** | coord msgs/bytes per unit of work | **< work it saves** (anti-mud) |
| **Generalisation gap** | gain on tuning workload − gain on held-out workload | small (no overfit; RRSI §2.1) |

**Workload generator:** deterministic, seeded task streams — some duplicate-prone (same task
submitted by 2 agents), some hw-specialised, some needing reroute. Reproducible so every rung
is A/B against Rung 0.

---

## §4 Transport bake-off (Rung 4) — "NATS is one suggestion, not a requirement"

Reimplement the **same four primitives** over candidate transports and measure:

| Candidate | Nature | What the eval tests |
|---|---|---|
| single-writer SQLite/file | simplest correct | does it already satisfy R1–R3? (then stop) |
| Redis | shared store, atomic ops | contention latency, ops burden |
| NATS (core/JetStream) | pub/sub + mesh | discovery/latency/partition behaviour |
| tiny central broker (gRPC/WS) | single authority | cross-machine claim latency |

The winner is chosen by **measured correctness + latency + ops**, not by which is trendiest.
If single-writer SQLite passes Rung 3, **we ship that and stop** — simplicity wins.

### §4.1 Result (2026-12-22, fung1) — baseline wins; ship it and stop

Substrate: podman on fung1 (`redis:7-alpine` :16379, `nats:2.10-alpine -js` :14222);
SQLite broker spawned in-process; identical seeded workload (120 submissions / 40 distinct)
raced by 8 (and 16) concurrent agents per backend via `b00t-workboard bakeoff`. Correctness
gate: `duplicates == 0 && misroutes == 0 && wins == distinct`.

| backend | correctness | p50 claim RTT (ms) | p99 (ms) | 16-agent p50 (ms) | verdict |
|---|---|---|---|---|---|
| single-writer SQLite broker (TCP) | PASS (0 dups, 0 misroutes) | **0.18–0.19** | 0.47–0.60 | **0.39** | **WINNER** |
| Redis (`SET NX EX`) | PASS | 0.27–0.28 | 0.47–0.51 | 0.44 | candidate |
| NATS JetStream KV (`create_with_ttl`) | PASS | 0.52–0.57 | 1.27–1.53 | 1.02 | candidate |

Ops findings: Redis needs no broker but costs 2 RTTs on losing claims and needs its own HA;
NATS KV needs no broker but has **no TTL refresh** (a live holder cannot extend its lease —
`update` is revision-CAS without TTL), so long-running work must fit the TTL or re-claim.

**Decision (per §4 rule):** single-writer SQLite passed Rung 3 (cross-machine dedup proved on
real nodes, tailnet p50 ≈1 ms) *and* won the bake-off on measured latency at equal
correctness. **We ship the SQLite broker and stop.** Redis/NATS backends remain in-crate as
measured candidates (`src/redis.rs`, `src/nats.rs`), not shipped infrastructure. Rung 5
(org structure) stays unbuilt until its own eval earns it.

---

## §5 What we deliberately do NOT commit to

NATS · Redis · litellm · mistralrs · vLLM · HarnessRouter · agentgateway · OpenHarness ·
A2A SDK · budget_controller · NATS-mesh-gossip · the datum-cascade model.

These remain **candidate spikes**. The *concepts* we keep (claim/lease dedup, capability
registry, heartbeat/liveness, task assignment) are implementation-agnostic; the *implementations*
are decided by Rung 4's eval. Prior integration docs are reference material, not baselines.

**Update 2026-12-22**: the *A2A SDK* is off this list — adopted as the standard wire layer
for agent-to-agent coordination (see §8). Its b00t-specific value (claim/dedup, capability
routing, gossip membership) was already proven in Rungs 0-4 and now rides on top of the
standard protocol as extensions, not replacements.

---

## §6 First concrete spike — the seed (get a working system first)

A minimal **work-board** to stand up *before* any NATS or multi-machine involvement:

- **`workboard`** (~200 LOC, Rust or Python, SQLite-backed single writer) implementing the four
  primitives: `advertise`, `claim` (atomic, TTL lease), `heartbeat`, `release/complete`, `match`.
- **`workgen`** — deterministic workload generator (duplicate-prone + hw-specialised tasks).
- **`metrics`** — collector emitting the §3 table as JSON per run.
- **Run:** 2 processes on 1 machine → proves Rung 1 (dedup) + Rung 2 (routing) logic in minutes.
  Only then promote to 2 real machines (Rung 3).

This is the "simple working system" the whole plan evolves from. It is testable today, has no
external deps, and every later rung is an A/B against it.

---

## §7 Build order (short)

1. Seed work-board + workgen + metrics (§6) → **Rung 0 baseline** on one machine.
2. Add claim/lease → **Rung 1** (dedup proved).
3. Add advertise/match → **Rung 2** (routing proved).
4. Promote to real nodes → **Rung 3** (cross-machine + recovery proved). ✅ 2026-12-22
   (fung1↔sm3lly tailnet e2e, dedup gate PASS; **three-node validation same day**: fung1
   board + sm3lly x86_64 + shinydgx aarch64, 12 agents, starts 7 ms apart, 600 distinct →
   wins 166+434=600, dups 0, misroutes 0. Also found + fixed: default rusqlite
   `synchronous=FULL` made claims ~150 ms on a loaded disk; WAL+NORMAL cut p50 280× —
   `ea0c9e67`.)
5. Transport bake-off → **Rung 4** (pick transport by evidence). ✅ 2026-12-22
   (§4.1: SQLite broker wins on measured latency at equal correctness — ship it and stop)
6. Only then: org structure → **Rung 5** (kept iff it beats flat).
7. A2A protocol convergence → **§8** (standard wire + salvaged extensions,
   b00t-specific value as extensions on top). ✅ 2026-12-22.

Each step ships only on a `PASS` eval; each kill criterion deletes the addition.

---

## §8 A2A protocol convergence — standard wire + b00t extensions (2026-12-22) ✅

**Decision**: agent-to-agent coordination converges on the **standard A2A v1
protocol** (official Rust SDK: `a2a-lf` 0.4.4 / `a2a-client-lf` 0.3.1 /
`a2a-server-lf` 0.6.1) as the conversation layer. Everything b00t-specific
becomes an **extension on top** — this retires the §5 candidate-spike status
of the "A2A SDK" and supersedes `b00t-c0re-a2a`'s hand-rolled wire (custom
`Task`, `POST /task`, `/.well-known/agent-cards` — not interoperable with
any external A2A agent).

**Salvage map** (proven Rung 0-4 value, re-expressed on the standard):

| Salvaged from | Now | Gate |
|---|---|---|
| `b00t-lib-chat` `GossipTable` | `b00t-a2a/src/gossip.rs` — `MemberAd` carries AgentCard URLs | G3 ×4 ✅ |
| `b00t-workboard` claim/dedup | `b00t-a2a/src/dedup.rs` — executor gate over task fingerprints | G4 ×2 + G2b ✅ |
| `b00t-c0re-a2a` hive concepts | `capabilities.extensions` (standard extension point) | G1 ✅ |

**Evidence** (all 2026-12-22, fung1):

- Hermetic: **9/9 gates green** (`cargo test -p b00t-a2a`) — G1 card
  conformance, G2 lifecycle round-trip (card resolve → `message/send` →
  `Completed` + artifact), G2b claim-release-on-completion, G3 gossip
  convergence (3 nodes, bounded hop budget, ghost exclusion), G4 dedup
  (identical task ⇒ exactly one winner; fingerprint order-insensitive).
- Real-process (G5): server + client **OS processes over HTTP** — raw card
  fetch; hand-rolled JSON-RPC 2.0 round-trip (no SDK, `A2A-Version: 1.0`
  header); SDK-client round-trip **86 ms**; identical task from a second
  process → `dedup: ... (AlreadyCompleted)`, **90 ms**, zero duplicate work.
- Cross-node: **sm3lly → fung1 tailnet** (100.88.206.37 → 100.65.187.40:7879)
  card fetch + raw JSON-RPC `SendMessage` → `TASK_STATE_COMPLETED` +
  artifact. Two real machines, standard wire, no client SDK, no deployment.

**Ghost problem structurally dead**: discovery = fetch the AgentCard from the
gossiped URL; the agent is the source of truth; a failed card fetch is an
observable ghost at discovery time, not a stale registry row. (The 44-agent
TOML-ghost probe of 2026-12-22 cannot recur in this model.)

**Discovery loop addendum (2026-12-22)**: the membership extension now
*runs* end-to-end — `serve --advertise` publishes on a zero-dep gossip ad
board (`AdBoard` trait seam; `FileBoard` v1 — no redis crate exists in the
workspace, verified by grep), `discover` polls + verifies every AgentCard
through the standard resolver (LIVE / GHOST+reason; exit 1 when no live
peers), and `ask` consumes the discovered URL. Real-process transcript:
LIVE disc-a (card-verified, skills echoed) → ask via the discovered URL →
`Completed` + artifact; killed servers flip their ads to GHOST; empty
board exits 1. Gates: **11/11** (G6 ×2: board round-trip/seq-bump/
malformed-ignored; live/ghost/stale classification).

Design + full detail: `docs/B00T-A2A-DESIGN.md` · crate: `b00t-a2a/` ·
run/raw-wire examples: `b00t-a2a/README.md`.