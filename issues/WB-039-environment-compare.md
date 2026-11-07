# WB-039 — Compare two targets: schema diff, version, settings

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M3 | wb-core, wb-app | L | WB-006, WB-024-b, WB-029 | WB-040, WB-051 |

## Summary

A Compare tab: pick a left and a right ClickHouse target (a remembered pair such as `local default ↔ prod-eu`) and a
database on each, see which objects exist only left, only right, differ or match, and read the difference as a
split `rune_kit::diff::DiffView` of normalized DDL. Further tabs compare version, changed settings and, on demand,
row counts. Read-only on both sides, always.

## Why

Vision item 8 and the Builder persona: drift between local test and Cloud prod is found in production today.
Principle 4: a compare never writes to either side.

## User stories

- As a builder, I compare `local default/analytics` with `prod-eu/analytics` and see that prod lacks
  `mv_errors` and has an extra column on `events`.
- As an operator, I compare `staging` with `prod-eu` and see the same schema except for expected Cloud engine
  differences, which are annotated and not counted as drift.
- As a builder, I compare `analytics` locally with `analytics_prod` in Cloud, mapping one database name onto the other.

## Behaviour

**Pairs.** The tab opens on the pair picker: remembered pairs (most recent first) and "New pair": left and right
`Combobox`es over the inventory's ClickHouse targets (Postgres excluded), then a database `Select` per side (default:
the same name; a different name sets a mapping). "Swap sides" swaps everything. A pair is saved on first run to
`~/.clickhouse/workbench/compare-pairs.toml` (left/right `TargetId`, databases, optional name, last used). ⌘K offers
"Compare <left> ↔ <right>" for each pair.

**Loading.** Both sides load in parallel through WB-024, `readonly = true`, tagged `compare` (the leading
`/* chwb:compare */` marker on every transport) and `log_comment = 'chwb:compare'` where the transport takes
settings (`Caps.settings`; `ChctlQueryApi` does not until CHG-07). Each side
shows its own progress, and its own error state (unreachable, auth, envelope). One failed side keeps the other's
inventory visible and disables the diff. An idle Cloud side asks "Wake prod-eu to compare?" rather than waking it.

**Objects.** Matched by name within the chosen databases (inner and `.tmp.` tables excluded; inner tables are compared
through their MV's DDL). Categories: **only left**, **only right**, **different**, **expected only** (differences are
all annotated expected ones), **same**. The summary list (`rune_kit::Table`, virtualized) shows kind, name, category
and a short reason ("+1 column", "ORDER BY differs", "engine: SharedMergeTree vs MergeTree (expected)").
Filters: category chips and a name search.

**Normalization** (pure, `features/compare/normalize.rs`, applied to both sides before diffing, token-aware via
`wb_query::lex::tokens` (WB-024) so literals and quoted identifiers are never rewritten):
1. Start from the server's `formatQueryOrNull(create_table_query)` (multi-line, canonical spacing). If the function is
   unknown on that server, fall back to `SHOW CREATE TABLE <db>.<name>` per object (4 at a time, read as rows like every other read), and
   failing that the raw `create_table_query` with whitespace outside literals collapsed.
2. Remove `UUID '<uuid>'` clauses; replace `.inner_id.<uuid>` with `.inner_id.<mv>`; replace literal UUIDs inside
   Keeper paths with `{uuid}`.
3. Engine family: `Replicated<X>MergeTree('<path>', '<replica>'[, args])` and `Shared<X>MergeTree(['<path>',
   '<replica>'][, args])` become `<X>MergeTree([args])`; the original names go into an `EngineFamily` annotation.
4. Settings: drop each `SETTINGS k = v` whose `v` equals that side's `system.merge_tree_settings` value for `k`
   (so `index_granularity = 8192` and a Cloud default `storage_policy` vanish); dropped pairs go into a
   `DefaultSetting` annotation.
5. Database mapping: on the right side, rewrite qualified identifiers `<right_db>.` to `<left_db>.`, and the same
   name inside `dictGet*('<db>.<dict>', …)` and `SOURCE(CLICKHOUSE(… DB '<db>'))` literals; annotated
   `DatabaseRenamed`.
6. `DEFINER = <user>` loses the user name (`DEFINER = <definer>`); `SQL SECURITY <mode>` is kept and compared, since a
   mode difference changes behaviour.
7. A trailing newline is ensured; nothing else changes. "Show raw DDL" turns normalization off for the open diff.

**Expected differences** (annotated with `Annotation` rows in the DiffView, and not counted as drift):
`EngineFamily` (SharedMergeTree, Replicated*), `DefaultSetting`, `DatabaseRenamed`, `DatabaseEngine` (Replicated vs
Atomic, shown once in the header), and a definer user. Anything else is drift.

**Diff.** Selecting an object builds `FileDiff::from_texts("<db>.<name>", left, right)`; "different" objects of the
whole comparison go into one `DiffState` in summary order so `]`/`[` (file) and `j`/`k` (hunk) work via
`diff.key(ev, tx)`, and selecting a summary row calls `scroll_to_file`. Mode is split (`set_mode`) while each side fits the
longest line, else unified and scrolling sideways (split always wraps, cutting tokens; FU-10), and unchanged
ranges fold. Only-left / only-right objects show a one-sided diff against an empty text. "Expected only" objects (equal once
normalized) show their normalized text as unchanged lines (no tint, left out of the +/− counts) with the annotations
saying what the servers' texts differ in (FU-10); "Show raw DDL" shows the servers' own texts as a real diff.
Identical objects are collapsed files at the end.

**Version tab.** Left and right `version()`, `uptime()`, `timezone()` and `system.build_options` rows `VERSION_DESCRIBE`,
`VERSION_GITHASH`, `BUILD_TYPE`, `SYSTEM`, side by side; a version difference is highlighted with the major/minor gap.

**Settings tab.** Three groups, each a two-column table of names present on either side with differing values:
session settings with `changed` (`system.settings`), server settings with `changed` (`system.server_settings`), and
for Cloud targets the service's configured settings from `clickhousectl cloud service settings list <ID> --json`
(`settings`; values keep string/number types). Settings that Cloud always changes are tagged "Cloud default" from a
built-in list (`features/compare/cloud_defaults.toml`), not hidden.

**Row counts tab.** `total_rows` from `system.tables` per table, shown without running anything; "Count exactly"
runs `SELECT count() FROM <db>.<name>` for each table on both sides, 4 at a time, cancellable, `readonly = true`,
with a warning on non-MergeTree engines (a `count()` over a `PostgreSQL` or `URL` engine reads the remote source).

**Generate migration** (button, enabled when anything differs) hands the comparison to WB-040.

**Entry point**: `features::compare::open_pair(left, right, left_db, right_db, object: Option<String>)` opens the tab
on that pair (and object); WB-036's compare-pair edges and WB-044's `ShowDiff` with targets call it.

## Data and commands

Per side, through `wb_query::transport::collect` (`{db}` is `wb_query::lex::quote_string(db)`, inlined because
`ChctlQueryApi` takes no params):

```sql
SELECT database, name, engine, formatQueryOrNull(create_table_query) AS ddl, create_table_query,
       total_rows, total_bytes, toString(metadata_modification_time) AS modified
FROM system.tables
WHERE database = {db} AND NOT is_temporary AND NOT startsWith(name, '.inner') AND NOT startsWith(name, '.tmp.')
ORDER BY name;

SELECT table, name, type, position, default_kind, default_expression, compression_codec, comment,
       is_in_partition_key, is_in_sorting_key, is_in_primary_key
FROM system.columns WHERE database = {db} ORDER BY table, position;

SELECT name, engine FROM system.databases WHERE name = {db};
SELECT name, value FROM system.merge_tree_settings;
SELECT version() AS version, uptime() AS uptime, timezone() AS timezone;
SELECT name, value FROM system.build_options WHERE name IN ('VERSION_DESCRIBE', 'VERSION_GITHASH', 'BUILD_TYPE', 'SYSTEM');
SELECT name, value FROM system.settings WHERE changed ORDER BY name;
SELECT name, value FROM system.server_settings WHERE changed ORDER BY name;
```

`formatQueryOrNull` was checked on 24.10 and 26.9. chctl: `cloud service settings list <SERVICE_ID> --org-id <ORG>
--json` (read-only; already in the contract table for WB-039).

```rust
pub struct ComparePair { pub left: TargetId, pub right: TargetId, pub left_db: String, pub right_db: String,
                         pub name: Option<String>, pub last_used: SystemTime }   // wb-core/src/compare_pairs.rs
pub struct SideInventory { pub target: TargetId, pub database: String, pub db_engine: String, pub version: String,
                           pub objects: BTreeMap<String, ObjectDef>, pub columns: BTreeMap<String, Vec<ColumnDef>>,
                           pub merge_tree_defaults: BTreeMap<String, String> }
pub struct ObjectDef { pub name: String, pub engine: String, pub ddl: String, pub raw: String, pub total_rows: Option<u64> }
pub enum Category { OnlyLeft, OnlyRight, Different, ExpectedOnly, Same }
pub enum Expected { EngineFamily { left: String, right: String }, DefaultSetting(String), DatabaseRenamed, DatabaseEngine, Definer(String) }
pub struct Normalized { pub text: String, pub expected: Vec<(usize /* line */, Expected)> }
pub fn normalize(ddl: &str, side: &dyn SideFacts /* merge_tree_defaults */, map: Option<(&str, &str)>) -> Normalized;
pub struct ObjectComparison { pub name: String, pub category: Category, pub reason: String,
                              pub left: Option<Normalized>, pub right: Option<Normalized> }
pub struct Comparison { pub pair: ComparePair, pub left: SideInventory, pub right: SideInventory, pub objects: Vec<ObjectComparison> }
pub fn compare(left: &SideInventory, right: &SideInventory, pair: &ComparePair) -> Comparison;
```

## UI

```
 Compare  [local default ▾] analytics ⇄ [prod-eu ▾] analytics        [Swap]  [Generate migration]
 [Objects] [Version] [Settings] [Row counts]
 ┌──────────────────────────────────────┐ ┌──────────────────────────────┬───────────────────────────────┐
 │ ● only left   2  ● only right 0      │ │ local default · events       │ prod-eu · events               │
 │ ● different   3  ● expected  11      │ │ ENGINE = MergeTree           │ ENGINE = MergeTree   ⓘ Shared… │
 │ ─────────────────────────────────    │ │ ORDER BY (user_id, ts)       │ ORDER BY (user_id, ts)         │
 │ ≠ events        +1 column            │ │ `country` String,            │ `country` LowCardinality(…)    │
 │ ◧ mv_errors     only left            │ │                              │ `region` String,               │
 └──────────────────────────────────────┘ └──────────────────────────────┴───────────────────────────────┘
```

Components: `Combobox`, `Select`, `SegmentedControl` (tabs), `Table`, `Badge`, `diff::DiffView` with `DiffState`
(`set_mode` split, `set_annotations`), `Button`, `Toast`. Element keys: `compare/pairs`, `compare/pair/<index>`,
`compare/left`, `compare/right`, `compare/left-db`, `compare/right-db`, `compare/swap`, `compare/summary`,
`compare/summary/row/<name>`, `compare/diff`, `compare/tab/{objects,version,settings,rows}`, `compare/generate`.
Scenes: `compare-pairs`, `compare-loading`, `compare-local-vs-cloud` (fixtures with expected
differences and real drift), `compare-same`, `compare-one-side-error`, `compare-version`, `compare-settings`.

## Acceptance criteria

- [ ] `normalize` turns each `fixtures/compare/normalize/*.in.sql` (with its side facts) into the matching `*.out.sql`
      and annotation list: UUID, inner id, Replicated, Shared, default setting, database mapping, definer; unit tests.
- [ ] `compare(local-seed, cloud-seed)` (`fixtures/compare/`: WB-034 seed objects locally; the same schema with
      SharedMergeTree, Cloud storage policy and one real column change on the Cloud side) gives the expected
      categories for every object; unit test.
- [ ] A string literal or backticked identifier containing the right database name followed by `.` is not rewritten;
      unit test.
- [ ] Selecting `compare/summary/row/events` shows a split `DiffView` with annotations on the engine line; `--tree`
      assertion on `compare-local-vs-cloud`.
- [ ] Every query either side runs carries `readonly = true`; the comparison issues no statement other than the
      `SELECT`/`SHOW` statements listed; unit test over `FakeClickHouse` (WB-024), which records requests.
- [ ] Pairs persist across restarts and reorder by last use; unit test on `ComparePair` store + `rune::Runtime` test.
- [ ] Left unreachable: right inventory still shows, diff and Generate are disabled; `--tree` assertion on
      `compare-one-side-error`.
- [ ] Settings tab lists only differing names and tags built-in Cloud defaults; unit test on fixture settings.
- [ ] 2 000 objects per side compare in under 300 ms (normalization + categorization, release); `#[ignore]` perf test.
- [ ] All scenes reviewed as `--snap` PNGs against the Compare wireframe in 02-ux.md.

## Out of scope

Generating DDL (WB-040), comparing data contents, users/roles/grants, Postgres targets, comparing more than two
targets.

## Files

`workbench/crates/wb-app/src/features/compare/` (`mod.rs`, `load.rs`, `normalize.rs`, `compare.rs`, `view.rs`,
`objects_view.rs`, `pages.rs`, `summary.rs`, `worker.rs`, `settings_tab.rs`, `cloud_defaults.toml`, `scenes.rs`, tests), `workbench/crates/wb-core/src/compare_pairs.rs`,
`workbench/fixtures/compare/`, chctl fixture `fixtures/chctl/cloud-service-settings-list.json`. Registration points:
`features/mod.rs`, `actions.rs` (`compare.open`, one entry per remembered pair), `scenes.rs`.

## Notes

- Reuse WB-029's DDL fetch helper if it has one.
- `ComparePair` lives in wb-core (persisted in `compare-pairs.toml`, as 01-architecture's table says) so WB-036 can
  draw pairs without importing this feature.
- Normalization is deliberately conservative: when unsure, show the difference. Expected-difference rules live in
  one place (`normalize.rs`) so WB-040 can ask "is this difference expected?" the same way.

## Log


- 2026-11-07 — merged. Landed: `features/compare/` (two-target compare: objects, version, settings; summary table and
  DDL diff; one-side inventory and error states). Verifier round 1: `view.rs` over 800 lines (split into
  `objects_view.rs`), and the diff now takes 3/5 of the width per the wireframe. Passed round 2.
