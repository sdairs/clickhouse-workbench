# WB-033 — Table page: data, columns, parts, DDL

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M2 | wb-app | M | WB-026, WB-029 | WB-051 |

## Summary

A main tab of kind `table` for one table, view, materialized view or dictionary: a header of facts (engine,
rows, compressed / uncompressed size, parts, keys, TTL), and sub-tabs **Data** (a paged grid with column
filters, server-side ORDER BY, LIMIT/OFFSET paging and optional `SAMPLE`/`FINAL`), **Columns** (types, codecs
and per-column compressed sizes from `system.columns`), **Parts** (`system.parts`), **DDL** (`SHOW CREATE`) and
**Lineage** (a link into WB-035). This is the "browse a table's parts" part of the M2 demo.

## Why

Builder and Operator personas ([00-vision.md](../design/00-vision.md) item 4, vision "why" item 3:
"`system.parts` is where the truth about a table lives"). One page answers how big a table is, which columns
cost the most, how fragmented it is, and what its rows look like, without writing SQL.

## User stories

- As a Builder, I press ⌘E on `events` in the schema tree and page through its rows, filtered to `status = 'paid'`.
- As an Operator, I open Parts and see 1 400 active parts in one partition and two merges running.
- As a Builder, I sort Columns by compressed size and see `payload` takes 82% of the table.

## Behaviour

- **Opening.** From the schema tree ("Open table" / ⌘E with an object selected), the palette (tables of the active
  target), WB-025 (⌘E with the caret on a table identifier the catalog knows), and later from lineage nodes.
  `Tabs::open("table")` keyed by `(target, db, name)`: an existing tab for the same table is activated instead.
  Title `<name>` with tag = target env; persisted as `{ target, database, table, subtab, data: { filters,
  order, page_size, sample, final } }`.
- **Header** (from WB-029's catalog: `system.tables` row + parts aggregate, refreshed on open and by Refresh):
  engine badge and `engine_full`'s first clause; rows (`total_rows`); compressed / uncompressed and ratio; active
  parts; partition key; sorting key (and primary key when it differs); sampling key; TTL (the top-level `TTL …`
  clause of `create_table_query`, found with WB-024's lexer, up to `SETTINGS` or the end); storage policy;
  comment; last modified; and, when non-zero, "2 merges running" and "1 mutation pending" (links to Parts).
- **Data tab.**
  - Generated SQL, always shown in a collapsible faint mono line with "Open as query" (new query tab):
    `SELECT * FROM <db>.<t> [FINAL] [SAMPLE <k>] [WHERE <filters>] [ORDER BY <col> <dir>] LIMIT <n> OFFSET <m>`.
    Identifiers via `lex::quote_ident`.
  - **Filters**: a row of chips; "+ Filter" picks a column, an operator and a value. Operators by type: `=`, `!=`,
    `<`, `<=`, `>`, `>=` (numbers, dates, strings), `LIKE`, `ILIKE`, `NOT LIKE` (strings), `IN` (comma list),
    `IS NULL`, `IS NOT NULL` (Nullable), and a free-form `WHERE` expression chip (advanced). Values are query
    parameters `{f<i>:<T>}` where `T` is the column type without `LowCardinality` (`Array(T)` for `IN`), sent as
    `param_f<i>` in the text form ClickHouse parses for that type. On the Query API route (no parameters) values are
    inlined as `CAST(<quote_string(v)> AS <T>)`. Filters combine with `AND`.
  - **ORDER BY**: header clicks sort **on the server** (reload from page 1), using WB-026's grid with a sort override.
    Default order = the sorting key when it is not `tuple()` (pages stay stable and reads stay in order); without a
    sorting key there is no ORDER BY and a note says row order may change between pages.
  - **Paging**: page size 100 / 200 (default) / 500 / 1 000; First, Prev, Next, "rows 201–400 of 1 234 567". The total
    is `total_rows` when there are no filters, sample or FINAL, else `SELECT count() FROM … [FINAL] [SAMPLE] WHERE …`
    run after the page (shown as "counting…"). Offsets beyond 1 000 000 warn that deep pages read every skipped row.
  - **SAMPLE**: a ratio field (0.001–1) shown only when `sampling_key` is set; counts are labelled "in sample".
  - **FINAL**: a toggle for `ReplacingMergeTree`, `CollapsingMergeTree`, `VersionedCollapsingMergeTree`,
    `SummingMergeTree`, `AggregatingMergeTree` (and their `Replicated`/`Shared` forms), with "FINAL merges on read; slower".
  - Each page is a sessionless `QueryRequest::internal`-style request with the tab's `readonly` policy and
    `max_rows = page size`, so the grid never caps. Export (WB-032) exports the generated SELECT without LIMIT/OFFSET.
  - **Engines**: views run their SELECT (banner "a view computes its rows on read"); an MV with `TO <target>` shows a
    banner linking to the target's table page and its Data reads the target; an MV without `TO` reads its inner
    table; dictionaries read `SELECT * FROM <db>.<dict>`; Distributed reads all shards (banner) and links its local
    table from `engine_full` (`Distributed(cluster, db, table, …)`); external integration engines (MySQL, PostgreSQL,
    S3, URL, …) read with a banner "reads the external source". **Stream engines** (`Kafka`, `RabbitMQ`, `NATS`,
    `S3Queue`, `AzureQueue`, `FileLog`, `Redis` streams) have Data disabled: "Reading this table directly consumes
    messages; it is read by its materialized views" (ClickHouse also refuses unless
    `stream_like_engine_allow_direct_select` is on).
- **Columns tab.** A `rune_kit::Table` (client-side sortable): name, type, default (`default_kind`
  `default_expression`), codec, compressed, uncompressed, ratio, marks, share of the table's compressed bytes
  (bar), key flags (`PART`, `SORT`, `PK`, `SAMPLE`), comment. Sizes are `0` for views and engines without parts
  (column shown as `—`). Data from the catalog's columns query plus `marks_bytes`.
- **Parts tab.** Active parts by default; "Include inactive" toggle; "Group by partition" toggle switches to the
  grouped query. Columns: partition, name, part type (Wide/Compact), rows, on disk, compressed, uncompressed,
  marks, level, modified, min/max time, disk, active. Capped at 10 000 rows with a note. Merges and pending
  mutations for the table listed above the grid when present (from `system.merges`, `system.mutations`).
  Distributed, views and dictionaries: "No parts: <reason>" with a link where one exists.
- **DDL tab.** `SHOW CREATE` from the catalog cache (or fetched), highlighted with WB-025's `highlight::spans`,
  selectable, Copy, "Open in query tab".
- **Lineage tab.** "Open lineage" opens WB-035's tab focused on this table; hidden until the `lineage` feature
  is registered.
- **Errors and states.** Table dropped since opening (`UNKNOWN_TABLE`, code 60): the page shows "This table no longer
  exists on <target>" with Close. Target not ready: the resolver's fix action. Every sub-tab has loading and error
  states; errors show the code and message and a Retry.

## Data and commands

```sql
-- page (HTTP form; parameters per filter)
SELECT * FROM `db`.`t` FINAL SAMPLE 0.1 WHERE `status` = {f0:String} AND `ts` >= {f1:DateTime}
ORDER BY `ts` DESC LIMIT 200 OFFSET 400;
SELECT count() FROM `db`.`t` WHERE …;                                  -- only when filtered/sampled/FINAL
SELECT name, type, default_kind, default_expression, compression_codec, data_compressed_bytes,
       data_uncompressed_bytes, marks_bytes, is_in_partition_key, is_in_sorting_key, is_in_primary_key,
       is_in_sampling_key, comment
FROM system.columns WHERE database = {db:String} AND table = {t:String} ORDER BY position;
SELECT partition, name, part_type, active, rows, bytes_on_disk, data_compressed_bytes, data_uncompressed_bytes,
       marks, level, modification_time, min_time, max_time, disk_name
FROM system.parts WHERE database = {db:String} AND table = {t:String} AND active
ORDER BY partition, min_block_number LIMIT 10001;
SELECT partition, count() AS parts, sum(rows) AS rows, sum(bytes_on_disk) AS bytes, max(modification_time) AS modified
FROM system.parts WHERE database = {db:String} AND table = {t:String} AND active GROUP BY partition ORDER BY partition;
SELECT result_part_name, elapsed, progress, num_parts, total_size_bytes_compressed
FROM system.merges WHERE database = {db:String} AND table = {t:String};
SELECT mutation_id, command, create_time, parts_to_do, latest_fail_reason
FROM system.mutations WHERE database = {db:String} AND table = {t:String} AND NOT is_done;
```

```rust
// wb-app/src/features/table/
pub struct TablePage { pub target: TargetId, pub db: String, pub name: String, pub subtab: SubTab,
    pub info: Load<TableInfo>, pub sizes: Load<PartsAgg>, pub data: DataView, pub columns: Load<Vec<ColumnInfo>>,
    pub parts: PartsView, pub ddl: Load<String> }
pub enum SubTab { Data, Columns, Parts, Ddl, Lineage }
pub struct Filter { pub column: String, pub op: FilterOp, pub value: String }
pub enum FilterOp { Eq, Ne, Lt, Le, Gt, Ge, Like, ILike, NotLike, In, IsNull, IsNotNull, Expr }
pub struct DataQuery { pub filters: Vec<Filter>, pub order: Option<(String, SortDir)>, pub page_size: u32,
    pub page: u64, pub sample: Option<f64>, pub final_: bool }
/// Pure: SQL text plus parameters (HTTP) or with inlined literals (`inline = true`, Query API).
pub fn build_select(t: &TableInfo, cols: &[ColumnInfo], q: &DataQuery, inline: bool) -> (String, BTreeMap<String, String>);
pub fn build_count(t: &TableInfo, cols: &[ColumnInfo], q: &DataQuery, inline: bool) -> Option<(String, BTreeMap<String, String>)>;
pub fn ttl_clause(create_table_query: &str) -> Option<String>;
pub fn data_policy(engine: &str) -> DataPolicy; // Allowed | Banner(&'static str) | Disabled(&'static str)
```

## UI

```
 events · MergeTree · 1.2M rows · 38 MiB / 412 MiB (10.8×) · 14 parts        ⟳
 PARTITION BY toYYYYMM(ts) · ORDER BY (user_id, ts) · TTL ts + INTERVAL 90 DAY · 2 merges running
 [Data] Columns  Parts  DDL  Lineage
 + Filter   status = 'paid' ✕   ts ≥ 2026-11-01 ✕          SAMPLE □  FINAL □       200 ▾  ◀ rows 201–400 of 48 211 ▶
 ▸ SELECT * FROM events WHERE status = {f0:String} AND ts >= {f1:DateTime} ORDER BY user_id, ts LIMIT 200 OFFSET 200
 ┌ grid (WB-026) ───────────────────────────────────────────────────────────────────────────────────────┐
```

Keys: `table/header`, `table/refresh`, `table/subtab/<data|columns|parts|ddl|lineage>`, `table/data/filters`,
`table/data/filter/<i>`, `table/data/add-filter`, `table/data/sql`, `table/data/open-as-query`, `table/data/page`,
`table/data/next`, `table/data/prev`, `table/data/sample`, `table/data/final`, `table/data/disabled`,
`table/columns`, `table/parts`, `table/parts/group`, `table/parts/inactive`, `table/merges`, `table/ddl`,
`table/gone`. Scenes: `table-data`, `table-data-filtered`, `table-columns`, `table-parts`, `table-parts-grouped`,
`table-ddl`, `table-view` (view banner), `table-kafka` (Data disabled), `table-gone`, `table-loading`.

## Acceptance criteria

- [ ] Unit: `build_select` golden cases: no filters (ORDER BY sorting key), each operator, `IN` as `Array(T)`,
      Nullable `IS NULL`, LowCardinality stripped from the parameter type, `SAMPLE` + `FINAL` order, quoting of
      odd identifiers, and the inlined form for the Query API (no `{…}` left, strings escaped).
- [ ] Unit: `build_count` is `None` without filters/sample/FINAL; `ttl_clause` extracts the TTL from three
      `create_table_query` fixtures (none, simple, with `SETTINGS` after) and ignores `TTL` inside a string.
- [ ] Unit: `data_policy` disables every stream engine listed and bannered views, Distributed and external engines.
- [ ] `rune::Runtime` test (FakeClickHouse): open `analytics.events`, add filter `status = paid`; the fake sees
      `param_f0=paid` and the generated SQL; Next requests `OFFSET 200`; a header click re-queries with ORDER BY and
      resets to page 1.
- [ ] `rune::Runtime` test: ⌘E with `obj/analytics/events` selected in the schema tree opens (or re-activates) one
      `table` tab for it.
- [ ] `--tree` assertion on `table-kafka`: `table/data/disabled` present, no grid; on `table-parts`: merges row shown.
- [ ] `--snap` reviewed: every scene; header facts wrap cleanly at 900 pt window width.

## Out of scope

Editing rows, `ALTER` actions (drop partition, optimize), keyset paging, lineage graph itself (WB-035), per-column
statistics beyond sizes, Postgres tables.

## Files

- Owns `wb-app/src/features/table/{mod,header,data,filters,columns,parts,ddl,sql}.rs`, `wb-app/tests/table_page.rs`,
  `fixtures/http/*/table-*.json` (new).
- Registration points: `features/mod.rs`, `scenes.rs`, `actions.rs` (`table.open`, `table.refresh`,
  `table.open_as_query`), `state.rs` (`pub table: TablePages`).
- Uses WB-026's `grid` with `GridOptions { on_sort: Some(..), row_numbers_from: offset + 1 }`.

## Notes

- `⌘E` is in [02-ux.md](../design/02-ux.md#navigation-and-keys) ("Open the selected table's data viewer").
- Parameter values over HTTP use ClickHouse's text form for the type (as `param_<name>` accepts); `IN` lists
  become `['a', 'b']` with quoted strings. Capture a `table-filter-in` fixture from a real server to pin the
  `col IN {p:Array(T)}` form; fall back to `has({p:Array(T)}, col)` if a supported version rejects it.
- `OFFSET` paging is simple and correct; keyset paging on the sorting key would make deep pages fast and is a
  follow-up.
- `min_time`/`max_time` are zero for tables not partitioned by a date; show `—` then.

## Log


- 2026-11-07 — merged. Landed: `features/table/` — the table page from WB-029's schema tree: Data (WB-026's grid,
  filters, SAMPLE/FINAL when supported, page size and pager), Columns (keys after Type), Parts and DDL, read through
  the query resolver with `/* chwb:<kind> */` tags on FakeClickHouse. Verifier round 1: the pager stays one
  unbroken group and only whole groups wrap (checked at 1280 and 900 wide). Passed round 2. Seen in passing: a
  wb-query decode proptest saved a failing seed once (`decode.proptest-regressions`, not committed) — FU-09.
