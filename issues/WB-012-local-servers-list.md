# WB-012 — Local ClickHouse servers in the sidebar (project and global)

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M1 | wb-app | M | WB-003, WB-006, WB-011 | WB-013, WB-015, WB-023, WB-051 |

## Summary

Shows chctl-managed local ClickHouse servers in the sidebar: one section per open project (running and
stopped) and a "Local · all projects" section (running servers anywhere on the machine). Each row has a status
dot, name, version and env badge; selecting a row fills the inspector; right-click opens the target's actions.

## Why

Vision item 1 (inventory of every ClickHouse you have). The Agent supervisor needs to see servers an agent
started, including in other repositories, without running `local clickhouse list --global` by hand.

## User stories

- As a Builder, I see `default` running 26.9 on 8123 and `test` stopped in `~/acme`, and right-click to act.
- As an Agent supervisor, I expand "all projects" and see a server an agent started in `~/billing`.
- As a Builder, I select a server and the inspector shows its ports, PID, HTTP URL and the command behind it.

## Behaviour

- **Project source**: WB-006's `RefreshKind::LocalProject(path)` (watched per open project by WB-011), whose
  ClickHouse source runs **`local clickhouse list --json`** (cwd = the project), never `local status` (it fails
  whole with `docker_unavailable` when Docker is down); Postgres is a separate source (WB-006, rendered by WB-015).
  Mapping stays WB-006's `map::local`; cadence stays WB-006's (5 s focused, 15 s unfocused, paused hidden, boosted
  under a job).
- **Global source**: `RefreshKind::LocalGlobal` runs `local clickhouse list --global --json` (cwd = active project
  or the app home). This issue `watch`es it only while "all projects" is expanded (or WB-014's Versions page, which
  lists the running servers of any project that use a version, is open) and `unwatch`es it otherwise,
  and sets its cadence to 15 s focused / 60 s unfocused (process discovery can take seconds) with a 20 s timeout.
  Entries are grouped with WB-011's `Projects::group_global`: entries whose `project` matches an open project
  update that project's rows (they are running there) and are not repeated; the rest render under "Local · all
  projects" with one sub-header per project path (abbreviated, `~/billing`).
- **Engine filter**: WB-006's `map::local` maps `engine: "postgres"` entries too; this feature renders only
  `Engine::ClickHouse` targets itself.
- **Section contents**: a project section renders every `InventoryStore` target whose location is
  `Local { project }` for this project, ClickHouse rows first. Row builders are looked up by `Engine`, so WB-015
  registers the Postgres row builder and its rows appear here without editing this feature.
- **Status and detail** (`local_servers/rows.rs`, `row_detail(&Target) -> String`, unit-tested):

| Source | Condition | `Status` (WB-006 mapping) | Row detail |
| --- | --- | --- | --- |
| project list | `running: true` | Running | `version` shortened (`26.9.1.1312` → `26.9`) |
| project list | `running: false` | Stopped | `version` if present, else blank |
| global list | always (it lists running servers only) | Running | version |
| any | a Job (WB-010) on this target is starting / stopping it | Starting / Stopping | job step label |
| any | not refreshed yet, or 3 failed refreshes (WB-006) | Unknown | — |

  chctl 0.5.0 omits `version`, `pid`, `http_port` and `tcp_port` for a stopped ClickHouse server (it resolves them
  on each start); newer builds report the last-run `version`. Show what is present, never invent.
- **Ordering**: `default` first, then names ascending. Never reorder by status (rows would jump on refresh).
- **Errors**: when `InventoryStore::health(&Scope::LocalProject { project: p, engine: ClickHouse })` is
  `Stale { since, code }`, rows stay, dimmed,
  with a footer row "Couldn't refresh · <age>" (Retry → `Scheduler::refresh_now`, "Copy command"); the inspector
  shows the envelope `message` (and for `server_metadata_invalid`, its `guidance[].message` lines). Never branch on
  message text. A section that never refreshed shows only the error row.
- **Empty project**: one row "No local servers — Start one" (`local_servers/empty/<project-id>`) that runs action
  `local.start` (WB-013) when registered, else is disabled. JSON `guidance[]` is not shown (it tells shell users to
  `cd`, which the app already does).
- **Selection** (`Selection::Item { feature: "local_servers", id: TargetId::key() }`) fills the inspector (WB-003
  `Inspector`): name, project (abbreviated), status, version, PID, HTTP port and URL `http://localhost:<http_port>`
  (copy), TCP port, "Data persists across stop/start; only Remove deletes it.", and `commands` =
  `["cd ~/acme && clickhousectl local clickhouse list --json"]`.
- **Context menu** (right-click or ⇧F10): right-click selects the row, then lists WB-009 `Action`s in section
  `"Target"` whose `enabled(&AppState)` reads the selection; disabled ones show their reason. This issue registers
  only read actions: `local.show-details`, `local.copy-http-url` (running only), `local.copy-command`. WB-013
  registers Start, Stop, Remove and Write .env; WB-022 registers "Set environment…". Nothing is hard-coded here.
- **Huge lists**: a project with >200 servers would use `Sidebar::virtual_rows`, but sections reach the shell as
  `SidebarSection`s, which hold plain rows only; virtualizing a section needs a shell change (left out).

## Data and commands

- `local clickhouse list --json` → `{ servers: [ServerEntry], total_servers, total_running_servers,
  project_scope: { kind: "exact_current_project", path, parent_projects_searched }, guidance?: [{ action,
  message, command? }] }`.
- `local clickhouse list --global --json` → `{ servers: [ServerEntry], total_servers, total_running_servers }`
  (no `project_scope`; every entry `running: true` with `pid` and `project`).
- `ServerEntry`: `name`, `running` (bool), `pid?`, `version?`, `http_port?`, `tcp_port?`, `project?` (global only),
  `engine` (`"clickhouse"` | `"postgres"`), `container_id?`.
- Models: WB-006's `wb-chctl/src/models/local_servers.rs` (`ServerList`, `ServerEntry`); no new model here.
- Target mapping: WB-006's `map::local` / `map::local_global`.

## UI

- WB-003 `SidebarSpec { order: 100, .. }` returning a `rune_kit::shell::SidebarSection` per open project (title
  "Local · ~/acme", `.count(n)`) and one for "Local · all projects" (collapsed by default, state persisted via
  WB-007). Rows are `SidebarRow` with `.detail(version)` and `.trailing(env badge)` (WB-022's `env_badge`, drawn with
  WB-002's `theme::tag_badge`, not `rune_kit::Badge`); a status-coloured dot
  in the leading slot; transitional states use `RowStatus::Busy`.
- Context menu: `rune_kit::context_menu("local_servers/menu", trigger, s.menu_point)`.
- Keys: project sections are WB-011's `projects/section/<project-id>` (it builds them and asks this feature for
  their rows), `local_servers/row/<target-key>` (`…/dot`), `local_servers/loading/<project-id>`, `local_servers/empty/<project-id>`,
  `local_servers/stale/<project-id>`, `local_servers/section/global`, `local_servers/global/<target-key>`,
  `local_servers/global/project/<project-id>`, `local_servers/stale/global`,
  `local_servers/menu` (`<target-key>` = `TargetId::key()`, `<project-id>` = WB-011's `ProjectId`).
- Scenes: `local-servers-mixed`, `local-servers-empty`, `local-servers-error`, `local-servers-global`,
  `local-servers-loading` (Unknown dots before the first refresh), `local-servers-menu` (the Target menu open).

## Acceptance criteria

- [ ] With WB-011 active on `/fixture/acme`, the LocalProject kind runs `local clickhouse list --json` (not
      `local status`) with that cwd — unit test on `FakeChctl`'s recorded invocations.
- [ ] `row_detail` and the job overlays implement the table above — unit test per row.
- [ ] Scenario `local-servers-mixed`: "Local · /fixture/acme" shows `default` (running, `26.9`) then `test`
      (stopped, blank detail) — `--tree` assertion on `local_servers/row/<key>` for both.
- [ ] Scenario `local-servers-transition` (`list` returns `test` stopped, then running): after the second refresh the
      row's key is unchanged and its dot is green — `rune::Runtime` test.
- [ ] Scene `local-servers-global`: a server from `/fixture/billing` appears under "all projects"; one whose
      `project` is the open `/fixture/acme` appears only in that project's section — `--tree` assertion.
- [ ] No `--global` invocation happens while "all projects" is collapsed — unit test on recorded argv.
- [ ] Scenario `local-servers-error` (`list` exits 1 with an `io_error` envelope after one success): rows stay,
      dimmed, with `local_servers/stale/<id>` — `--tree` assertion.
- [ ] Selecting a running row shows HTTP URL, ports, PID and the command in the inspector — `rune::Runtime` test.
- [ ] Right-click opens `local_servers/menu`; "Copy HTTP URL" is enabled only for running rows — `rune::Runtime`
      test (`secondary_down`) + `--tree`.
- [ ] Scenes reviewed; dots match 02-ux.md's status vocabulary — `--snap`.

## Out of scope

- Start/stop/remove/dotenv actions (WB-013). Local Postgres rows (WB-015). Table sizes and uptime (need queries,
  M2). Event-driven refresh instead of polling (WB-047).

## Files

- `workbench/crates/wb-app/src/features/local_servers/` (new): `mod.rs`, `sections.rs`, `rows.rs` (row builder
  registry by `Engine`), `inspector.rs`, `actions.rs`, `scenes.rs`.
- One-line change to WB-006's LocalGlobal cadence; tell the orchestrator.
- Fixtures (new): `chctl/local-clickhouse-list.mixed.json`, `chctl/local-clickhouse-list.running-test.json`; reuses
  WB-005's `local-clickhouse-list.empty.json` (it already existed), WB-005's `local-clickhouse-list.populated.json`,
  `local-clickhouse-list-global.populated.json` and `errors/` envelopes (adds `errors/io-error.stderr`).
- Scenarios (new): `local-servers-{mixed,empty,error,global,transition}.toml`.
- Registration lines: `features/mod.rs`, `actions.rs`, `scenes.rs`, `state.rs`; `persist.rs` (restore and save of
  `extra.local_servers`, one line each); WB-011's `projects/mod.rs` sections call `local_servers::sections::fill`
  in place of their summary row.
- WB-006 seams: `Cadence::{global, global_unfocused}` (15 s / 60 s), the global list's cwd and 20 s timeout
  (`refresh.rs`), `Scheduler::completed_once` (loading rows), `InventoryStore::last_error` (the stale footer's
  envelope message), and `services.rs` no longer watching `LocalGlobal` at start.

## Notes

- `--global` discovery covers running ClickHouse only; stopped servers in projects that are not open are invisible
  to chctl globally. Listing recent projects one by one would find them; left out to keep polling cheap.
- Fixture paths are `/fixture/...`, never a real home path. Capture with `scripts/capture-fixtures.sh` (WB-005)
  against a scratch project, then replace paths.
- Recovery `command` strings in chctl envelopes spell the command `local server …` on some 0.5.x builds and
  `local clickhouse …` on newer ones (`server` is a hidden alias). Treat both as the same command in allowlists.
- Status dot: check Rune/rune-kit for a dot primitive (`RowStatus::Unread` draws an accent dot; a status-coloured
  dot may need a small element of our own, shared with WB-017 and WB-021).

## Log


- 2026-11-06 — merged. Landed: `features/local_servers/` — server rows in WB-011's project sections (status dot, name,
  short version, env badge and suggestion; `default` first), job overlay (Starting/Stopping + step), loading, empty and
  stale states, the "Local · all projects" section (collapsed by default, open state in `workspace.json`
  `extra.local_servers`, `--global` watched only while open or while the Versions page is open), the inspector, the
  Target context menu (right-click / ⇧F10), 6 scenes and fixtures. Outside the issue's files: registration lines,
  `persist.rs` restore/save, `projects` sections call `fill` (summary line removed), `services.rs` no longer watches
  LocalGlobal at start, and additive wb-core seams (`Cadence::{global, global_unfocused}` 15 s / 60 s with a 20 s
  timeout, `Scheduler::completed_once`, `InventoryStore::last_error`). Doc drift fixed in this issue, WB-006 and
  03-chctl-contract. Verifier passed round 1. Left out: virtualising >200 rows (`SidebarSection` can't hold
  `virtual_rows`); the empty row stays disabled until WB-013; with WB_HOME set, `--snap-all` scenes share
  `workspace.json`.
