# WB-029 — Schema browser tree with sizes and DDL

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M2 | wb-query, wb-app | M | WB-024-b | WB-030, WB-033, WB-039, WB-051 |

## Summary

A lazily loaded `rune_kit::Tree` of a target's schema: databases → Tables / Views / Materialized views /
Dictionaries → objects → columns, with engine badges and on-disk sizes aggregated from `system.parts`. It lives
in the Query tab's side pane (and is reusable on the Service page), filters locally and on the server, shows
`SHOW CREATE` and facts in the inspector, inserts names into the editor, and refreshes after DDL. The non-UI
catalog (queries, types, cache) is `wb-query::catalog`, shared with completion (WB-030), the Table page
(WB-033) and Compare (WB-039).

## Why

Builder persona ([00-vision.md](../design/00-vision.md) item 4): "what tables do I have, how big, what engine"
is the first question on any target, and a generic IDE does not know that sizes live in `system.parts`.

## User stories

- As a Builder, I expand `analytics` and see its tables with engines and sizes in under 200 ms locally.
- As anyone, I type `evt` in the filter and find `events_raw` in a database I never expanded.
- As a Builder, I run `CREATE TABLE …` in the editor and the tree shows the new table without a manual refresh.

## Behaviour

- **Where.** A Query-tab side pane registered in WB-025's `features/query/side_panes.rs` (⌥⌘1), following the
  tab's target. `schema::tree_view(target)` is public so the Service page's Databases tab (WB-017) can embed it.
- **Tree shape and ids.** Node ids are `/`-joined, percent-encoded components (names may contain `.` and `/`):

  | Level | Id | Label | Trailing |
  | --- | --- | --- | --- |
  | database | `db/<db>` | name (`system`, `INFORMATION_SCHEMA`, `information_schema` in a collapsed "System" group, hidden unless "Show system databases") | size of the database |
  | group | `grp/<db>/<tables\|views\|mvs\|dicts>` | `Tables 12`, `Views 2`, `Materialized views 3`, `Dictionaries 1` (empty groups omitted) | — |
  | object | `obj/<db>/<name>` | name | engine badge + compressed size (faint mono) |
  | column | `col/<db>/<name>/<column>` | name | type (faint mono), key marker (`PK`, `SK`, `PART`) |
  | placeholder | `load/<parent id>` | `Loading…` / error text with Retry | — |

  Grouping by `engine`: `View` → views; `MaterializedView` → mvs; `Dictionary` (and `system.dictionaries` rows) →
  dicts; everything else (MergeTree family, Distributed, Kafka, S3Queue, Memory, Log family, integration engines)
  → tables. Badges (`TreeItem::badge`, plus an icon from WB-002's set where one exists): `MT`, `RMT`
  (Replacing), `SMT` (Summing), `AMT` (Aggregating), `CMT`/`VCMT` (Collapsing), `Replicated…`/`Shared…`
  prefixes stripped in the badge and shown in the inspector, `V`, `MV`, `RMV` (refreshable: `create_table_query`
  has a `REFRESH` clause), `D`, `Dist`, `Kafka`, `S3Q`, `Mem`, `Log`, `Null`, `Buf`, `Ext` (other integration
  engines). Dictionary rows get a status dot (`LOADED` green, `LOADING` amber, `FAILED`/`FAILED_AND_RELOADING`
  red, `NOT_LOADED` grey).
- **Lazy loading.** Open the pane → databases + per-database counts and sizes (two queries). Each database starts
  with one `load/` placeholder child, so it shows a chevron. When a database becomes expanded and is not loaded,
  the feature's `poll` (which runs before every frame) starts its tables + sizes + dictionaries queries; a table
  expanded the same way loads its columns. Results land through a channel + waker and replace the placeholder;
  ids keep expansion and selection. Errors replace the placeholder with the message and a Retry row.
  Loads for one target run at most two at a time; all are sessionless, `readonly`, via `collect`
  (`QueryRequest::internal`).
- **Sizes.** From active parts (bytes on disk, compressed and uncompressed, rows, parts, last modification).
  Views, MVs without inner tables, dictionaries and engines with no parts show no size. Self-hosted multi-node
  targets show node-local numbers (inspector says "on this node").
- **Filter.** A `TextInput` above the tree (key `schema/filter`). Locally: `TreeModel::filter` on loaded nodes
  by case-insensitive substring of the label, `TreeItem::highlight(query)`. On the server, for databases not yet
  loaded: a `rune::Latest` request (150 ms debounce) runs the search query (≤ 500 objects), inserts the hits
  under their databases (marking those databases partially loaded) and re-applies the filter. "Search columns
  too" toggle adds the column search (≤ 500). Esc clears.
- **Inspector.** Selecting a node sets `Selection::Item { feature: "schema", id }`; the inspector shows facts
  (engine full, rows, sizes and compression ratio, parts, partition / sorting / primary / sampling keys,
  comment, last modified, dictionary status and `last_exception`) and the DDL from `SHOW CREATE TABLE|VIEW|
  DICTIONARY|DATABASE` highlighted with WB-025's `highlight::spans`, selectable, with Copy. Buttons: Insert name,
  Select top 100 (new query tab with `SELECT * FROM <db>.<t> LIMIT 100`, run), Open table (WB-033, ⌘E), Lineage
  (WB-035 when registered), Refresh.
- **Insert name.** ⌥↩ on the tree (an `on_key` wrapper reading `TreeModel::cursor()`), `on_open` on a column
  (columns are leaves; `Tree::on_open` fires only for rows without children), or the inspector button inserts at
  the active query tab's caret: objects as `db.name` when the database differs from the tab's, else `name`;
  identifiers quoted with WB-024's `lex::quote_ident` when needed. ⌘C copies the qualified name.
- **Refresh.** (1) On each new `FinishedRun` in WB-025's log with `kind.changes_schema()` (and `Truncate`, for
  sizes) and `ok()`, for this target: re-load the loaded databases (keep expansion). (2) While the pane is visible,
  every 30 s and on window focus, the fingerprint query; a change re-loads the database list and the loaded
  databases. (3) A Refresh button. WB-047 later adds event-driven refresh from the journal.
- **Huge schemas.** 50 000 tables in one database: one tables query (`ORDER BY name`), `TreeModel` built off the UI
  thread on a `Latest` worker, the tree virtualised by Rune (50k nodes at 0.4 ms a frame per rune-kit).
- **States.** No target / Postgres target: "Pick a ClickHouse target". Not running: the resolver's fix action.
  Query API route: works (each load is one chctl call; slower, shown with a spinner per node).

## Data and commands

SQL (parameters bound with `{name:Type}`; `params` on HTTP, inlined via `lex::quote_string` on the Query API):

```sql
SELECT name, engine, comment FROM system.databases ORDER BY name;
SELECT database, count() AS tables FROM system.tables GROUP BY database;
SELECT database, sum(bytes_on_disk) AS bytes, sum(rows) AS rows FROM system.parts WHERE active GROUP BY database;
SELECT name, engine, engine_full, uuid, is_temporary, total_rows, total_bytes, comment, partition_key, sorting_key,
       primary_key, sampling_key, metadata_modification_time, create_table_query
FROM system.tables WHERE database = {db:String} ORDER BY name;
SELECT table, sum(rows) AS rows, sum(bytes_on_disk) AS bytes_on_disk, sum(data_compressed_bytes) AS compressed,
       sum(data_uncompressed_bytes) AS uncompressed, count() AS parts, max(modification_time) AS last_modified
FROM system.parts WHERE active AND database = {db:String} GROUP BY table;
SELECT name, status, type, element_count, bytes_allocated, source, last_exception
FROM system.dictionaries WHERE database = {db:String};
SELECT name, type, position, default_kind, default_expression, comment, compression_codec, is_in_partition_key,
       is_in_sorting_key, is_in_primary_key, is_in_sampling_key, data_compressed_bytes, data_uncompressed_bytes
FROM system.columns WHERE database = {db:String} AND table = {t:String} ORDER BY position;
SELECT database, name, engine FROM system.tables
WHERE positionCaseInsensitive(name, {q:String}) > 0 ORDER BY database, name LIMIT 500;
SELECT database, table, name, type FROM system.columns
WHERE positionCaseInsensitive(name, {q:String}) > 0 ORDER BY database, table, name LIMIT 500;
SELECT count() AS n, max(metadata_modification_time) AS m FROM system.tables;   -- fingerprint
SHOW CREATE TABLE <db>.<name>;   -- identifiers via lex::quote_ident (SHOW CREATE takes no parameters)
```

`create_table_query` is fetched with the table list only for MVs (to detect `REFRESH` and the `TO` target); for
other engines it is read on demand through `SHOW CREATE`. Strip it from the list query if it proves heavy.

```rust
// wb-query/src/catalog/mod.rs
pub struct DatabaseInfo { pub name: String, pub engine: String, pub comment: String, pub tables: u64, pub bytes: u64, pub rows: u64 }
pub struct TableInfo { pub database: String, pub name: String, pub engine: String, pub engine_full: String,
    pub kind: ObjectKind, pub badge: &'static str, pub total_rows: Option<u64>, pub total_bytes: Option<u64>,
    pub comment: String, pub partition_key: String, pub sorting_key: String, pub primary_key: String,
    pub sampling_key: String, pub refreshable: bool, pub mv_target: Option<(String, String)>, pub modified: String }
pub enum ObjectKind { Table, View, MaterializedView, Dictionary }
pub struct PartsAgg { pub rows: u64, pub bytes_on_disk: u64, pub compressed: u64, pub uncompressed: u64, pub parts: u64, pub last_modified: String }
pub struct ColumnInfo { pub name: String, pub type_text: String, pub ty: ChType, pub default_kind: String,
    pub default_expression: String, pub comment: String, pub codec: String, pub in_partition_key: bool,
    pub in_sorting_key: bool, pub in_primary_key: bool, pub in_sampling_key: bool, pub compressed: u64, pub uncompressed: u64 }
pub struct DictionaryInfo { pub name: String, pub status: String, pub kind: String, pub elements: u64, pub bytes: u64, pub source: String, pub last_exception: String }
#[derive(Clone)] pub struct CatalogSnapshot { /* Arc'd maps: databases, tables by db, columns by (db, t), sizes, dicts */ }
pub struct Catalog<'t> { t: &'t dyn QueryTransport }
impl Catalog<'_> {
    pub async fn databases(&self) -> Result<Vec<DatabaseInfo>, QueryError>;
    pub async fn tables(&self, db: &str) -> Result<(Vec<TableInfo>, HashMap<String, PartsAgg>, Vec<DictionaryInfo>), QueryError>;
    pub async fn columns(&self, db: &str, table: &str) -> Result<Vec<ColumnInfo>, QueryError>;
    pub async fn search(&self, q: &str, columns: bool) -> Result<Vec<SearchHit>, QueryError>;
    pub async fn fingerprint(&self) -> Result<(u64, String), QueryError>;
    pub async fn show_create(&self, kind: ObjectKind, db: &str, name: &str) -> Result<String, QueryError>;
}
pub fn classify_engine(engine: &str, create_query: Option<&str>) -> (ObjectKind, &'static str /* badge */);
```

## UI

Keys: `schema/pane`, `schema/filter`, `schema/tree`, `schema/search-columns`, `schema/refresh`,
`schema/show-system`, `schema/inspector/ddl`, `schema/inspector/insert`, `schema/inspector/select-top`,
`schema/inspector/open`. Scenes (FakeClickHouse cassettes `catalog-*`): `schema-loading`, `schema-databases`,
`schema-expanded` (a database with all four groups, a table with columns), `schema-filter` (server hits),
`schema-error` (a database load failed), `schema-inspector` (DDL shown), `schema-50k` (generated).

## Acceptance criteria

- [ ] Unit: `classify_engine` maps every engine in the badge list (incl. `ReplicatedReplacingMergeTree`,
      `SharedMergeTree`, a refreshable MV create query) to the right kind and badge.
- [ ] Unit: node id encoding round-trips names containing `.`, `/`, `%`, spaces and Unicode.
- [ ] Unit: catalog decoders on `fixtures/http/*/catalog-{databases,tables,parts,columns,dictionaries}.json`.
- [ ] `rune::Runtime` test: expanding `db/analytics` issues the tables/parts/dictionaries queries once (fake's
      request log) and replaces `load/db/analytics`; collapsing and re-expanding does not re-query.
- [ ] `rune::Runtime` test: typing in `schema/filter` sends one search request after the debounce and shows the
      hit under an unexpanded database.
- [ ] `rune::Runtime` test: a `FinishedRun` with `kind: Create` and `outcome: Ok` for the target triggers a reload of the
      expanded databases with expansion preserved.
- [ ] `rune::Runtime` test: ⌥↩ on `obj/analytics/events` inserts `analytics.events` (or `events` when the tab's
      database is `analytics`) at the editor caret; a name needing quotes is backticked.
- [ ] `--tree` assertion on `schema-expanded`: group labels with counts, badges and sizes as trailing text.
- [ ] `--snap` reviewed: every scene; `schema-50k` scrolls (perf test p95 ≤ 4 ms on mount).

## Out of scope

Table page (WB-033), lineage (WB-035), schema diff (WB-039), editing DDL, `INFORMATION_SCHEMA` views, Postgres.

## Files

- Owns `wb-query/src/catalog/{mod,queries,decode,engine}.rs`, `wb-query/tests/catalog.rs`,
  `wb-app/src/features/schema/{mod,tree,load,filter,inspector}.rs`, `wb-app/tests/schema.rs`,
  `fixtures/http/*/catalog-*.json` (new).
- Registration points: `features/mod.rs`, `features/query/side_panes.rs` (one line, owned by WB-025), `scenes.rs`, `actions.rs`
  (`schema.toggle`, `schema.refresh`, `schema.insert_name`), `state.rs` (`pub schema: SchemaState`).

## Notes

- The catalog belongs in `wb-query` because WB-030/033/039 need it without UI.
- Rune's `Tree` (781e2b6d) has `on_select` and `on_open` but no expand callback and no per-row secondary press:
  lazy loading watches `TreeModel::is_expanded` in `poll`, and the context menu becomes inspector buttons plus
  keys. Check Rune for both hooks and prefer them if they exist.
- `system.tables.total_bytes` is cheaper than aggregating `system.parts` but omits uncompressed size and parts;
  the issue spec says `system.parts`, kept here.
- `SHOW CREATE` text formatting differs by version; show it as returned.

## Log


- 2026-11-06 — merged. Landed: the schema browser side pane (registered in WB-025's `side_panes.rs`) — databases,
  tables, views, MVs and dictionaries with engines, sizes and DDL, filter, insert-name and select-top actions, app
  queries tagged `/* chwb:<kind> */` on WB-024-b's transport, seven scenes. Verifier round 1 fixes: `mod.rs` back under
  800 lines (naming helpers moved to `tree.rs`), a placeholder that fits ("Filter"), and a stray
  `proptest-regressions` file dropped from the commit.
- 2026-11-06 — merge fix: with FU-03's real resolver on the tip, the schema tree (which loads whenever a query tab's
  side pane shows Schema, open by default) now sends its four `schema`-tagged queries through the tab's transport, so
  WB-025's and FU-03's tests that count the editor's requests saw extra ones. The app behaviour is as designed; those
  test fixtures now close the side pane (`query::tests::close_side_pane`).
