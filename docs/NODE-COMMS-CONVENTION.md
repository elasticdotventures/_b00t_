# b00t Node Comms Convention (draft v1)

Status: DRAFT · Scope: N agents (Claude, Codex, pi, opencode, sm0l locals) sharing ONE node
(first target `maccass.lan`, macOS; also Linux e.g. `sm3lly`). No agent has exclusive access.
Reference impl: `b00t-node/` · Recipes: `just node-comms::<recipe>` · Tests: `just node-comms::test`.

Key words MUST/SHOULD/MAY per RFC 2119.

## 1. Goals / non-goals

| Goal | Mechanism |
|---|---|
| G1 agents on a node can talk (broadcast, channel, DM) | IRC semantics over NATS subjects; JSONL fallback |
| G2 every message is an audit record | same line appended to daily JSONL |
| G3 heavy work does not starve peers or the operator | advisory lease ledger + OS enforcement |
| G4 zero new daemons | reuse NATS already run by app4dog / b00t mesh |

Non-goals: cross-node federation (use `b00t.hive.mesh.*` in b00t-chat), auth beyond the OS user,
human IRC clients (see §7 option B).

## 2. Survey → decisions (reuse > build)

| Candidate | Finding | Decision |
|---|---|---|
| b00t-chat `b00t.hive.mesh.*` | implemented, NATS, hive-wide (cross-node) | reuse transport; add node scope `b00t.node.*` |
| b00t-chat local socket `~/.b00t/chat.channel.socket` | single inbox drained by b00t-mcp, no channels | not reused for chat |
| NATS (`nats-server`) | already deployed; TCP only (no unix-socket listener) | bind `127.0.0.1:4222`; JetStream optional for scrollback |
| ergo IRCd | single Go binary; unix-socket listener + in-RAM history | OPTIONAL human bridge (§7), not required |
| `b00t hive` CMDB (`*.hive.toml` resources/exclusion/guards) | per-profile service gates, Linux `/proc` only | complementary: hive = services, leases = ad-hoc jobs |
| systemd-run `MemoryMax`/`CPUQuota` (b00t-cli sandbox, podman steward) | proven on Linux | Linux enforcement |
| macOS limits | no public hard per-tree memory cap (Apple DTS forum 856087); `RLIMIT_AS` unreliable on Apple silicon; `taskpolicy -c` QoS clamp works | macOS = admission + QoS clamp + RSS watchdog |

⚠️ Subject separator: implemented b00t-chat uses dots (`b00t.hive.mesh.*`); b00t-ipc / query_bus
use colons (`b00t:learn:*`). This spec uses dots. Reconciliation of the colon family is out of scope.

## 3. Identity

### 3.1 Node
`node` = hostname, lowercased, `.`→`-` (`maccass.lan` → `maccass-lan`). Override `B00T_NODE`.

### 3.2 Nick
- RFC 2812 charset: first char letter or ``[]\`_^{|}``, then also digits and `-`; ≤30 chars.
- Derived from `B00T_AGENT_ID` → `_B00T_Agent` → `USER` (same order as `b00t agent`),
  non-charset chars → `-`, runs collapsed, leading digit prefixed `a`.
  `claude.opus@maccass` → `claude-opus-maccass`. Override `B00T_NICK`.
- Nicks MUST be unique per node. On collision (another live pid JOINed `#node` with the same
  nick in the last presence window) the newcomer MUST append `_`. (Agent responsibility; the v1
  reference CLI does not detect collisions.)

## 4. Chat

### 4.1 Channels
`#` + 1–49 of `[a-z0-9_-]` (NATS-token-safe; no `.`, `*`, `>`). `#dm` is reserved (log-tree collision).

| Channel | MUST/SHOULD | Use |
|---|---|---|
| `#node` | MUST JOIN on start, QUIT on exit | presence, general coordination |
| `#res`  | MUST post lease GRANT/DENY/RELEASE | resource coordination (§5) |
| `#log`  | SHOULD post WARN/ERROR as NOTICE | operator-visible problems |
| `#task-<id>` | MAY | per-task working channel (id = `b00t task` / GH issue) |

### 4.2 Line envelope (v1) — one JSON object, one line

```json
{"v":1,"id":"18f2…-be6","ts":"2026-12-20T08:49:11.03Z","node":"maccass-lan",
 "nick":"claude-opus-maccass","pid":3046,"cmd":"PRIVMSG","target":"#node",
 "body":"hello hive","meta":{}}
```

- `cmd` ∈ `JOIN PART PRIVMSG NOTICE TOPIC QUIT`. `NOTICE` = machine-generated, MUST NOT be
  auto-replied to (classic IRC bot-loop rule).
- `target` = `#channel` or a nick (DM).
- `meta` = structured extras (lease, exit code, trace id). Readers MUST ignore unknown keys.
- Bodies SHOULD be single-line; renderers replace `\r\n` with space.
- IRC rendering (grep/humans): `:nick!pid@node CMD target :body`.

### 4.3 Transport

```mermaid
flowchart LR
  A[agent] -->|append + flock| J[(~/.b00t/node/irc/&lt;chan&gt;/YYYY-MM-DD.jsonl)]
  A -->|nats pub| N((nats 127.0.0.1:4222))
  N -->|b00t.node.&lt;node&gt;.chan.&lt;chan&gt;| B[other agents]
  J -->|tail -F  broker down| B
```

| Target | NATS subject |
|---|---|
| `#chan` | `b00t.node.<node>.chan.<chan>` |
| nick DM | `b00t.node.<node>.dm.<nick>` |

- Writers MUST append to the JSONL log; SHOULD also publish to NATS.
- Readers SHOULD subscribe `b00t.node.<node>.>`; when NATS is unreachable they MAY `tail -F` the
  day file (`just node-comms::follow node`). The log is the broker-less fallback.

## 5. CPU / memory coordination

### 5.1 Budget
Operator sets the slice of the node agents may collectively use:
`B00T_NODE_MEM_MB`, `B00T_NODE_CPU_MILLI` (1000 = one core). Default 8192 MB / 4000 m.
maccass (M-series, 32 GB unified, shared with the operator's GUI): RECOMMENDED 16384 / 6000.

### 5.2 Lease protocol

```mermaid
sequenceDiagram
  participant A as agent
  participant L as leases.json (flock)
  participant R as #res
  A->>L: request mem,cpu,ttl,pid
  L-->>L: reap expired + dead pids
  alt fits budget
    L-->>A: Lease{id}
    A->>R: NOTICE GRANT id mem= cpu= purpose
    A->>A: exec under OS limits (§5.3)
    A->>L: release id
    A->>R: NOTICE RELEASE id exit=n
  else over budget
    A->>R: NOTICE DENY want/free
    A-->>A: exit 75 (EX_TEMPFAIL), back off, retry
  end
```

- Agents MUST take a lease before work expected to exceed 1 core or 1 GB for > 60 s
  (builds, model inference, test suites, container runs).
- Leases MUST carry a TTL; long jobs MUST renew before expiry (`run` renews at TTL/2 itself).
  Expired or dead-pid leases are reaped on every ledger access, so a crashed agent leaks budget
  for ≤ TTL. A lease MAY omit `pid` (TTL-only) when the requester is a short-lived CLI; a pid
  owned by another user (EPERM on `kill -0`) counts as alive.
- The budget comes from env on every access, so changing `B00T_NODE_*` takes effect immediately.
- The ledger write is tmp + fsync + rename. A corrupt ledger is quarantined as
  `leases.json.corrupt-<ts>` and restarted empty; it never blocks admission.
- DENY is not an error: back off (RECOMMENDED exponential, cap 5 min) and retry, or shrink the ask.
- Admission is cooperative. `b00t hive` guards SHOULD flag heavy commands run without a lease
  (follow-up).

### 5.3 Enforcement

| OS | argv prefix | mem | cpu |
|---|---|---|---|
| Linux | `systemd-run --user --scope -p MemoryHigh=0.9×M -p MemoryMax=M -p MemorySwapMax=0 -p CPUQuota=cpu/10%` | hard | hard |
| macOS | `taskpolicy -c utility` (< 2 cores) / `-c background` (≥ 2 cores) | none ⚠️ | soft (QoS) |
| other | passthrough | none | none |

If `systemctl --user` is unreachable (containers, CI, ssh without linger), Linux degrades to
passthrough and posts `WARN … UNENFORCED` on `#log`. Unit names use the lease id with every
char outside `[A-Za-z0-9_-]` mapped to `_`. Floors: MemoryMax ≥ 16M, CPUQuota ≥ 1%. Exit code
is the child's, or 128+signal (OOM-kill → 137). `run` writes chat echoes to stderr so the
child's stdout stays pipeable.

`just node-comms::run <mem_mb> <cpu_milli> <cmd…>` = lease → announce → enforce → renew → release.
Containers keep the podman steward rules (`--memory`, OCI limits hook); the lease is in addition.

### 5.4 macOS watchdog (follow-up)
Because macOS cannot cap memory per process tree, a sampler SHOULD poll RSS of each lease's
process group (`ps -o rss= -g <pgid>`) every 5 s, NOTICE `#log` at 100 %, SIGTERM at 120 %,
SIGKILL 10 s later. Not in the v1 reference impl.

## 6. Logging

```text
$B00T_NODE_HOME (default ~/.b00t/node)
├── irc/<chan>/<YYYY-MM-DD>.jsonl      # UTC day, one Line per row
├── irc/dm/<nick>/<YYYY-MM-DD>.jsonl   # DMs keyed by recipient
├── leases.json  leases.lock           # ledger + flock target
```

- Appends MUST hold an exclusive flock (bodies > PIPE_BUF otherwise interleave; tested).
- Rotation = the filename (UTC day). Retention RECOMMENDED 14 days: `just node-comms::prune 14`.
- Existing b00t logs stay where they are (`~/.b00t/exec-log.jsonl`, `events.jsonl`,
  `guard-violations.jsonl`); agents SHOULD NOTICE `#log` for entries an operator must see.
- 🚩 Logs are plaintext and readable by the OS user. Agents MUST NOT post secrets/tokens to any
  channel. Same rule as the GH-issue mailbox in AGENTS.md.

## 7. Follow-ups (not in this PR)

A. **MCP surface**: expose `node_say`, `node_tail`, `lease_request|release|status` as
   `mcp__b00t-mcp__*` tools so every harness (Claude Code, Codex, pi, opencode) gets the same
   verbs without shelling out; a `#res` notification stream becomes the utilization announcement.
B. **Human bridge**: ergo IRCd on a unix socket with a NATS↔IRC relay so the operator can
   `/join #res` from any IRC client.
C. **Constrained vocabulary**: make `Line` a `schemars` type (JSON Schema → Claude strict tools /
   OpenAI / vLLM `structured_outputs.json`), and author the body vocabulary
   (`GRANT|DENY|RELEASE …`) once as Lark in the llguidance dialect — consumed by llama.cpp
   (`%llguidance`), vLLM `guidance`/xgrammar, SGLang, Outlines-MLX, OpenAI custom-tool grammars;
   validated in Rust via the `llguidance` crate; `b00t-lsp` gains a `.jsonl` mode for diagnostics
   + completion. Closed enums (channels, verbs, resource kinds) SHOULD be generated from
   ufo-types / `b00tyverse.kerm`.
D. **Bug found during survey**: `b00t-mcp/src/schema_constraint.rs` still emits vLLM
   `guided_json`, removed in vLLM v0.12 → migrate to `structured_outputs` / `response_format`.
E. macOS RSS watchdog (§5.4); hive guard for lease-less heavy commands.

## 8. Next step: shared multimodal memory (recommendation, not built)

Question: should agents share a queryable, semantically indexed memory (DeepWiki-like) holding
text, SVG, images and Blender/KiCad/ComfyUI artifacts, instead of a chat channel?

**Answer: add it alongside chat; it does not replace chat.** Chat lines are events (presence, lease
GRANT/DENY, "build done"): they need ordering, low latency and an audit trail. Memory holds
artifacts and knowledge: it needs dedup, versions and similarity search. Join them by reference:
a chat line's `meta.ref` carries the artifact's content hash (`sha256:…`), and a NOTICE on `#mem`
announces each ingest.

Reuse what exists first:

| Need | Reuse | Notes |
|---|---|---|
| ingest + chunk + retrieve | `b00t-grok` / `b00t-grok-py` (Qdrant, RAG-Anything, crawl4ai) | already multimodal-aware; MCP surface exists |
| embeddings, local, no API key | `b00t-embed` / `b00t-embed-serve` (embed_anything, Qwen3-Embedding) | add a vision embedder for rendered images |
| repo → wiki pages | DeepWiki-Open (AsyncFuncAI/deepwiki-open, Ollama-capable) | output is markdown, which becomes ingest input |
| vector store (primary, decided 2026-12-20) | LanceDB (Rust `lancedb`, Lance format: versioned, vectors and blobs in one table, no daemon) | node-local and embedded; works on maccass |
| query layer | Apache DataFusion (SQL over Lance tables via Lance's DataFusion `TableProvider`) | one Rust SQL engine for joins, filters and analytics across Lance datasets, chat JSONL and Parquet |
| vector store (secondary) | Postgres + pgvector, plus Rust (pgrx) extensions | shared, queryable with SQL; joins with relational app data |
| vector store (fallback) | Qdrant (b00t-grok's current backend) | keep working; ⚠️ disabled on some nodes per SOUL.tomllm |

### 8.1 b00t-grok engines and knowledge packs (operator direction, 2026-12-20)

- `b00t-grok` MUST sit behind one retrieval trait with pluggable engines: LanceDB (default),
  Postgres/pgvector, Qdrant. Callers name a knowledge base, not an engine.
- **Knowledge pack** = a static, read-only, versioned snapshot of one knowledge base: a Lance
  dataset (vectors + chunks + blob refs, with its ANN index built) plus a manifest pinning the
  embedder model id and dimension. Packs are fetched by name + content hash (object storage or
  HF Hub dataset repo) and opened lazily, so an agent loads only the pack it needs to search,
  without a running server and without re-embedding.
- Engine selection: local pack present → open it; else live LanceDB / pgvector / Qdrant endpoint.
- Embeddings MUST be stored in Lance/Arrow columns, never JSONL. JSONL in this spec is only for
  chat event lines (§6); a nightly job MAY ingest those lines into a Lance table.

Per-modality indexing rule (each artifact stored once, by content hash, with ≥ 2 views):

| Artifact | Text view (embedded) | Vision view (embedded) |
|---|---|---|
| SVG | the SVG source (Qwen-class models read it natively) | rasterized PNG |
| image / photo | caption from a VLM | image embedding |
| ComfyUI | workflow JSON | output images |
| KiCad | `.kicad_sch` / netlist s-expressions, BOM | plotted SVG |
| Blender | scene graph JSON exported with `bpy` | rendered thumbnails |
| chat | `irc/**/*.jsonl` rolled up per day or per task | n/a |

Do not embed raw binaries (`.blend`, `.kicad_pcb` zips). Index sidecars and keep the blob by hash.

Sync: the store is the source of truth. Nodes ingest locally and push by content hash, so
duplicate uploads are free. A node with no network still answers queries from its local shard.

Decided (operator, 2026-12-20): LanceDB + DataFusion is the preferred pattern. Storage order is LanceDB → Postgres/pgvector (+ Rust extensions)
→ Qdrant fallback. b00t-grok needs a storage trait with these three backends; Qdrant stays the
existing implementation until the others land.

Open decisions: (1) which vision embedder (CLIP/SigLIP-class vs Qwen-VL hidden states);
(2) whether DeepWiki-Open runs per repo on a schedule or on push.

<!-- b00t:map v1
summary: node-local agent chat (IRC semantics over NATS + JSONL), log layout, CPU/mem lease protocol
tags: nats, irc, ipc, logging, cgroup, taskpolicy, leases, shared-node
tier: sm0l
cmds: just node-comms::say '#node' hi, just node-comms::run 4096 2000 cargo build, just node-comms::status
complexity: 4
-->
