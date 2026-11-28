# ClickHouse Workbench

Standalone repository (`clickhouse-workbench`), extracted from the experimental `clickhousectl` branch
(`claude/clickhouse-desktop-workbench-1b97ee`). Nothing here is user-facing `clickhousectl` documentation.

A native desktop app, built on [Rune](https://github.com/anomalyco/rune), that is a ClickHouse IDE and
agent companion: one window for local dev servers, ClickHouse Cloud services and self-hosted remotes, with
a query workbench, lineage and infrastructure graphs, and an embedded terminal for agent harnesses. Every
control-plane operation goes through `clickhousectl`.

> **Builds and tests:** Compile and run checks in the isolated `workbench-dev` OrbStack VM via
> `scripts/vm-check.sh`, not locally on macOS.

## Read in this order

| Doc | What it settles |
| --- | --- |
| [design/00-vision.md](design/00-vision.md) | Why this exists, who it is for, principles, non-goals |
| [design/01-architecture.md](design/01-architecture.md) | Crates, process model, chctl boundary, query transport, threading, testing |
| [design/02-ux.md](design/02-ux.md) | Window layout, navigation, every main screen as a wireframe (v1 baseline) |
| [design/03-chctl-contract.md](design/03-chctl-contract.md) | Every chctl command the app runs, what it reads, and the gaps |
| [design/04-decisions.md](design/04-decisions.md) | Decisions taken (with reasons) and decisions still open |
| [design/05-roadmap.md](design/05-roadmap.md) | Milestones, dependency graph, swarm waves |
| [design/06-swarm-playbook.md](design/06-swarm-playbook.md) | How build agents pick up, build, verify and merge an issue |
| [design/07-ux-v2.md](design/07-ux-v2.md) | UX v2: projects, one workspace, Cloud access, terminal agents (D-19) |
| [issues/README.md](issues/README.md) | The issue catalogue: one file per feature, with acceptance criteria |

## Layout

```
clickhouse-workbench/
  design/      the vision, architecture and decisions
  issues/      WB-NNN feature issues, FU-NN follow-ups and CHG-NN clickhousectl gap issues
  Cargo.toml   standalone Cargo workspace
  crates/      wb-chctl, wb-core, wb-query, wb-lineage, wb-term, wb-bridge, wb-app
  fixtures/    recorded chctl JSON and ClickHouse responses for offline builds and tests
  scripts/     VM verification (`vm-check.sh`), fixture capture and macOS bundling
```
