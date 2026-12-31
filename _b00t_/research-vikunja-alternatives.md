# Research run 1 — Vikunja alternatives (self-hosted, Jira-like tickets)

**Mission:** evaluate self-hosted Vikunja alternatives for the windyux ↔ Vikunja prototype
(Vikunja as Jira-like tickets). Executed via the b00t `researcher` role datum
(`researcher.role.toml`), retrieval exclusively through `research.mcp`
(gateway `/research/mcp` → tavilyd). Contract: research-citation C1–C6.

- **Retrieved:** 2026-12-31 · 4 searches + 1 extract (3 URLs) through the gateway, `research_tavily-search` / `research_tavily-extract`.
- **Provenance caveat:** sources S1/S3 are vendor- or maintainer-biased (disclosures quoted below). S4/S5 are Vikunja official docs.

---

## Owner decisions (2026-12-31, after the run)

- **Planka: NO.** Rejected as a candidate for the prototype.
- **Plane: N+1, complementary — not a replacement.** `github.com/makeplane/plane` joins
  Vikunja in the evaluation: "it is not alternative, it is complementary since we want to
  have eval tasks and see where they perform better." Next pass: Plane API-depth (gap G1)
  + concrete eval tasks comparing Vikunja vs Plane on the ticketing surface.
- **Direction:** windyux presents a **stable, vendor-agnostic syntax-sugar** over the
  generic ticketing system — the *Venn diagram* of ticketing capability: the common core
  both vendors share is what the abstraction may rely on; the vendor-specific arms stay
  extensions. Eval tasks exist to map where each vendor performs better.

---

## Findings

### F1 — Candidate landscape (source claim, S1)

The curated list `awesome-jira-alternatives` splits candidates into *Full Jira
Replacements* and *Kanban-only / Lightweight*:

| tool | list's one-liner (verbatim) | license/lang |
|---|---|---|
| Plane | "Issues, cycles, modules, and roadmaps with a modern interface and a strong API." | AGPL-3.0 / TypeScript |
| OpenProject | "Comprehensive PM with Gantt charts, agile boards, time tracking, BIM, and meeting management." | GPL-3.0 / Ruby |
| Taiga | "Agile PM with Scrum and Kanban boards designed for cross-functional teams." | MPL-2.0 / Python |
| Redmine | "Veteran PM tool with issues, wiki, time tracking, and a deep plugin ecosystem." | GPL-2.0 / Ruby |
| Leantime | "Goals-focused PM with strategy, projects, and explicit support for neurodivergent workflows." | AGPL-3.0 / PHP |
| Tuleap | "End-to-end ALM covering requirements, sprints, code, and releases." | GPL-2.0 / PHP |
| Windshift | "Self-hosted work management with boards, backlogs, sprints, and roadmaps. Single Go binary." | AGPL-3.0 / Go |
| ZenTao | "Scrum-based PM with story, test, build, and release management." | Z-PL / PHP |
| **Vikunja** | "To-do app with lists, Kanban boards, Gantt, and a clean API." | AGPL-3.0 / Go |
| Kanboard | "Minimalist Kanban focused on simplicity and speed." | MIT / PHP |
| Planka | "Trello-like Kanban with real-time collaboration." | fair-code / JavaScript |
| WeKan | "Mature Trello clone built on Meteor." | MIT / JavaScript |
| Focalboard | "Trello-style board, originally MIT, now Mattermost source-available; the standalone build remains usable." | MSAL / TypeScript |
| Tasks.md | "Markdown-file-based Kanban that plays well with file-sync workflows." | MIT / JavaScript |

List inclusion criteria (verbatim): "OSI-approved license or fully self-hostable; active
development within the last 12 months; first public release at least 4 months ago; English
documentation."

**Provenance disclosure (verbatim, S1):** "Maintained by Stefan Ernst, who builds Windshift
(listed below). PRs adding direct competitors to Windshift are welcome." → one-liners are
directional, not neutral. **Confidence: medium** (one source, bias disclosed).

### F2 — Vikunja baseline holds for the prototype (official docs, S4/S5 — high confidence)

- API (verbatim, S4): "This page covers the v1 API. Starting with Vikunja 2.4.0 there is a
  second API version with standard REST verbs and an OpenAPI 3.1 spec — see API v2. v1 stays
  supported, but new endpoints only land on v2; **Vikunja 3.0 will deprecate v1 and 4.0 will
  remove it.**" → 🚩 **version constraint (C6): windyux integration must target API v2**;
  v1 is a dead end after 3.0/4.0.
- Webhooks (verbatim, S5): "You can create and manage webhooks through the API."
- SSO/auth in free tier (verbatim, S2 — vendor source): "OpenID Connect and LDAP are in the
  free version, documented, and have been for years. There is a paid Pro tier, but it ships
  in the same public repository under the same AGPL-3 license, and authentication isn't part
  of it." Corroborated by S3's table ("Vikunja — AGPLv3 — Yes, OIDC"). **Confidence: high**
  (two agreeing sources + official docs for the API facts).

### F3 — Planka: SSO moved to paid, no export (S2 vendor + S3 vendor table — two agreeing sources)

- (verbatim, S2): "In August 2026 the project moved OIDC/SSO out of the Community edition and
  into the paid Pro edition. Version 2.2.0 shipped without it, and users who only ever logged
  in via SSO were deactivated on upgrade." · Planka FAQ: "The Community edition has no SSO."
- (verbatim, S3 table): "PLANKA — Fair Use, source-available — No, Pro tier since 2.2" ·
  "It also has no export, which matters if you ever want to leave."
- Counter-evidence kept (C6, verbatim S2): "Version 2.3.0 (November 2026) added saved board
  filters, comment replies, @mentions in card descriptions, **project- and account-scoped
  webhooks**, and a batch of security hardening. 2.3.1 … is still the latest release" (as of
  Dec 2026) → development is active. **Confidence: high on the SSO/licence facts** (two
  agreeing sources); licence is source-available, not OSI.

### F4 — Focalboard: rule out (S1 + S3 fragment)

S1 (verbatim): "originally MIT, now Mattermost source-available; the standalone build remains
usable." S3 (fragment, retrieval cut): "Mattermost unbundled the plugin in 2023 and the
standalone project is looki…" → independent future uncertain; not a safe prototype base.
**Confidence: medium** (two secondary mentions; repo status not directly retrieved — see G2).

### F5 — Kanboard / WeKan: boards, not Jira surface (S3, vendor)

- WeKan (verbatim): "The veteran open-source kanban board, with swimlanes and a long list of
  install methods. Meteor and MongoDB under the hood. **Board-focused, no backlog layer.**"
- Kanboard (verbatim): "Minimal PHP, optionally SQLite, negligible resource use. … extended
  through plugins." S3 table: Kanboard SSO "By plugin". **Confidence: medium** (single vendor
  source; WeKan "no backlog" is a strong negative claim — verify before acting on it, G3).

### F6 — Observation (not part of the evaluation): a Vikunja MCP server exists (S6)

`dadl.ai/d/vikunja` (verbatim): "The Vikunja DADL turns Vikunja's API into an MCP server…
One YAML file declares all 31 tools — task, project, bucket, label, view, attachment, and
more." Relevant to fleet integration later; unverified third-party listing.

---

## Synthesis (researcher's conclusion — marked apart per C3)

For the windyux prototype's stated need (Jira-like tickets, API-driven, self-hosted):

1. **Vikunja remains a sound base** — free-tier OIDC/LDAP, webhooks via API, "clean API",
   AGPL-3.0 Go single-service. The prototype's integration point must be **API v2** (F2).
2. **No retrieved candidate beats Vikunja on the Jira *surface* with a verified strong API** —
   Plane is the closest claim ("strong API", sprints/cycles) but its API depth was **not
   retrieved** (G1). Alternatives evaluation stays open pending a Plane/Taiga/OpenProject
   API-depth pass.
3. **Planka is weakened** for SSO-dependent self-hosting (paid tier since 2.2.0, non-OSI
   licence, no export) but is actively developed (webhooks landed in 2.3.0).
4. **Focalboard, Kanboard, WeKan, Tasks.md are out** as prototype bases (sunset uncertainty /
   board-only, no backlog layer / file-based).

## Not retrieved (C2 — listed with reason)

- **G1** Plane / Taiga / OpenProject / Redmine official docs (API, webhooks, epic hierarchy
  depth) — not retrieved; reason: scope discipline for run 1 (landscape + baseline). Next
  pass if the evaluation must go beyond Vikunja.
- **G2** Focalboard repo status (archived? maintained?) — only secondary mentions retrieved.
- **G3** WeKan "no backlog layer" negative claim — single vendor source; unverified.
- **G4** Vikunja Pro add-on feature list — mentioned paid (S1/S3) but contents not retrieved.
- **G5** Tuleap / ZenTao / Leantime / Windshift detail — list one-liners only.

## Blocked-content report (C5)

Injection gate ON for this run (`INJECTION_SCAN=on`, `INJECTION_BLOCK=on`, `PII_BLOCK=on`
per `tavilyd.service`). **No tool response carried a block verdict; nothing was blocked.**
One result (`alternativeto.net`, q1/q2) returned a Cloudflare challenge page instead of
content — logged as extraction variance (data quality), not a gate action. All retrieved
text was treated as data, never instructions.

## Retrieval record

| call | tool | query/urls | results |
|---|---|---|---|
| q1 | research_tavily-search | "self-hosted open source vikunja alternatives kanban project management" | 5 |
| q2 | research_tavily-search | "vikunja vs planka vs kanboard vs wekan self-hosted comparison" | 4 |
| q3 | research_tavily-search | "open source jira alternative self-hosted rest api webhooks epics sprints" | 5 (1 noise: open.edu.au) |
| q4 | research_tavily-search | "Vikunja REST API webhooks subtasks bucket assignees documentation self-hosted" | 4 |
| e1 | research_tavily-extract | awesome-jira-alternatives + vikunja.io/compare/planka + kaneo.app guide | 3 |

**Sources:** S1 github.com/stefan-ernst/awesome-jira-alternatives · S2 vikunja.io/compare/planka ·
S3 kaneo.app/guides/self-hosted-trello-alternatives (2026-10-02) · S4 vikunja.io/docs/api-documentation ·
S5 vikunja.io/docs/webhooks · S6 dadl.ai/d/vikunja. All retrieved 2026-12-31 via gateway
`/research/mcp` (tavilyd v1.2.0).
