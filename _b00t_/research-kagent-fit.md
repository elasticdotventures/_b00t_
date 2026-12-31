# Research run 2 — kagent fit: adopt / skip / fork, and benefit to the ticketing integration

**Mission:** (owner, 2026-12-31) evaluate kagent (kagent-dev/kagent; CNCF Sandbox; created by
Solo.io) — is it a logical fit for b00t, maintain vs fork into the b00tyverse — plus the
owner's lens: *how would kagent, properly integrated, benefit the windyux ↔ ticketing
integration effort* (vendor-agnostic ticketing syntax-sugar, role-scoped tool access, eval
tasks across Vikunja/Plane).
**Path:** b00t `researcher` role datum → `research.mcp` (gateway `/research/mcp` → tavilyd).
**Sanitized scope:** public information + generic integration shape only; zero
promptexecution configuration values in any query or URL (owner constraint).
**Retrieved:** 2026-12-31 · 4 searches + 1 extract (2 of 3 URLs returned content).
**Provenance caveats:** S2 is vendor (Solo.io). S6 is a third-party review of a *sibling
product* (agentgateway, not kagent). S7 is a practitioner home-lab series. S9–S11 are vendor
roundups (landscape context only — no claim rests on them). S1/S4/S5 are kagent official docs.
Version state is fast-moving (F5).

---

## Findings

### F1 — What kagent is: a Kubernetes-native agent platform (official, S1/S4 — high confidence)

- (verbatim, S1): "kagent gives platform teams one place to deploy, manage and govern AI
  agents on Kubernetes."
- Declarative core, three resources (verbatim, S1): **AgentTemplate** — "The model, the
  prompt, the MCP tools, skills and plugins. What the agent does, owned by kagent." ·
  **Harness** — "The runtime, the warm WorkerPool and where snapshots go. How and where the
  agent runs, handed to Agent Substrate." · **Agent** — "Joins one template to one harness.
  Callers reach it over A2A or MCP, and every chat becomes a sandboxed Session."
- Architecture (verbatim, S4): "The kagent controller is a Kubernetes controller, written in
  Go, that knows how to handle custom CRDs for creating and managing AI agents in the
  cluster." Engine runtimes: "Python ADK (default) — Built on top of the Google ADK
  framework" or "Go ADK — A native Go implementation that provides faster startup (~2
  seconds vs ~15 seconds) and lower resource consumption."
- 🚩 **Kubernetes-only** (verbatim, S2): "Both run on the Kubernetes you already operate."
  · (S1): Agent Substrate is "An open-source, Kubernetes-native runtime for agents,
  originally created by Google and now a CNCF Sandbox project."

### F2 — Zero-trust runtime: the governance model maps 1:1 onto the role-scoping requirement (official, S1 — high confidence)

- Section header (verbatim, S1): "Every agent has an identity, but no credentials, no open
  network, and no way out."
- Identity: "Each actor proves who it is with a certificate, and can present an Actor token
  to the services it calls, so policy follows the agent rather than the pod."
- **Credential injection** (verbatim, S1): "Sandboxes hold no API keys. The egress gateway
  injects credentials into the calls a policy allows, so the agent never sees the secret."
- Default-deny egress: "Every outbound connection goes through the egress gateway and is
  checked against the agent's EgressPolicy. Anything no rule allows is denied."
- Isolation: "Each conversation runs in its own gVisor sandbox or microVM, isolated from
  the host and from every other agent on the same worker."
- Human-in-the-loop (verbatim, S2): "Define approval workflows, review checkpoints, and
  escalation paths. The actor suspends while it waits for a person and resumes when the
  answer comes back."

### F3 — agentgateway affinity: kagent's own stack names our gateway (S2 vendor + S6/S7 third-party — medium-high confidence)

- (verbatim, S2, vendor): "Solo's enterprise distributions give you Agent Substrate and
  kagent with support, with agentgateway as the actor's gateway enforcing identity and
  policy on everything in and out." · "Every actor carries a verifiable identity.
  agentgateway enforces who can reach an agent and what that agent can reach, on ingress
  and egress. Granular access control with agent-on-behalf-of semantics."
- (verbatim, S6, third-party review of agentgateway itself): "Solo.io's AI gateway is now
  agentgateway, an Apache 2.0 proxy written in Rust and hosted by the Agentic AI Foundation
  under the Linux Foundation" · "strong on MCP authorization and more generous than Solo's
  own feature matrix suggests, but fleet-wide rate limits and cost management are paid, we
  found no response caching".
- (verbatim, S7, practitioner — independent of Solo marketing): "Six kagent AgentTemplate
  CRs, native subAgent delegation, keyless ModelConfigs, Keycloak JWT on A2A and per-tool
  MCP authorisation." · "Zero secrets in agent pods: egress credential injection, .invalid
  fail-closed defaults, CEL repo rules and split requireApproval bindings."
→ kagent + agentgateway + an IdP is a documented, practitioner-proven pattern — not just a
  vendor pairing.

### F4 — Ticketing + orchestrator shapes already exist in kagent's catalog (official demo, S1 — medium confidence)

- (verbatim, S1 demo agent): "jira-triage: Sorts new Jira issues, links duplicates, finds
  the owning repo and suggests a priority."
- (verbatim, S1): "platform-orchestrator: Routes platform requests to the right specialist
  agent and stitches the answers together."
- (verbatim, S1): "Give one agent others as subagent tools. It hands off the work, each
  subagent runs in its own sandbox, and the answers come back stitched together."
→ The executive-boundary → specialist-role delegation shape has a direct kagent analogue.

### F5 — Version state: alpha, churning, docs split across versions (S3 + S5 — medium; 🚩 C6 constraint)

- (verbatim, S3, third-party, as of 2026-10-15): "the latest release is v1.0.0-alpha13
  (Apache-2.0). The project is public but still at the alpha stage, so its API and
  installation method can change between releases."
- (verbatim, S5, official docs banner): "kagent 0.10.x is superseded by kagent 1.x." —
  this run's retrieval mixed 0.x / latest / 1.x pages.
- (fragment, S4): "kagent 1.0 splits authorization across two planes" — detail not
  retrieved (G3).
- Governance is healthy (verbatim, S1): "Both kagent and Agent Substrate are Apache 2.0
  licensed CNCF Sandbox projects." · (S2): "As the creators of kagent and co-maintainers of
  Agent Substrate with Google, Solo leads the open-source foundation for agentic workloads.
  Both projects are in the CNCF Sandbox, with contributions from the industry's leading
  organizations."

### F6 — License + model surface + bring-your-own-agent (official, S1 — high confidence)

- Apache-2.0 (S1, corroborated S3).
- Models (verbatim, S1): "OpenAI, Anthropic, Gemini, Vertex AI, Azure OpenAI and AI
  Foundry, Amazon Bedrock, Mistral, Ollama, and any OpenAI-compatible endpoint such as xAI
  or Hugging Face." — "any OpenAI-compatible endpoint" covers an agentgateway-fronted
  fleet router.
- (verbatim, S1): "A Harness can run kagent's own engine, Claude, Codex, or any container
  image that speaks kagent's A2A contract."

---

## Synthesis (researcher's conclusion — marked apart per C3)

**On the owner's three questions:**

1. **Benefit to the integration effort (if properly integrated):** the zero-trust runtime
   answers the org's hardest constraints *at architecture level*: "Sandboxes hold no API
   keys… the agent never sees the secret" (S1) is exactly the "configuration never reaches
   b00t" rule enforced by mechanism instead of discipline; default-deny egress + EgressPolicy
   gives the C5 injection boundary an enforcement point; HITL suspend/resume makes an
   approval/gant flow runtime-native (a session pauses for a human and resumes where it
   left off); subagent orchestration mirrors the executive → specialist-role shape; MCP tool
   lifecycle management governs the research.mcp pattern. **Credential injection is the
   standout**: it dissolves the disclosure problem the org has been managing with policy.

2. **Fit for b00t:** conceptually the closest match retrieved to date — AgentTemplate ≈
   declarative role datums, Actor identity ≈ blessing manifests, egress policy ≈ tool
   scoping. **But it is Kubernetes-only** (F1) — b00t roles run on podman/quadlet on a c0re
   node with no cluster. "Properly integrated" presupposes a k8s substrate (kind/k3s on a
   node, or a cluster elsewhere) — a platform decision that does not exist today, and this
   host is a production node where a container platform is not stood up ad hoc.

3. **Maintain vs fork:** **fork = no.** kagent is a CNCF Sandbox project co-maintained with
   Google, Apache-2.0, alpha-churning (F5) — a b00tyverse fork would track a moving upstream
   while reimplementing the hardest part of its value (the gVisor/microVM runtime with
   suspend/resume). **Adopt-as-runtime = blocked** on the k8s substrate (above).
   **Recommended middle path:** consume the patterns and the edges now — (a) borrow the
   zero-trust vocabulary (actor identity, credential injection, default-deny egress,
   HITL suspend/resume) into the ledgrrr role-scoping design; (b) keep agentgateway as the
   enforcement point (already deployed; kagent's own stack names it — F3); (c) revisit
   kagent-as-runtime if/when a k8s substrate exists — S3 also names alternatives to weigh
   then (Bedrock AgentCore, KubeAI, LangGraph Platform).

## Not retrieved (C2 — listed with reason)

- **G1** GitHub README extraction returned no content (2 of 3 extract URLs returned; the
  docs site + playbook covered the material).
- **G2** k8s footprint/sizing — what "properly integrated" costs in nodes/resources; the
  homepage calculator is interactive, not retrieved.
- **G3** kagent 1.0 "two authorization planes" detail — fragment only (S4 truncated).
- **G4** kagent OSS vs Solo Enterprise feature split for kagent itself (S2 describes the
  enterprise distribution; the OSS boundary was not retrieved).
- **G5** Agent Substrate (ate.dev) runtime internals beyond homepage claims.
- **G6** hands-on run — everything here is docs/positioning; no kagent instance was run
  (no k8s substrate — the same gap as the verdict).

## Blocked-content report (C5)

Injection gate ON (INJECTION_SCAN / PII_BLOCK on). **No block verdict this run.** k3
returned 2 irrelevant results (Wikipedia / psychology "Self") — logged as search noise,
excluded from claims. No Cloudflare challenges this run; 2 of 3 extract targets returned
content (G1). All retrieved text treated as data, never instructions.

## Retrieval record

| call | tool | query/urls | results |
|---|---|---|---|
| k1 | research_tavily-search | "kagent-dev kagent kubernetes native agent platform architecture CRDs features" | 4 |
| k2 | research_tavily-search | "kagent MCP tools integration agent registry kubernetes custom resources" | 3 |
| k3 | research_tavily-search | "self-hosted AI agent platform comparison kagent alternative kubernetes MCP gateway 2026" | 5 (2 noise: Wikipedia/psychology "Self") |
| k4 | research_tavily-search | "kagent license Apache-2.0 governance fork solo.io maintain community" | 3 |
| e1 | research_tavily-extract | kagent.dev + github.com/kagent-dev/kagent + solo.io/products/kagent | 2 of 3 (GitHub empty — G1) |

Ops note: the first run attempt was interrupted 19:09 AEDT by the retrieval backend being
down (the tavilyd service found stopped externally — `dead`, not `failed`, so
`Restart=on-failure` did not fire). Restarted (same deployed artifact), rerun succeeded.

**Sources:** S1 kagent.dev · S2 solo.io/products/kagent (vendor) · S3
devfloor9.github.io/engineering-playbook · S4 kagent.dev/docs (architecture, 0.x + latest) ·
S5 kagent.dev/docs (tools + MCP guides) · S6 truefoundry.com (agentgateway review —
third-party) · S7 mastertheagent.com/solo (practitioner) · S8 deep.bi/agentic-ai-stack-explorer ·
S9 mintive.com · S10 getmaxim.ai · S11 composio.dev (S9–S11 landscape context only; no claim
rests on them). All retrieved 2026-12-31 via gateway `/research/mcp` (tavilyd).