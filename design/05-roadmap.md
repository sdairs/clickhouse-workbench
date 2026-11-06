# 05 — Roadmap

## Milestones

| Milestone | Delivers | Demo at the end |
| --- | --- | --- |
| **M0 Foundations** | Workspace, theme, shell, chctl runner, fakes, domain model, persistence, command log, palette, jobs | Empty-but-real app: sidebar, tabs, dock, ⌘K, a fake job, the command log filling as fixtures refresh |
| **M1 Inventory** | Projects, local servers and Postgres, versions, Cloud auth, orgs, services, create wizard, lifecycle, remotes, env tags, fleet | Start a local server on `latest`; see Cloud services with live state; wake an idle service; register a remote |
| **M2 Query** | Transports, editor, results grid, progress and cancel, history, schema browser, completion, explain, export and charts, table page | Write a query with completion, stream 100k rows with progress, cancel one, browse a table's parts |
| **M3 Graphs** | Lineage extraction and view, infra map, connections, throughput overlay, compare, migration script | Kafka → MV → target graph with rows/s; who connects to prod; local vs prod schema diff |
| **M4 Agents** | Terminal core and dock, libghostty spike, context bridge, agent launcher, activity timeline, live refresh | Launch Claude Code in the dock, it creates a table, the timeline and schema tree update by themselves |
| **M5 Polish** | Secrets, prod safety, packaging, headless e2e, performance budget | A `.app` that a colleague can run; the end-to-end script in [00-vision.md](00-vision.md) passes headlessly |

M5's secrets (WB-048) and prod safety basics (WB-022) are pulled forward because remotes and Cloud writes need them.

## Dependency graph (critical path in bold)

```
**001** ─┬─ **002** ── **003** ─┬─ 008 ─────────────────────────────┐
         │                     ├─ 009                              │
         │                     ├─ 050                              │
         ├─ **004** ─┬─ 005    ├─ 016 ── 017 ─┬─ 018               ├─ 046 ── 047
         │           └─ **006** ┼─ 007 ── 011 ─ 012 ─ 013 ─ 015     │
         │                     ├─ 010 ─┬─ 014   │       019 020    │
         │                     ├─ 022 ── 049   │                   │
         │                     ├─ 048 ── 021 ──┴──── 023 ── 036    │
         │                     └─ **024** ─┬─ **025** ─ 026 ─┬─ 027  │
         │                               │        │        ├─ 031  │
         │                               │        ├─ 028   ├─ 032  │
         │                               │        └─ 044 ─ 045     │
         │                               ├─ 029 ─┬─ 030  └─ 033    │
         │                               │       └─ 039 ── 040     │
         │                               └─ 037                    │
         ├─ 034 ── 035 ─┬─ 038                                      │
         │              └─ 036                                      │
         └─ 041 ─┬─ 042 ── 045                                      │
                 └─ 043                                             │
                                          051, 052 after M2 ────────┘
```

## Swarm waves

A wave starts when every issue it lists has its dependencies merged. Aim for 4–7 agents at once; more than that
collides on `wb-app` registration points faster than review can keep up.

| Wave | Issues | Parallel | Notes |
| --- | --- | --- | --- |
| 0 | 001 | 1 | One agent sets the skeleton every later agent builds in. Nothing else starts until it merges. |
| 1 | 002, 004, 034, 041 (crate only) | 4 | Theme, chctl runner, pure lineage extraction on fixtures, PTY + VT crate. No shared files. |
| 2 | 003, 005, 006 | 3 | Shell, fakes, domain model. 003 defines the feature registration points everyone else uses. |
| 3 | 007, 008, 009, 010, 022, 048, 024 | 7 | Mostly non-UI; 024 is the long pole of M2 — start it here. |
| 4 | 011, 016, 014, 029, 025, 035 (on fixtures), 041 (view) | 7 | First feature screens. |
| 5 | 012, 017, 021, 026, 042, 044 | 6 | |
| 6 | 013, 015, 018, 019, 020, 023, 027, 028, 030, 037 | 6–7 at a time | Split into two sub-waves by reviewer capacity. |
| 7 | 031, 032, 033, 036, 038, 039, 045, 046, 049, 043 | 6–7 at a time | |
| 8 | 040, 047, 050, 051, 052 | 5 | Integration and polish; 051 last. |

After each wave: the orchestrator merges, runs the full check (see [06-swarm-playbook.md](06-swarm-playbook.md)),
regenerates every scene's snapshots, and has one reviewer agent look at all of them together for visual
consistency before the next wave starts.
