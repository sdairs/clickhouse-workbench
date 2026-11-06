# WB-028 — Query history and Cloud saved queries

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M2 | wb-core, wb-app | S | WB-007, WB-025 | WB-046, WB-051 |

## Summary

Every statement the app runs is appended to `~/.clickhouse/workbench/history/<target-hash>.jsonl`. A History
side pane in the Query tab searches it, re-runs or re-opens entries, and pins favourites. For Cloud services a
second pane lists the service's saved queries through `clickhousectl cloud saved-query`, opens them, and saves
or updates the current SQL as one.

## Why

The Analyst persona's "history" ([00-vision.md](../design/00-vision.md) persona table, item 3): yesterday's
query should be two keystrokes away, per target, without a server round trip. Cloud saved queries are what the
Cloud console's SQL console shares; reading and writing them through chctl keeps one source of truth (principle 1).

## User stories

- As an Analyst, I press ⌘Y, type `orders`, and re-open last Tuesday's query against the same target.
- As a Builder, I pin three queries I use daily; they stay at the top and survive history compaction.
- As a Cloud user with an API key, I save the current query as "Order count" and my team sees it in the console.

## Behaviour

- **Recording.** The history feature's `poll` turns each new entry of WB-025's finished-run log
  (`QueryFeatureState::finished`, read past the last `seq` seen) into a `HistoryEntry`. The SQL is
  passed through WB-048's redaction first (`IDENTIFIED … BY '…'`, `PASSWORD '…'`, credentials in `s3(…)`,
  `url(…)`, `mysql(…)`, `postgresql(…)` table functions and `SETTINGS … secret …`), and capped at 64 KiB
  (`sql_truncated: true`, `sql_sha256` of the original kept). Writes are appended on a worker, one `write` per
  line, `O_APPEND`; a torn last line is ignored on read.
- **File and schema.** `<target-hash>` = WB-007's `persist::target_hash` (first 16 hex chars of blake3 of
  `TargetId::key()`), so every history path comes from one function.
  One JSON object per line:

  | Field | Type | Notes |
  | --- | --- | --- |
  | `v` | 1 | schema version |
  | `op` | `"run"` \| `"pin"` \| `"forget"` | absent = `"run"` |
  | `id` | UUIDv7 string | sortable by time |
  | `ts` | RFC 3339 UTC, ms | statement start |
  | `target` | `TargetId` JSON | so a file is self-describing |
  | `target_name` | string | display name at the time |
  | `database` | string \| null | |
  | `sql` | string | redacted, ≤ 64 KiB |
  | `sql_truncated`, `sql_sha256` | bool, hex | |
  | `kind` | `StatementKind` snake_case | from WB-024 |
  | `route` | `"http"` \| `"query_api"` | |
  | `query_id` | string \| null | null on the Query API route |
  | `outcome` | `"ok"` \| `"capped"` \| `"error"` \| `"cancelled"` \| `"abandoned"` | |
  | `error_code`, `error_name` | int, string \| null | ClickHouse code/name |
  | `result_rows`, `read_rows`, `read_bytes`, `written_rows`, `elapsed_ms` | u64 \| null | final stats line values |
  | `file` | string \| null | the tab's `.sql` path |
  | `pinned` | bool | only on `op: "pin"` lines |

  `pin`/`forget` lines carry `id` (and `pinned`) and fold onto the run line with that id on load.
- **Compaction.** When a file passes 5 MiB or 20 000 lines, rewrite it (temp + rename) with every pinned entry
  plus the newest run entries, at most 10 000 and at most half the size limit (so a file of long statements doesn't
  compact again on every append), ops folded. Settings: `history.enabled` (default on),
  `history.skip_prod` (default off: when on, `prod`-tagged targets record nothing), "Clear history for this
  target" (deletes the file after a confirm dialog).
- **Panes.** Two side panes registered in WB-025's `features/query/side_panes.rs`: **History** (⌘Y toggles the
  side pane open on it) and **Saved** (`SidePaneSpec` has no visibility predicate, so Saved is always in the picker
  and says "Saved queries are for Cloud services" on other targets). Their ids (`sql-history`, `sql-saved`) sort
  after `schema`, so Schema stays the pane a new tab opens on. History list:
  pinned first, then newest; scope `This target` / `All targets`; filters: outcome (any / ok / errors), pinned
  only. Search box: case-insensitive substring and word-prefix match over `sql` and `target_name`, run on a
  `rune::Latest` (60 ms debounce) over the parsed entries (all files only when scope is All). Rows: first line of
  SQL (mono, highlighted), target badge, relative time, outcome icon, rows/elapsed; consecutive identical SQL on a
  target collapses to one row `×3`. Actions per row (context menu and buttons): **Open** (new tab, same target
  and database), **Insert** (at the caret of the current tab), **Run again** (new tab, then run; when `kind.writes()`
  a confirm names the target), **Pin/Unpin**, **Copy SQL**, **Forget**.
- **Palette.** `history::recent(n)` gives WB-009 the newest distinct statements across targets.
- **Saved queries (Cloud services only).**
  - List: `cloud saved-query list <service-id> --org-id <org> --limit 100 --json` → `result[]` of
    `{ id, name, database }`; follow `nextCursor` with `--cursor` until absent. Cached per service for 60 s;
    Refresh button. Empty: "No saved queries on <service>".
  - Open: `cloud saved-query get <service-id> <id> --org-id <org> --json` → `{ id, name, sql, database,
    parameters }`; opens a tab titled `★ <name>`, target = the service, database set, `saved = Some(SavedRef)`.
  - **Parameters bar.** When the tab's SQL contains `{name:Type}` parameters (WB-024 lexer `Param` tokens), a row
    of labelled inputs appears above the editor, prefilled from the saved query's `parameters`. WB-028 ships the
    bar, `history::params::values(s, tab)` (the values to send) and, on a Query API route tab, the warning
    "Parameters need a direct connection (add the service password)" in the bar. Deferred to WB-025's `run.rs`
    (orchestrator note, owner WB-025): sending the values as `QueryRequest.params` (`param_<name>` on HTTP) and
    disabling Run on the Query API route, which cannot send parameters. Until then Run stays enabled there.
  - Save: "Save to Cloud…" opens a `Dialog` (name, database, SQL = selection or whole buffer, parameters from
    the bar) and runs `cloud saved-query create <service-id> --org-id <org> --name <N> --database <D>
    --sql-file - [--param k=v]… --json`, SQL on stdin (`Invocation::stdin_secret`), `mutating()`, cwd = WB-016's
    `cloud_cwd()` (as for every saved-query command).
  - Update (tab has `saved`): `cloud saved-query update <service-id> <id> --org-id <org> --new-name <N>
    --database <D> --sql-file - [--param k=v]… --json`. Update replaces the whole definition, so every field
    and every parameter is always passed.
  - Delete: confirm dialog naming the query and service, then `cloud saved-query delete <service-id> <id>
    --org-id <org> --json`.
  - Writes need API-key auth (WB-016's `write_capable`); with OAuth the Save/Update/Delete buttons are disabled
    with "Saved-query writes need an API key; OAuth is read-only". Exit 4 → WB-016's sign-in flow. Errors show
    the envelope's `message`, `details` and safe `guidance` (03 rule 4). Never retried automatically.

## Data and commands

- `cloud saved-query list|get|create|update|delete` as above (checked against 0.5.0 `--help`; list JSON keeps
  `result`, `limit`, `totalCount`, `nextCursor`; get is the `PublicSavedQuery` object).
- Fixtures: `fixtures/chctl/cloud-saved-query-list.json`, `-list-page2.json`, `-get.json`, `-create.json`,
  `-error-auth.json` (hand-written from the clickhousectl models, no real ids), scenario
  `fixtures/scenarios/saved-queries.toml`.

```rust
// wb-core/src/history.rs
pub struct HistoryEntry { pub id: Uuid, pub ts: SystemTime /* RFC 3339 UTC ms on disk */, pub target: TargetId, pub target_name: String,
    pub database: Option<String>, pub sql: String, pub sql_truncated: bool, pub kind: String, pub route: Route,
    pub query_id: Option<String>, pub outcome: Outcome, pub error: Option<(i32, Option<String>)>,
    pub stats: EntryStats, pub file: Option<PathBuf>, pub pinned: bool }
pub struct HistoryStore { /* root dir from WB-007, append worker */ }
impl HistoryStore {
    pub fn open(root: &Path) -> Self;
    pub fn record(&self, e: HistoryEntry);                       // non-blocking
    pub fn load(&self, target: &TargetId) -> io::Result<Vec<HistoryEntry>>;
    pub fn load_all(&self) -> io::Result<Vec<HistoryEntry>>;
    pub fn set_pinned(&self, target: &TargetId, id: Uuid, pinned: bool);
    pub fn forget(&self, target: &TargetId, id: Uuid);
    pub fn clear(&self, target: &TargetId) -> io::Result<()>;
    pub fn compact_if_needed(&self, target: &TargetId) -> io::Result<bool>;
}
pub fn target_hash(t: &TargetId) -> String;
pub fn search<'a>(entries: &'a [HistoryEntry], q: &str, f: &Filter) -> Vec<&'a HistoryEntry>;
// wb-chctl/src/models/saved_query.rs
pub struct SavedQueryPage { pub result: Vec<SavedQueryItem>, pub next_cursor: Option<String>, /* extra */ }
pub struct SavedQueryItem { pub id: String, pub name: String, pub database: Option<String> }
pub struct SavedQuery { pub id: String, pub name: String, pub sql: String, pub database: Option<String>,
    pub parameters: BTreeMap<String, String> }
```

## UI

Keys: `history/pane`, `history/search`, `history/scope`, `history/row/<id>`, `history/row/<id>/pin`,
`history/saved/list`, `history/saved/row/<id>`, `history/saved/save`, `history/saved/dialog`,
`history/params`, `history/params/<name>`. Scenes: `history-pane` (pinned + 20 entries), `history-search`
(query typed, filtered), `history-empty`, `history-saved` (Cloud list), `history-saved-oauth` (writes disabled),
`history-save-dialog`, `history-params` (bar with two params).

## Acceptance criteria

- [ ] Unit: record → load round-trips every field; a torn last line is skipped; `pin`/`forget` fold correctly.
- [ ] Unit: compaction keeps all pinned entries and the newest 10 000 runs; the file is replaced atomically.
- [ ] Unit: `target_hash` is stable across runs and differs per `TargetId` variant; a redaction fixture
      (`CREATE USER u IDENTIFIED BY 'p'`) never reaches disk unredacted (sentinel test).
- [ ] Unit: `search` matches substrings and word prefixes, case-insensitively, respecting filters.
- [ ] `rune::Runtime` test: ⌘Y opens the side pane on `history/pane`; typing filters within one `Latest` answer; Return on a row
      opens a new query tab with that target, database and SQL.
- [ ] Decode tests for each saved-query fixture; pagination follows `nextCursor` (FakeChctl sees `--cursor`).
- [ ] `rune::Runtime` test: Save to Cloud on FakeChctl runs `create` with SQL only on stdin (argv has no SQL) and
      every `--param`; with an OAuth scenario the button is disabled (`--tree` assertion on `history-saved-oauth`).
- [ ] `--snap` reviewed: every scene above.

## Out of scope

Sharing history between machines, editing saved-query parameters' types, Query API endpoints (WB-037),
query snippets/templates.

## Files

- Owns `wb-core/src/history.rs` and its submodules `wb-core/src/history/{store,search}.rs`,
  `wb-core/tests/history.rs`, `wb-chctl/src/models/saved_query.rs` (+ decode tests),
  `wb-app/src/features/history/{mod,pane,saved,saved_view,params,scenes,tests}.rs`, `wb-app/tests/history.rs`,
  the fixtures above (plus `cloud-saved-query-list.empty.json` and `cloud-saved-query-list-loop.json`).
- Registration points: `wb-chctl/src/models/mod.rs`, `features/mod.rs`, `features/query/side_panes.rs` (two
  lines, owned by WB-025), `actions.rs` (`history.toggle`,
  `history.save_to_cloud`), `scenes.rs`, `state.rs` (`pub history: HistoryState`).
- Seams in WB-025's `features/query/mod.rs`, one line each (orchestrator: these are not playbook registration
  points; fold them into WB-025's file or the playbook's list): the tab title goes through
  `history::saved::title` (for `★ <name>`), and `history::params::bar` sits above the editor.

## Notes

- ⌘Y and the History side pane follow [02-ux.md](../design/02-ux.md#query); saved-query commands follow
  [03-chctl-contract.md](../design/03-chctl-contract.md#cloud).
- `--param k=v` values go in argv (chctl has no file or stdin form for them); parameters are defaults, not
  secrets, but the dialog says so.
- If WB-048 ships no SQL redactor, add `redact_sql` there (orchestrator note) rather than here.

## Log


- 2026-11-06 — merged. Landed: `wb-core/src/history/{store,search}` and `features/history/` — local query history
  under WB_HOME (hooked once where WB-027 knows a statement finished), the History and Saved side panes beside
  WB-029's schema pane, Cloud saved queries (list/open/save/update/delete on FakeChctl only), the star tab-title
  prefix and a parameters bar. Saved-query paging stops with Failed on an empty or repeated `nextCursor` (Runtime
  test, loop-cursor scenario flag). Two one-line seams in WB-025's `features/query/mod.rs` (tab title via
  `history::saved::title`, params bar above the editor) — accepted as seams. Deferred to WB-025's `run.rs` (FU-07):
  send `QueryRequest.params` as `param_<name>`, and disable Run on the Query API route while parameters are set;
  until then Run stays enabled beside the "Parameters need a direct connection" warning. Passed round 2.
