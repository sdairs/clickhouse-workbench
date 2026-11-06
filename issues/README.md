# Issue catalogue

One file per issue: `WB-NNN-slug.md` for app work, `CHG-NN-slug.md` for clickhousectl gaps. Every issue follows
[`_TEMPLATE.md`](_TEMPLATE.md). Status lives in the table below (`todo`, `in-progress`, `review`, `done`), updated
by the orchestrator when an issue's branch merges.

Size: **S** ≤ half a day of agent work, **M** ≤ a day, **L** more (split it before starting if you can).

## M0 — Foundations

| ID | Title | Crate | Size | Depends on | Status |
| --- | --- | --- | --- | --- | --- |
| [WB-001](WB-001-workspace-scaffold.md) | Workspace scaffold, Rune pin, empty app with a headless scene | all | S | — | todo |
| [WB-002](WB-002-theme.md) | ClickHouse theme (light/dark) on `rune_kit::Kit` | wb-app | S | 001 | todo |
| [WB-003](WB-003-app-shell.md) | App shell: sidebar, toolbar, tabs, inspector, dock | wb-app | M | 002 | todo |
| [WB-004](WB-004-chctl-runner.md) | `ChctlRunner`: locate, version gate, spawn, `--json`, error envelope, exit codes | wb-chctl | M | 001 | todo |
| [WB-005](WB-005-fake-chctl-fixtures.md) | `FakeChctl`, fixtures, scenarios and the capture script | wb-chctl | M | 004 | todo |
| [WB-006](WB-006-domain-model-inventory.md) | Domain model, `InventoryStore`, refresh scheduler | wb-core | M | 004 | todo |
| [WB-007](WB-007-persistence.md) | Settings, workspace state and history persistence | wb-core | S | 006 | todo |
| [WB-008](WB-008-command-log.md) | Command log: every chctl call, copy as script | wb-core, wb-app | S | 003, 004 | todo |
| [WB-009](WB-009-command-palette.md) | Command palette (⌘K) and action registry | wb-app | M | 003 | todo |
| [WB-010](WB-010-jobs-notifications.md) | `JobRunner`, jobs dock tab, toasts | wb-core, wb-app | M | 003, 006 | todo |

## M1 — Inventory and lifecycle

| ID | Title | Crate | Size | Depends on | Status |
| --- | --- | --- | --- | --- | --- |
| [WB-011](WB-011-projects.md) | Projects: open a directory, recents, `local init` | wb-core, wb-app | S | 006, 007 | todo |
| [WB-012](WB-012-local-servers-list.md) | Local ClickHouse servers in the sidebar (project and global) | wb-app | M | 003, 006, 011 | todo |
| [WB-013](WB-013-local-server-lifecycle.md) | Local server start / stop / remove / dotenv | wb-app | M | 010, 012 | todo |
| [WB-014](WB-014-version-manager.md) | Version manager: installed, available, install, use, remove | wb-app | M | 010 | todo |
| [WB-015](WB-015-local-postgres.md) | Local Postgres instances: list and lifecycle | wb-app | S | 012, 013 | todo |
| [WB-016](WB-016-cloud-auth.md) | Cloud auth: status, OAuth and API-key login, read-only indicator | wb-app | M | 004, 003 | todo |
| [WB-017](WB-017-cloud-services-list.md) | Cloud orgs and services in the sidebar, service detail | wb-app | M | 016, 006 | todo |
| [WB-018](WB-018-cloud-create-wizard.md) | Cloud service create wizard | wb-app | M | 017, 010 | todo |
| [WB-019](WB-019-cloud-service-lifecycle.md) | Cloud service start / stop / wake / scale / delete / reset password | wb-app | M | 017, 010 | todo |
| [WB-020](WB-020-cloud-postgres.md) | Cloud Postgres services: list, detail, lifecycle | wb-app | M | 017 | todo |
| [WB-021](WB-021-remote-targets.md) | Remote self-hosted targets: register, test, health | wb-core, wb-app | M | 006, 048 | todo |
| [WB-022](WB-022-environment-tags.md) | Environment tags (dev/test/staging/prod) and prod guardrails | wb-core, wb-app | S | 006 | todo |
| [WB-023](WB-023-fleet-dashboard.md) | Fleet dashboard (home) | wb-app | M | 012, 017, 021 | todo |

## M2 — Query workbench

| ID | Title | Crate | Size | Depends on | Status |
| --- | --- | --- | --- | --- | --- |
| [WB-024](WB-024-query-transport.md) | Query transports, connection resolution, streaming decoder | wb-query | L | 006 | todo |
| [WB-025](WB-025-sql-editor.md) | SQL editor tabs: highlight, run under cursor / selection / all | wb-app | M | 003, 024 | todo |
| [WB-026](WB-026-results-grid.md) | Results grid: typed cells, virtualized, copy, multiple result sets | wb-app | M | 024, 025 | todo |
| [WB-027](WB-027-query-progress-cancel.md) | Live progress, stats line and cancel | wb-query, wb-app | M | 024, 026 | todo |
| [WB-028](WB-028-query-history-saved.md) | Query history and Cloud saved queries | wb-core, wb-app | S | 007, 025 | todo |
| [WB-029](WB-029-schema-browser.md) | Schema browser tree with sizes and DDL | wb-app | M | 024 | todo |
| [WB-030](WB-030-autocomplete.md) | Completion from keywords, functions and live schema | wb-query, wb-app | M | 025, 029 | todo |
| [WB-031](WB-031-explain-analysis.md) | EXPLAIN views and finished-query stats | wb-app | M | 026 | todo |
| [WB-032](WB-032-export-charts.md) | Export results and quick charts | wb-app | M | 026 | todo |
| [WB-033](WB-033-table-viewer.md) | Table page: data, columns, parts, DDL | wb-app | M | 026, 029 | todo |

## M3 — Graphs and insight

| ID | Title | Crate | Size | Depends on | Status |
| --- | --- | --- | --- | --- | --- |
| [WB-034](WB-034-lineage-extraction.md) | Lineage extraction from `system.*` and ClickPipes | wb-lineage | L | 001 | todo |
| [WB-035](WB-035-lineage-graph-view.md) | Lineage graph view: layout, pan/zoom, highlight paths | wb-lineage, wb-app | L | 034 | todo |
| [WB-036](WB-036-infra-map.md) | Infrastructure map across Local / Cloud / Remote | wb-app | M | 023, 035 | todo |
| [WB-037](WB-037-connections-view.md) | Connections: who connects to a service | wb-app | M | 024 | todo |
| [WB-038](WB-038-ingest-metrics-overlay.md) | Throughput and errors on lineage edges | wb-lineage, wb-app | M | 035 | todo |
| [WB-039](WB-039-environment-compare.md) | Compare two targets: schema diff, version, settings | wb-app | L | 029 | todo |
| [WB-040](WB-040-migration-script.md) | Generate a migration script from a compare (never auto-applied) | wb-app | M | 039 | todo |

## M4 — Terminal and agents

| ID | Title | Crate | Size | Depends on | Status |
| --- | --- | --- | --- | --- | --- |
| [WB-041](WB-041-terminal-core.md) | Terminal core: PTY, VT backend, cell-grid renderer | wb-term, wb-app | L | 001 (crate), 003 (view) | todo |
| [WB-042](WB-042-terminal-dock.md) | Terminal dock: tabs, cwd, profiles, links | wb-app | M | 041 | todo |
| [WB-043](WB-043-libghostty-spike.md) | Spike: libghostty-vt behind `VtBackend` | wb-term | M | 041 | todo |
| [WB-044](WB-044-context-bridge.md) | Context bridge (MCP over unix socket) | wb-bridge | L | 006, 025 | todo |
| [WB-045](WB-045-agent-launcher.md) | Agent launcher profiles (ClickCode, Claude Code, Codex, shell) | wb-app | M | 042, 044 | todo |
| [WB-046](WB-046-activity-timeline.md) | Activity timeline across chctl, Cloud and DDL | wb-core, wb-app | L | 008, 017, 024 | todo |
| [WB-047](WB-047-live-refresh.md) | Live refresh from the journal and filesystem events | wb-core | M | 006, 046 | todo |

## M5 — Cross-cutting and polish

| ID | Title | Crate | Size | Depends on | Status |
| --- | --- | --- | --- | --- | --- |
| [WB-048](WB-048-secrets.md) | Secrets in the OS keychain; redaction everywhere | wb-core | S | 006 | todo |
| [WB-049](WB-049-prod-safety.md) | Prod safety: read-only queries, typed confirmations, write detection | wb-core, wb-app | M | 022, 025 | todo |
| [WB-050](WB-050-packaging.md) | macOS app bundle and locating chctl | — | S | 003 | todo |
| [WB-051](WB-051-headless-e2e.md) | Headless scenes and scripted end-to-end walkthroughs | wb-app | M | 023, 026 | todo |
| [WB-052](WB-052-performance-budget.md) | Performance budget: idle, polling, large results, startup | wb-app | M | 026, 041 | todo |

## clickhousectl gaps

Not built by the swarm. Each is written as a clickhousectl issue would be, ready to file if the prototype graduates.

| ID | Title | Fallback in the app |
| --- | --- | --- |
| [CHG-01](CHG-01-local-structured-query.md) | `local clickhouse query` with structured, streaming output | `HttpDirect` |
| [CHG-02](CHG-02-command-journal.md) | A local command journal with actor, target and outcome | App command log + `query_log` DDL |
| [CHG-03](CHG-03-remote-targets.md) | Remote self-hosted targets in chctl | `remotes.toml` |
| [CHG-04](CHG-04-connection-info-json.md) | Connection info for any target as JSON | Parse list/get JSON |
| [CHG-05](CHG-05-state-vocabulary.md) | One documented state vocabulary | Per-command mapping |
| [CHG-06](CHG-06-progress-json.md) | JSON-lines progress for install and pull | Indeterminate spinner |
