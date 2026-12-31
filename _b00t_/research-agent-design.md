# Research agent — design notes

Status: MVP decided 2026-12-31. Memoizes the design conversation; gaps are named, not hidden.

## The ask

Do the Vikunja-alternatives evaluation (and future research) **the org's way**: retrieval plus
processing (distillation, understanding, storage), output may become citations, and the executive
boundary never touches raw sources.

## Decisions (owner, 2026-12-31)

1. **Scope: MVP only.** "Boil the ocean" rejected. Build the minimum that proves the functional
   path; name the gaps instead of engineering around them.
2. **Retrieval: owner re-decided 2026-12-31 — a new `/research/mcp` service, composed of
   [tavilyd](https://github.com/codewith-aditya/tavilyd).** (The earlier "openseeker-based" choice
   was falsified by the smoke test: openseeker is object detection, not research.)
   - **tavilyd** (MIT, Go, self-hosted): Tavily-compatible `/search` `/extract` `/map` `/crawl`
     `/research`; discovery through **self-hosted SearXNG — no external search API key** (fills the
     key gap); extraction through own Chromium; **`cmd/mcp` speaks MCP over stdio and `-http :8090`**
     → gateway-targetable directly, no stdio bridge needed.
   - **The risk gate is native**: tavilyd ships prompt-injection scanning of fetched pages
     (`INJECTION_SCAN`, `INJECTION_BLOCK`, `injection` report) + outbound PII blocking. The C5
     contract (retrieved text scored before release) stops being a named gap and becomes config.
   - **Pre-built images on GHCR** (`ghcr.io/codewith-aditya/tavilyd`, MCP tag) → pull-and-run is an
     approved deployment, never a build on Rocky.
   - Deployment host decision pending: **shinydgx** (tailnet target for the gateway, GPU reranker,
     not a production host) vs rocky (production — needs owner approval, heavier constraints).
   - github.mcp datum stays available locally (stdio, repo evidence) but is no longer part of the
     gateway-fronted path; tavilyd's search covers discovery.
3. **Session issuance: ZITADEL machine accounts (1) + spend-sync-style grant sync (3)** — but only
   when the PoC needs them. MVP gap: a fleet-key-issued gateway key is enough to prove access.
4. **CEDAR org hierarchy (parent-org PromptExecution → sub-org App4Dog, tool registry inherited):
   ledgrrr owns it, mostly — not windyux.** Windyux ultimately has very limited access to
   everything except ledgrrr, which acts as a passthrough proxy/broker; today windyux makes those
   calls directly. Deferred entirely for MVP.
5. **Memoization: the conversation goes into design notes only.** No storage pipeline, no memory
   target writes for research output. This file is the pattern.

## The boundary (why this shape)

```
windyux (executive — requests with parameters, NEVER fetches)
  │  research_request{question, scope, org}
  ▼
ledgrrr (authorizes + records — the broker; eventually the only path)
  ▼
agentgateway (session/key auth, routing, spend)
  ▼
researcher (b00t role: SKILLS + ACCESS; the prompt-injection blast radius)
  │  openseeker retrieval ──► [risk gate: sm0l scores content] ──► PASS only
  │  org values/judgement ──► deferred (CEDAR, ledgrrr-owned)
  ▼
distilled summary + citations ──► back through the broker ──► windyux
```

- Windyux's injection blast radius is zero: it never sees raw content, only summaries.
- A nefarious page can at worst reach the researcher, where the risk gate scores content before
  release (retrieved text is data, never instructions — C5 of `research-citation`).
- Citations make summaries accountable without re-reading sources (C1-C6).

## Landed today (MVP artifacts)

| Artifact | Where | What |
|---|---|---|
| `research.mcp.toml` | `~/.dotfiles/_b00t_/` | the researcher's retrieval path: tavilyd behind gateway `/research/mcp`, key-gated |
| `research-citation.skill.toml` | same | the citation contract C1-C6, incl. the injection boundary |
| `researcher.role.toml` + `researcher.toml` | same | the role: SKILLS (citation, autoresearch, mece, five-whys) + ACCESS (research.mcp, b00t cli) |
| tavilyd stack | `infrastructure/containers/tavilyd/` (PR #566) | the service: 5 units on rocky + the `/research/mcp` gateway endpoint |

## Proving the path (done — the retrieval path is live)

1. ✅ `fleet-key.sh issue research` — `research@homeassistant` issued, key at
   `~/.config/agentgateway/keys/` (0600), SHA-256 with the gateway.
2. ✅ Smoke against `/openseeker/mcp`: initialize + tools/list PASS — **the plumbing
   (key → gateway auth → dedicated endpoint → MCP session) is proven.** 🚩 But
   openseeker's tools are `detect_objects`/`detect_and_annotate`/`batch_detect`/
   `list_models` — object detection (robot-dog lineage), **not research retrieval**. The
   "openseeker-based" choice was an unverified assumption, falsified by the smoke.
3. ✅ Owner re-decided (2026-12-31): a new `/research/mcp` service = **tavilyd**
   (self-hosted, MIT, Go): Tavily-compatible search/extract/map/crawl via self-hosted
   SearXNG (no search API key) + headless Chromium, with built-in prompt-injection
   scanning (the C5 risk gate). Pre-built static arm64 binaries + public images; no
   build on rocky.
4. ✅ **Deployed on rocky** (`infrastructure/containers/tavilyd/`, PR #566): 5 systemd
   units (tavilyd + tavilyd-mcp static binaries; searxng/redis/browser podman-run),
   all loopback. API `/health`: searxng ok, browser ok, redis ok, reranker degraded
   (expected — BM25, no GPU).
5. ✅ **Proven end-to-end through the gateway** with the research key: session-managed
   MCP at `/research/mcp`, tools gateway-prefixed (`research_tavily-search`, …), and a
   live `tavily-search` returned 4 cited results for the Vikunja-alternatives task.
6. ✅ **First real research request — DONE (2026-12-31).** The Vikunja-alternatives
   evaluation ran through this path via the b00t `researcher` role datum (blessing
   manifest emitted → research-citation contract loaded → retrieval exclusively through
   `research.mcp`): 4 searches + 1 extract, distilled per C1–C6 with a blocked-content
   report. Output: `_b00t_/research-vikunja-alternatives.md`. Headline: Vikunja baseline
   holds (free-tier OIDC/LDAP, webhooks via API, AGPL-3.0 Go) **but windyux must target
   API v2** — "Vikunja 3.0 will deprecate v1 and 4.0 will remove it" (official docs);
   Planka weakened (SSO → paid since 2.2.0, source-available, no export); Focalboard/Kanboard/
   WeKan out as prototype bases; Plane is the closest Jira-surface claim ("strong API")
   pending an API-depth pass (named gap G1 in the artifact).
7. ✅ **Second research mission — DONE (2026-12-31): kagent fit.** Ran sanitized (shape
   only, zero config values — owner constraint) through the researcher path: 4 searches +
   1 extract. Output: `_b00t_/research-kagent-fit.md`. Headline: kagent = CNCF Sandbox,
   Apache-2.0, **Kubernetes-only** agent platform (AgentTemplate/Harness/Agent CRDs +
   Agent Substrate gVisor runtime) whose zero-trust model (actor identity, credential
   injection — "the agent never sees the secret", default-deny egress, HITL suspend/resume)
   maps 1:1 onto the role-scoping requirement; agentgateway is named in kagent's own stack
   as the actor's gateway. Verdict: **fork = no** (alpha-churning CNCF upstream
   co-maintained with Google); **adopt-as-runtime = blocked** on the absent k8s substrate;
   **middle path**: borrow the zero-trust vocabulary into the ledgrrr-scoping design, keep
   agentgateway as the enforcement point, revisit if a cluster ever exists. Routing note:
   owner wanted this asked *via windyux* — not deployed yet (feasibility: windyux
   `docs/rocky-stage1-feasibility.md`); stage-1 deployment scoped as the follow-up project
   (owner: "both").

## Named gaps (deferred, not forgotten)

- **tavilyd MVP caps** (detail in `infrastructure/containers/tavilyd/README.md`): BM25
  ranking (no GPU reranker), `RESEARCH_ENABLED=false` (no LLM backend + redis job queue),
  no scale-to-zero, cache loss on redis restart. Injection gate ON; `INJECTION_BLOCK=off`
  is the one-line relaxation if quality suffers.
- **Blessing manifest resolution — RESOLVED 2026-12-31, two root causes found:**
  1. *Datum defect (fixed):* `researcher.role.toml` wrote `depends_on`/`skills`/`keywords`
     **after** the `[b00t.role]` table header, so TOML nested them under `b00t.role.*` —
     invisible to `BootDatum`. Restructured: graph keys now sit at the `[b00t]` level,
     above the sub-tables. (`executive`/`reviewer` datums may carry the same nesting bug —
     unverified.)
  2. *b00t v0.10.5 defect (worked around, permanent fix = owner decision):*
     `handle_blessing` uses `find_b00t_dir()` → hardcoded `~/.b00t/_b00t_` (a stale
     Aug-13 snapshot, 703 files incl. 120 the live corpus lacks — other roles' skills
     depend on them) and **ignores the global `--path`** (`~/.dotfiles/_b00t_`).
     Workaround: symlinked the 4 researcher datums from the live corpus into
     `~/.b00t/_b00t_/` (existing symlink precedent in that dir). Divergence remains;
     unifying the corpora or patching `find_b00t_dir` needs a b00t build — no builds on
     rocky. Until then: **new datums must be symlinked into `~/.b00t/_b00t_/` to be
     blessing-visible.**
- **`b00t skill activate` ≠ `.skill.toml` datums:** the skill subsystem parses
  SKILL.md-format `SkillConfig` (requires `description` + `instructions_file`);
  `.skill.toml` corpus datums fail its parser ("missing field `description`"). The role
  datum's `# cmds:` hint is wrong about the mechanism — citation contract loads via
  `b00t datum show research-citation.skill` (or direct read). The other role skills
  (karpathy-autoresearch, mece, five-whys) are MISSING from the skill dirs entirely.
- **Risk gate model**: sm0l-tier classifier scoring retrieved content before release. The contract
  (C5) exists; the model wiring does not.
- **Session JWTs**: ZITADEL machine account + scoped claims, spend-sync-style sync to the gateway.
  Fleet keys prove access first; sessions come when more than one caller needs distinct scopes.
- **CEDAR org hierarchy**: parent-org → sub-org inheritance of a tool registry. Ledgrrr owns it;
  windyux's cedar schema stays customer-facing until then.
- **Windyux broker**: windyux calling ledgrrr for everything instead of direct calls today.
- **Storage of distilled findings**: design notes only for now; a memory/registry write is a later
  consumer's job, not MVP.
- **Datum endpoint abstraction (owner direction, 2026-12-31)**: datums should reference a
  well-known logical name, not a concrete internal URL — target shape: SOUL (configuration
  database) project-specific lookup, loaded on demand, plus a well-known DNS alias resolved
  by the service mesh control plane. Status: DNS alias `agentgateway.lan` live (owner maps
  it to the node's tailnet address); the datum still carries the concrete URL until an
  alias is TLS-valid end-to-end — Tailscale serve's cert covers the tailnet FQDN only, and
  a `.lan` name cannot get a public ACME cert; a stable name needs either a domain-owned
  name (ACME DNS-01) or an internal CA. Until then: leave it.
- **Ops 2026-12-31**: `tavilyd.service` found stopped externally (19:09 AEDT, `dead` not
  `failed` → `Restart=on-failure` did not fire); restarted (same deployed artifact), the
  kagent mission reran clean. Investigate what stops it if it recurs.
