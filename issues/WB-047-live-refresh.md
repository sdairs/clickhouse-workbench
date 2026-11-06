# WB-047 — Live refresh from the journal and filesystem events

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M4 | wb-core, wb-app | M | WB-006, WB-046 | WB-051 |

## Summary

Turn most polling into events. Watch the clickhousectl journal (CHG-02) and each open project's `.clickhouse/`
metadata; map each change to the narrowest `InventoryStore` refresh (WB-006); detect schema changes on ClickHouse
targets with a cheap per-database fingerprint and DDL rows from WB-046, and refresh only the affected schema tree.
When watching isn't possible, fall back to WB-006's polling cadence and say so.

## Why

"Prototype done" ([00-vision.md](../design/00-vision.md)) ends with an agent creating a table and the schema tree
and timeline updating without pressing refresh. Polling every 5 s already gets close for local status, but agents
change things in bursts and supervisors want to see them as they happen, with less background work, not more.

## User stories

- As an agent supervisor, the agent runs `clickhousectl local clickhouse start test` in its terminal and `test`
  appears in the sidebar within a second.
- As a builder, an agent runs `CREATE TABLE` through `local client` and the table shows up in the schema tree
  within ~10 s, without the whole tree reloading or my expanded nodes collapsing.

## Behaviour

**Watchers** (`notify` crate; FSEvents on macOS; `RecommendedWatcher`):

| Path | Mode | Events used | Ignored |
| --- | --- | --- | --- |
| CHG-02's journal file (path from CHG-02; absent → not watched) | the file's parent dir, non-recursive, filtered to the file | modify/create/rename (rotation) | — |
| `<project>/.clickhouse/` for each open project | non-recursive | `credentials.json` create/modify/remove; `servers/` create | everything else |
| `<project>/.clickhouse/servers/` | non-recursive | `*.json` create/modify/remove (server and Postgres metadata) | `.metadata.lock`, `.metadata-*` temp files, `<name>/` data dirs, `server.log` |
| `~/.clickhouse/` | non-recursive | `default`, `versions` changes (installed/default version) | `telemetry.json`, `last_update_check`, `*.lock` |
| `~/.clickhouse/tokens.json`, `~/.clickhouse/credentials.json` | via the `~/.clickhouse/` watch | create/modify/remove → auth state | — |

Never watch server data directories: MergeTree writes would flood the stream. If FSEvents turns out to deliver
subtree churn to a non-recursive watch at a measurable CPU cost, use notify's kqueue backend for these few paths
(`macos_kqueue` feature) — measure with a server under insert load and record the result in the Log.

**Journal tail.** On a journal event, call WB-046's `journal_tail(path, offset)` from the stored offset (start: end
of file, so only new entries count; WB-046 reads history itself). A shrunk or replaced file (inode change) restarts
at 0. Partial last lines wait for the next event. Entries feed both WB-046's store and the mapping below. The
mapping reads CHG-02's fields (`command`, `targets`, `project`, `actor.id`, `session`): entries from every actor
(`human`, `agent:<profile>`, `ci`, `unknown`) trigger refreshes, except `actor.id = "app:workbench"`, the app's own
runs, which WB-010's jobs and the callers already refresh after.

**Debounce and coalescing.** Each derived refresh key debounces 250 ms trailing with a 1 s max wait (an agent's
burst of five commands is one refresh). Implemented with `AppTime` deadlines and the UI's `tx.wake_after` per the
Rune debounce note (store the latest due time; reschedule the remainder when an older wake arrives). While the window
is hidden, events still update offsets but refreshes are held and coalesced into one pass on focus, consistent with
WB-006's "everything pauses when hidden".

**Mapping to refreshes** (`mapping.rs`, pure; `RefreshKind` and `Scheduler` are WB-006's):

| Trigger | Refresh |
| --- | --- |
| journal `local clickhouse start/stop/stop-all/remove`, `local postgres …` (cwd = P) | `refresh_now(LocalProject(P))` + `LocalGlobal` |
| `.clickhouse/servers/*.json` change in project P | `refresh_now(LocalProject(P))` |
| journal `local install/use/remove`, `~/.clickhouse/versions` or `default` change | WB-014's version list refresh (event on the bus) |
| journal `cloud service create/delete` (org O) | `refresh_now(CloudServices { org: O })` |
| journal `cloud service start/stop/wake/scale/update/reset-password ID` | `refresh_now(CloudServices { org })` + `boost(CloudServices { org }, now + 10 min)` until the service is in a stable state |
| journal `cloud postgres …` | the Cloud Postgres scope WB-020 adds (else `CloudServices { org }`) |
| journal `cloud auth login/logout`, `tokens.json`/`credentials.json` change | WB-016's auth status refresh, then `CloudOrgs` and `resume_cloud()` |
| journal `cloud clickpipe …` on service S | `SchemaChanged`-style `PipesChanged { target }` for WB-036/035 |
| journal `local client …`, `cloud service query …` on target T | schema fingerprint check for T now and again at +8 s (query_log flush) |
| WB-046 ingests a DDL event on T touching databases D | `SchemaChanged { target: T, databases: D }` at once |
| unknown journal command | nothing (logged at debug) |

**Schema change detection.** For each ClickHouse target that is *in use* (selected, an open query/table/lineage tab,
or an expanded schema tree) and *running* — never an idle Cloud service, never via the Query API — run every 10 s
(local, remote) or 30 s (Cloud, `HttpDirect` only):

```sql
SELECT database, count() AS tables, max(metadata_modification_time) AS mtime,
       groupBitXor(cityHash64(name, uuid, engine)) AS h
FROM system.tables
WHERE database NOT IN ('system', 'INFORMATION_SCHEMA', 'information_schema')
GROUP BY database
SETTINGS log_queries = 0
```

and, when the target has ≤ 5 000 tables, the column fingerprint
`SELECT database, groupBitXor(cityHash64(table, name, type, position)) FROM system.columns WHERE database NOT IN
(…) GROUP BY database SETTINGS log_queries = 0`. A database whose row differs from the last one (or that appears
or disappears) is emitted as `SchemaChanged { target, databases }`; the first fingerprint only records a baseline.
Consumers (WB-029 tree, WB-033 table page, WB-035 lineage, WB-030 completion) refresh just those databases and keep
expansion and selection. A failing fingerprint query backs off (30 s → 5 min) and never toasts.

**Fallback.** If a watcher fails to start, reports an error, or FSEvents signals dropped events (notify's rescan
flag), that path switches to polling: WB-006's normal cadence for the scope, plus a 10 s stat-poll of the journal's
size and mtime. Without CHG-02 there is no journal: local changes are still seen through `.clickhouse/servers/`,
Cloud changes only through polling. A `LiveStatus` value says, per watched path, `events` / `polling (reason)` /
`not available`.

## Data and commands

No new chctl commands; refreshes reuse WB-006's commands. SQL as above. Types (`wb-core/src/live/`):

```rust
pub struct LiveRefresh; impl LiveRefresh {
    pub fn start(projects: &[PathBuf], journal: Option<PathBuf>, home: PathBuf, tx: mpsc::Sender<LiveEvent>) -> Self;
    pub fn set_projects(&mut self, projects: &[PathBuf]); pub fn status(&self) -> Vec<WatchStatus>; }
pub enum LiveEvent { Journal(Vec<JournalEntry>), ProjectMeta(PathBuf), GlobalMeta(GlobalChange), Auth, Rescan(PathBuf) }
pub enum Derived { Refresh(RefreshKind), Boost(RefreshKind, AppTime), Versions, AuthStatus,
                   SchemaCheck(TargetId), SchemaChanged { target: TargetId, databases: Vec<String> },
                   PipesChanged { target: TargetId } }
pub fn derive(e: &LiveEvent, inv: &InventoryStore) -> Vec<Derived>;                      // pure, table-tested
pub struct Debouncer { /* key → (due, max_due) */ } impl Debouncer {
    pub fn push(&mut self, d: Derived, now: AppTime); pub fn due(&mut self, now: AppTime) -> Vec<Derived>;
    pub fn next_wake(&self) -> Option<AppTime>; }
pub struct SchemaFingerprint { pub per_db: BTreeMap<String, (u64 /* tables */, u64 /* hash */, i64 /* mtime */)> }
pub fn diff(old: &SchemaFingerprint, new: &SchemaFingerprint) -> Vec<String>;              // changed databases
pub struct WatchStatus { pub path: PathBuf, pub mode: WatchMode /* Events | Polling(String) | NotAvailable */ }
```

`SchemaChanged` and `PipesChanged` go on wb-core's event bus (whatever WB-006 provides; else a
`tokio::sync::broadcast` owned here) so later features subscribe without this crate knowing them.

## UI

A small indicator in the sidebar footer, key `live/indicator`: a dot (events / polling / off) with a `.help`
tooltip listing each `WatchStatus`; clicking opens Settings › Live refresh (`live/settings`) with the same list and
a "Watch the journal" switch. Scenes: `live-indicator-events`, `live-indicator-polling`.

## Acceptance criteria

- [ ] `derive` table test: one case per mapping row, including unknown commands, an `app:workbench` entry (no
      refresh) and an `agent:claude-code` entry (refresh), and a hidden window holding
      refreshes. Check: unit tests over fixture journal entries and a fixture inventory.
- [ ] Debounce: five triggers 100 ms apart produce one refresh at ≤ 1 s after the first. Check: unit test, fake clock.
- [ ] Watcher integration on a tempdir project: writing `.clickhouse/servers/test.json` yields
      `ProjectMeta` within 1 s; writing 1 000 files under `.clickhouse/servers/test/data/` yields none.
      Check: integration test (macOS, real FSEvents).
- [ ] Journal tail: appended lines, a partial line completed later, and a rotated file are each read once.
      Check: unit tests.
- [ ] Fingerprint `diff` reports created, dropped, renamed and altered-table databases and nothing else; the first
      fingerprint emits nothing. Check: unit tests on fixture rows.
- [ ] No fingerprint or DDL query is sent to an idle Cloud target or through `ChctlQueryApi`. Check: unit test.
- [ ] Watcher failure and rescan switch the path to polling and `live/indicator` shows it. Check: unit test with a
      fake watcher + `--tree` on `live-indicator-polling`.
- [ ] Scripted walkthrough over a FakeChctl scenario: a fixture journal entry `local clickhouse start test` makes
      `test` appear in the sidebar without the 5 s poll firing. Check: `--script` with `--tree` marks.

## Out of scope

Writing the journal (CHG-02); watching Cloud (there is no push channel — polling stays); watching user SQL files
(WB-025 owns open files); Linux inotify limits; refreshing on `system.query_log` alone without WB-046.

## Files

- `workbench/crates/wb-core/src/live/` — `mod.rs`, `watch.rs`, `journal.rs` (offsets, rotation; parsing is
  WB-046's), `mapping.rs`, `debounce.rs`, `fingerprint.rs`.
- `workbench/crates/wb-app/src/features/live/` — `mod.rs` (drives `LiveRefresh`, applies `Derived`), `indicator.rs`.
- Registration points: `features/mod.rs`, `scenes.rs`, the sidebar footer slot via WB-003's Feature API.

## Notes

- WB-006's `RefreshKind` has no single-service, auth or versions kind; this issue uses `CloudServices { org }` +
  `boost` for a service and bus events for auth (WB-016) and versions (WB-014). If WB-006 adds finer kinds, map
  to them.
- `metadata_modification_time` may not move on every ALTER for Replicated/Shared databases in Cloud; that's why
  the column fingerprint exists. Check on a scratch Cloud service and note it.
- CHG-02 proposes `~/.clickhouse/journal/journal.jsonl`, rotated to `journal.1.jsonl` at 8 MiB; until it ships,
  this issue assumes only an append-only JSON-lines file at that path (a setting overrides it).
