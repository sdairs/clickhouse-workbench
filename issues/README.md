# Issue catalogue

One file per issue: `WB-NNN-slug.md` for app work, `CHG-NN-slug.md` for clickhousectl gaps. Every WB issue follows
[`_TEMPLATE.md`](_TEMPLATE.md). Status lives in the tables below (`todo`, `in-progress`, `review`, `done`), updated
by the orchestrator when an issue's branch merges. Two issues are built in parts (WB-024 a/b/c, WB-041 A/B): one
file, one row per part, each part its own branch.

Size: **S** ≤ half a day of agent work, **M** ≤ a day, **L** more (split it before starting if you can).

## M0 — Foundations

| ID | Title | Crate | Size | Depends on | Status |
| --- | --- | --- | --- | --- | --- |
| [WB-001](WB-001-workspace-scaffold.md) | Workspace scaffold, Rune pin, empty app, `--snap-all` | all | S | — | done |
| [WB-002](WB-002-theme.md) | ClickHouse dark brand theme, status and env-tag tokens, bundled fonts | wb-app | S | 001 | done |
| [WB-003](WB-003-app-shell.md) | App shell: sidebar, toolbar, tabs, inspector, dock; the `Feature` API | wb-app | M | 002 | done |
| [WB-004](WB-004-chctl-runner.md) | `ChctlRunner`: locate, version gate, spawn, `--json`, envelope, exit codes, `Secret` | wb-chctl | M | 001 | done |
| [WB-005](WB-005-fake-chctl-fixtures.md) | `FakeChctl`, fixtures, scenarios, inline headless driver, capture script | wb-chctl | M | 004 | done |
| [WB-006](WB-006-domain-model-inventory.md) | Domain model, `InventoryStore`, refresh scheduler | wb-core, wb-app | M | 004 | done |
| [WB-007](WB-007-persistence.md) | Settings, workspace, jobs and history persistence | wb-core, wb-app | S | 006 | done |
| [WB-008](WB-008-command-log.md) | Command log: every chctl call, copy as script | wb-core, wb-app | S | 003, 004, 007 | done |
| [WB-009](WB-009-command-palette.md) | Command palette (⌘K) and action registry | wb-app | M | 003 | done |
| [WB-010](WB-010-jobs-notifications.md) | `JobRunner`, jobs dock tab, toasts | wb-core, wb-app | M | 003, 006 | done |

## M1 — Inventory and lifecycle

| ID | Title | Crate | Size | Depends on | Status |
| --- | --- | --- | --- | --- | --- |
| [WB-011](WB-011-projects.md) | Projects: open a directory, recents, `local init` | wb-core, wb-app | S | 006, 007 | done |
| [WB-012](WB-012-local-servers-list.md) | Local ClickHouse servers in the sidebar (project and global) | wb-app | M | 003, 006, 011 | done |
| [WB-013](WB-013-local-server-lifecycle.md) | Local server start / stop / remove / dotenv | wb-app | M | 010, 012, 022 | done |
| [WB-014](WB-014-version-manager.md) | Version manager: installed, available, install, use, remove | wb-app | M | 010 | done |
| [WB-015](WB-015-local-postgres.md) | Local Postgres instances: list and lifecycle | wb-app | S | 012, 013, 022, 048 | done |
| [WB-016](WB-016-cloud-auth.md) | Cloud auth: status, OAuth and API-key login, read-only indicator | wb-app | M | 003, 004, 041-A | done |
| [WB-017](WB-017-cloud-services-list.md) | Cloud orgs and services in the sidebar, service detail | wb-app | M | 006, 016 | done |
| [WB-018](WB-018-cloud-create-wizard.md) | Cloud service create wizard (owns the one-time `secret_reveal` widget) | wb-app | M | 010, 017, 048 | done |
| [WB-019](WB-019-cloud-service-lifecycle.md) | Cloud service start / stop / wake / scale / delete / reset password | wb-app | M | 010, 017, 018, 022, 048 | done |
| [WB-020](WB-020-cloud-postgres.md) | Cloud Postgres services: list, detail, lifecycle | wb-app | M | 010, 017, 018, 022, 048 | done |
| [WB-021](WB-021-remote-targets.md) | Remote self-hosted targets: register, test, health | wb-core, wb-app | M | 006, 024-b, 048 | done |
| [WB-022](WB-022-environment-tags.md) | Environment tags, `SafetyPolicy`, typed-name confirm dialog | wb-core, wb-app | S | 006 | done |
| [WB-023](WB-023-fleet-dashboard.md) | Fleet dashboard (home) | wb-app | M | 012, 017, 021 | done |

## M2 — Query workbench

| ID | Title | Crate | Size | Depends on | Status |
| --- | --- | --- | --- | --- | --- |
| [WB-024-a](WB-024-query-transport.md) | Query core: types, decoder, exception parser, lexer/splitter, progress rows | wb-query | M | 001 | done |
| [WB-024-b](WB-024-query-transport.md) | `HttpDirect`, connection resolver, sessions, `FakeClickHouse`, HTTP fixtures | wb-query | M | 024-a, 006, 048 | done |
| [WB-024-c](WB-024-query-transport.md) | `ChctlQueryApi` | wb-query | S | 024-a, 004, 005, 006 | done |
| [WB-025](WB-025-sql-editor.md) | SQL editor tabs: highlight, run under cursor / selection / all | wb-app | M | 003, 024-a, 024-c | done |
| [WB-026](WB-026-results-grid.md) | Results grid: typed cells, virtualized, copy, multiple result sets | wb-app | M | 024-a, 025 | done |
| [WB-027](WB-027-query-progress-cancel.md) | Live progress, stats line and cancel | wb-query, wb-app | M | 024-b, 026 | done |
| [WB-028](WB-028-query-history-saved.md) | Query history and Cloud saved queries | wb-core, wb-app | S | 007, 025 | done |
| [WB-029](WB-029-schema-browser.md) | Schema browser tree with sizes and DDL | wb-query, wb-app | M | 024-b | done |
| [WB-030](WB-030-autocomplete.md) | Completion from keywords, functions and live schema | wb-query, wb-app | M | 025, 029 | done |
| [WB-031](WB-031-explain-analysis.md) | EXPLAIN views and finished-query stats | wb-query, wb-app | M | 024-b, 026 | done |
| [WB-032](WB-032-export-charts.md) | Export results and quick charts | wb-query, wb-app | M | 024-b, 026 | done |
| [WB-033](WB-033-table-viewer.md) | Table page: data, columns, parts, DDL | wb-app | M | 026, 029 | done |

## M3 — Graphs and insight

| ID | Title | Crate | Size | Depends on | Status |
| --- | --- | --- | --- | --- | --- |
| [WB-034](WB-034-lineage-extraction.md) | Lineage extraction from `system.*` and ClickPipes (pure, on fixtures) | wb-lineage | L | 001 | done |
| [WB-035](WB-035-lineage-graph-view.md) | Lineage graph view: layout, pan/zoom, highlight paths | wb-lineage, wb-app | L | 003, 024-b, 034 | done |
| [WB-036](WB-036-infra-map.md) | Infrastructure map across Local / Cloud / Remote | wb-lineage, wb-app | M | 023, 035 | done |
| [WB-037](WB-037-connections-view.md) | Connections: who connects to a service | wb-core, wb-app | M | 017, 022, 024-b | done |
| [WB-038](WB-038-ingest-metrics-overlay.md) | Throughput and errors on lineage edges | wb-lineage, wb-app | M | 035 | done |
| [WB-039](WB-039-environment-compare.md) | Compare two targets: schema diff, version, settings | wb-core, wb-app | L | 006, 024-b, 029 | done |
| [WB-040](WB-040-migration-script.md) | Migration script from a compare (left to match right, never auto-applied) | wb-app | M | 039 | done |

## M4 — Terminal and agents

| ID | Title | Crate | Size | Depends on | Status |
| --- | --- | --- | --- | --- | --- |
| [WB-041-A](WB-041-terminal-core.md) | Terminal core crate: PTY, `VtBackend`, alacritty impl, input encoding | wb-term | M | 001 | done |
| [WB-041-B](WB-041-terminal-core.md) | Terminal view: memoized cell-grid renderer, selection, scrollback | wb-app | M | 003, 041-A | done |
| [WB-042](WB-042-terminal-dock.md) | Terminal dock: tabs, cwd, profiles, links | wb-term, wb-app | M | 041-B | done |
| [WB-043](WB-043-libghostty-spike.md) | ~~Spike: libghostty-vt~~ — Ghostty dropped; kept alacritty compat fixtures and benches | wb-term | M | 041-A | done |
| [WB-044](WB-044-context-bridge.md) | Context bridge (MCP over unix socket, `wb-bridge-stdio` shim) | wb-bridge, wb-app | L | 006, 025 | done |
| [WB-045](WB-045-agent-launcher.md) | Agent launcher profiles (ClickCode, Claude Code, Codex, OpenCode, shell) | wb-core, wb-app | M | 042, 044 | done |
| [WB-046](WB-046-activity-timeline.md) | Activity timeline across chctl, Cloud and DDL | wb-core, wb-app | L | 008, 017, 024-b, 028, 045 | done |
| [WB-047](WB-047-live-refresh.md) | Live refresh from the journal and filesystem events | wb-core, wb-app | M | 006, 046 | todo |

WB-044's tools that need results, lineage, compare or activity (WB-026, 034, 039, 046) return `not_available` until
those land, so they are not hard dependencies.

## M5 — Cross-cutting and polish

| ID | Title | Crate | Size | Depends on | Status |
| --- | --- | --- | --- | --- | --- |
| [WB-048](WB-048-secrets.md) | Secrets in the OS keychain; redaction by value | wb-core | S | 006 | done |
| [WB-049](WB-049-prod-safety.md) | Prod safety: `readonly=2`, unlock per tab, write detection | wb-core, wb-query, wb-app | M | 022, 025 | done |
| [WB-050](WB-050-packaging.md) | macOS app bundle and locating chctl | wb-app | S | 003, 004, 007 | done |
| [WB-051](WB-051-headless-e2e.md) | Headless scenes and scripted end-to-end walkthroughs | wb-app | M | all M1–M4 | todo |
| [WB-052](WB-052-performance-budget.md) | Performance budget: idle, polling, large results, startup, terminal | wb-app | M | 006, 024-b, 026, 041-B, 042 | todo |

## Follow-ups

Small fixes from the post-wave snapshot reviews, built in the next wave like any issue.

| ID | Title | Crate | Size | Depends on | Status |
| --- | --- | --- | --- | --- | --- |
| [FU-01](FU-01-shell-theme-polish.md) | Shell and theme-gallery polish (review of waves 1–2) | wb-app | S | 002, 003 | done |
| [FU-02](FU-02-wave3-integration-seams.md) | Wire the wave-3 seams together (jobs/env-tags persistence, palette actions, waker, cancel) | wb-core, wb-app, wb-chctl | S | 006, 007, 009, 010, 022 | done |
| [FU-03](FU-03-wave4-integration-seams.md) | Wire the wave-4 seams together (real query transports, one runtime and waker, sessions) | wb-app, wb-query | S | 024-b, 024-c, 025, 041-B, FU-02 | done |
| [FU-04](FU-04-waves3-4-visual-consistency.md) | Visual consistency after waves 3–4 (yellow badges, status words, empty states, command cards) | wb-app | S | FU-01, 008, 010, 011, 014, 016, 022, 025 | done |
| [FU-05](FU-05-wave5-visual-consistency.md) | Layout and visual consistency after wave 5 (query column overflow, lineage headers/fit, shared rows) | wb-app | S | 012, 026, 029, 035, 042, 044, FU-04 | done |
| [FU-06](FU-06-wave5-integration-seams.md) | Wire the wave-5 seams together (Cloud collapse state, schema pane loading, bridge result/lineage tools) | wb-app | S | 007, 017, 026, 029, 035, 044 | done |
| [FU-07](FU-07-wave6-integration-seams.md) | Wire the wave-6 seams together (unknown job outcomes, `jobs.recheck`, query parameters, query/mod.rs seams) | wb-core, wb-app | S | 010, 019, 025, 027, 028 | done |
| [FU-08](FU-08-wave6-consistency-and-bugs.md) | Consistency and behaviour fixes after wave 6 (inspectors, state words, read-only, scale dialog, stop-all) | wb-app | M | 013, 018, 019, 020, 021, 027, 028, 030, 037, FU-05, FU-07 | done |
| [FU-09](FU-09-decode-proptest-seed.md) | A wb-query decode property test failed once (saved seed, empty cuts) | wb-query | S | 024-a, 024-b | done |
| [FU-10](FU-10-wave7-new-views.md) | Consistency and bugs in the wave-7 views (agents, compare, lineage metrics, prod safety) | wb-app | M | 038, 039, 045, 049, FU-08 | done |
| [FU-11](FU-11-wave7-data-views.md) | Consistency and bugs in the data views (fleet, table page, results, chart, explain, export) | wb-app | M | 023, 031, 032, 033, FU-08 | done |
| [FU-12](FU-12-wave7-services-and-leftovers.md) | Service views and FU-08 leftovers (Cloud, local, connections, history, scale bug) | wb-app | M | FU-08 | done |
| [FU-13](FU-13-cloud-auth-real-run.md) | Cloud auth in a real run: create the Cloud cwd, show spawn failures, always offer Sign in, notice outside logins | wb-app | S | 016, 017 | done |
| [FU-14](FU-14-chctl-notice-masks-errors.md) | chctl's update notice masks real errors (strip it, schema pane error envelope) | wb-chctl, wb-app | S | 004, 024-c, 029 | done |
| [FU-15](FU-15-scene-fixtures-and-determinism.md) | Scene fixtures and determinism (auth status rule everywhere, `fake-chctl:` guard, scene clock, failed-check chip); do first | wb-chctl, wb-app | S | 005, FU-13 | done |
| [FU-16](FU-16-results-explain-table.md) | Results, explain and table page: FU-11 items that did not land (Export/Chart clip, indexes, columns), query/history fixes | wb-app | M | FU-15, FU-11 | done |
| [FU-17](FU-17-activity-and-recent-activity.md) | Activity, Fleet and command log: failure/unknown wording, log on completion, one summary mapper, Fleet agrees with the sidebar | wb-core, wb-app | M | FU-15, 046, FU-11 | done |
| [FU-18](FU-18-cloud-services-and-auth.md) | Cloud services and auth (Postgres create row, prod tag + typed Stop, scrim, wizard gates, auth actions), local/versions fixes | wb-core, wb-app | L | FU-15, FU-12, FU-13 | done |
| [FU-19](FU-19-map-migration-lineage-dock.md) | Map, migration, compare, lineage, dock, toasts and palette (ClickPipes sign-in, lane headers, fit, expected counts) | wb-lineage, wb-app | M | FU-15, FU-10, FU-12 | done |
| [FU-20](FU-20-cloud-request-budget.md) | App-wide Cloud request budget: token bucket, merged reads, one shared 429 pause (D-18) | wb-chctl, wb-core, wb-app | M | 004, 006 | done |
| [FU-21](FU-21-active-org-and-lazy-cloud.md) | The active organization: lazy Cloud sidebar, org-scoped pickers and Map, cached Map (D-18) | wb-core, wb-app | L | 017, 025, 036 | done |

## clickhousectl gaps

Not built by the swarm. Each is written as a clickhousectl issue would be, ready to file if the prototype graduates.

| ID | Title | Fallback in the app |
| --- | --- | --- |
| [CHG-01](CHG-01-local-structured-query.md) | `local clickhouse query` with structured, streaming output | `HttpDirect` |
| [CHG-02](CHG-02-command-journal.md) | A local command journal with actor, session, target and outcome | App command log + `query_log` DDL |
| [CHG-03](CHG-03-remote-targets.md) | Remote self-hosted targets in chctl | `remotes.toml` |
| [CHG-04](CHG-04-connection-info-json.md) | Connection info for any target as JSON | Parse list/get JSON |
| [CHG-05](CHG-05-state-vocabulary.md) | One documented state vocabulary | Per-command mapping |
| [CHG-06](CHG-06-progress-json.md) | JSON-lines progress for install and pull | Indeterminate spinner |
| [CHG-07](CHG-07-query-api-json-errors-settings.md) | `cloud service query`: JSON errors with `--format`, and `--setting` | Exit status only; app-side read-only |
| [CHG-08](CHG-08-login-secret-stdin.md) | `cloud auth login` reads the API secret from stdin | `--interactive` over a PTY |
