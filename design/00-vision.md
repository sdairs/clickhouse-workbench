# 00 — Vision

## One line

**ClickHouse Workbench is a native ClickHouse IDE and agent companion: see and operate every ClickHouse you
have — on your laptop, in ClickHouse Cloud, and self-hosted — query it, understand how its data flows, and
watch what your agents are doing to it, from one fast desktop window.**

## Why

1. **Agents now do the infrastructure work, and humans lose the picture.** An agent with clickhousectl can
   start three local servers, create a Cloud service, add a ClickPipe and five materialized views in a few
   minutes. The terminal transcript is the only record. The person who owns that infrastructure needs a place
   to *look*: what exists, what state it is in, what changed, and does it still work.
2. **The tools are split by where ClickHouse runs.** Local dev is `clickhouse-client` and a terminal. Cloud is
   the web console. Self-hosted is Grafana, DBeaver, kubectl and whatever the team built. Nothing shows local
   test next to cloud prod, so drift between them is found in production.
3. **Generic SQL IDEs don't understand ClickHouse.** DBeaver and DataGrip treat ClickHouse as one more JDBC
   source. They don't know that an MV is an insert trigger, that a Kafka table is a source, that `system.parts`
   is where the truth about a table lives, or that a Cloud service idles and needs waking.
4. **clickhousectl is already the API.** It owns auth, credential precedence, version management, local
   server discovery, Cloud request shapes and stable JSON contracts. A desktop app on top of it gets all of
   that for free, and every action in the app is an action an agent could also take, with the same result.

## Who it is for

| Persona | Wants | Primary screens |
| --- | --- | --- |
| **Builder** — app developer using ClickHouse | Spin up local, write queries, iterate schema, ship to Cloud | Inventory, Query, Schema, Compare |
| **Agent supervisor** — runs Claude Code / ClickCode / Codex against ClickHouse | See what the agent created and changed, verify it, roll back | Activity timeline, Inventory, Lineage, Terminal |
| **Operator** — owns prod services, Cloud and self-hosted | Fleet status, who connects, ingest health, safe ops | Fleet, Infra map, Connections, Service detail |
| **Analyst** — mostly reads | Fast queries, results, charts, history | Query, Results, History |

## What it does (the grand tour)

1. **Inventory of every ClickHouse you have.** Local servers and Postgres per project (and globally), Cloud
   organizations with their ClickHouse and Postgres services, and remote self-hosted clusters you register
   (Kubernetes, on-prem, VMs). One sidebar, live status dots, environment tags (dev / test / staging / prod).
2. **Lifecycle, through clickhousectl.** Create a local server on any version, create a Cloud service from a
   wizard, start, stop, wake, scale, delete, install versions, write `.env` files. Each action shows the exact
   `clickhousectl` command it runs, and the command log can be copied as a script.
3. **Query workbench.** A SQL editor with ClickHouse highlighting and completion from the live schema, run
   statement / selection / file, streaming results into a virtualized grid (100k+ rows), live progress
   (rows, bytes, memory), cancel, EXPLAIN views, history, saved queries, export, quick charts.
4. **Schema and data browser.** Databases, tables, views, MVs, dictionaries with engines, sizes, parts and DDL;
   browse a table's rows with filters.
5. **Lineage graph.** For one service: ingest sources (Kafka, S3Queue, ClickPipes, Postgres/MySQL engines),
   landing tables, MVs, target tables, dictionaries, Distributed tables, refreshable MVs, as a pan/zoom graph.
   Click an edge to see its throughput and errors.
6. **Infrastructure map.** Every target as a node, grouped into Local / Cloud / Remote lanes, with ingest
   pipes, replicas, and the clients that connect to each service.
7. **Connections.** "What connects to this service?" — live queries and a time-windowed summary from
   `system.query_log` by user, client, interface and address, plus ClickPipes and Query API endpoints.
8. **Compare environments.** Local test vs Cloud prod: schema diff (tables, columns, engines, MVs), version,
   settings. Rendered with Rune's split diff view. Produce a migration script; never auto-apply to prod.
9. **Embedded terminal and agent launcher.** A real terminal dock (PTY + VT emulator) where you launch your
   agent harness (ClickCode, Claude Code, Codex, a shell). The agent gets the workbench's context — the
   selected target, the open SQL, the schema, the lineage — through a local context bridge (MCP), and can ask
   the workbench to open a query tab or show a graph.
10. **Activity timeline.** One stream of what changed and who did it: chctl commands (human, agent, or this
    app), Cloud organization activity, and DDL from each service's query log. The supervisor's view.

## Principles

1. **clickhousectl is the control plane.** Every create / start / stop / scale / delete / install / auth
   operation is a `clickhousectl` subprocess with `--json`. The app never calls the Cloud API directly and
   never re-implements local server management. If the app needs something chctl can't do, that is a chctl
   gap issue (`CHG-NN`), not app code. (Data-plane queries are the one deliberate exception — see
   [01-architecture.md](01-architecture.md#query-transport) and [D-03](04-decisions.md).)
2. **Show the command.** Every action reveals the CLI it ran. Humans learn the CLI, agents and humans share one
   mental model, and anything done in the app can be scripted or handed to an agent.
3. **Native and fast.** Rune, GPU-rendered, 120 Hz, idle window draws nothing. Cold start to an interactive
   inventory in under a second with cached state. Big result sets never stall a frame.
4. **Safe around prod.** Targets tagged `prod` default to read-only queries, destructive actions need the
   target's name typed, and nothing ever writes to prod as a side effect of a compare or a migration preview.
5. **Agent-native in both directions.** Agents can drive the app (context bridge) and the app can be tested
   by agents (Rune headless: PNG snaps, element tree, scripted input, fixture-backed chctl).
6. **Works offline and without Cloud.** Local-only users never see a login wall. Cloud and remotes appear when
   configured.
7. **Read the truth from ClickHouse.** Status, schema, lineage, connections and metrics come from `system.*`
   tables and chctl JSON, not from what the app remembers doing.

## Non-goals (for the prototype)

- Replacing the Cloud console's billing, members, SSO, or support surfaces.
- A general multi-database IDE. ClickHouse first; Postgres is lifecycle plus a basic query tab.
- A general-purpose code editor or agent harness of our own. We host harnesses; we don't write one.
- Windows and Linux polish (Rune supports them; the prototype targets macOS first).
- Auto-applying schema migrations to production.
- Multi-user collaboration and sync.

## What "prototype done" looks like

A person opens the app, sees their local project servers and their Cloud services with correct live status,
creates a local server on `latest`, runs a query and sees streaming results with progress, opens the lineage
graph for a service with Kafka → MV → target tables, compares local against a Cloud service and sees a schema
diff, opens a terminal, launches Claude Code (or ClickCode) with workbench context, watches the agent create a
table, and sees that change land in the activity timeline and the schema tree without pressing refresh.
