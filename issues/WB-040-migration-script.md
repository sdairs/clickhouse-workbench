# WB-040 — Generate a migration script from a compare (never auto-applied)

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M3 | wb-app | M | WB-039 | WB-051 |

## Summary

"Generate migration" on the Compare tab turns a WB-039 `Comparison` into an ordered, commented `.sql` script that
would make the **left** target's database match the **right** one, saves it where the user chooses, and opens it in
a query tab bound to the left target. **Nothing runs automatically**: no statement is sent to either target by this
feature; the person reads the script and runs it themselves, statement by statement, in the query tab.

## Why

Vision item 8 ("produce a migration script; never auto-apply to prod") and principle 4. The compare shows drift; the
script is the first draft of fixing it, kept reviewable and in the person's hands.

## User stories

- As a builder, I swap sides so prod-eu is left and my local server is right, generate a migration, and get the
  `CREATE TABLE`, `ALTER … ADD COLUMN` and `CREATE MATERIALIZED VIEW` statements prod needs, in an order that works.
- As an operator, I see that changing `ORDER BY` on `events` is listed as a manual step with a recipe, not as SQL
  that would run.
- As an agent supervisor, I hand the saved `.sql` file to an agent for review before anyone runs it.

## Behaviour

**Direction.** The script runs on LEFT and makes LEFT match RIGHT. The header says so in words, and the Compare tab's
"Swap sides" is how a person migrates the other way. The button tooltip reads "Script to make <left> match <right>".

**What is generated** (from WB-039's normalized definitions and column lists; database names mapped back to the left
database; engines from normalization, so a Cloud `SharedMergeTree` becomes `MergeTree` on a local left and Cloud
accepts `MergeTree` on a Cloud left):

| Difference | Output |
| --- | --- |
| Database missing on left | `CREATE DATABASE IF NOT EXISTS <db>;` |
| Object only on right | `CREATE <kind> IF NOT EXISTS …` from the right's normalized DDL, without `UUID` and without `POPULATE`; MVs get a commented backfill `INSERT INTO <target> SELECT …` |
| Column only on right | `ALTER TABLE <t> ADD COLUMN IF NOT EXISTS <col> <type> [DEFAULT …] [CODEC(…)] [COMMENT …] AFTER <previous>;` |
| Column type change on the safe list | `ALTER TABLE <t> MODIFY COLUMN <col> <type>;` with `-- safe: <from> → <to>` |
| Default, codec or comment change | `MODIFY COLUMN <col> DEFAULT …` / `MODIFY COLUMN <col> CODEC(…)` / `COMMENT COLUMN <col> '…'` |
| Any other column type change | commented: `-- UNSAFE (<reason>): ALTER TABLE … MODIFY COLUMN …;` |
| Column only on left | commented: `-- DROP (only on left): ALTER TABLE … DROP COLUMN …;` |
| Changed MV or view | commented pair `-- UNSAFE (inserts are not captured while the view is missing): DROP VIEW …; CREATE …;` |
| Engine, `ORDER BY`, `PRIMARY KEY`, `PARTITION BY`, `SAMPLE BY` change | a `-- MANUAL` block: create `<t>_new`, `INSERT INTO <t>_new SELECT * FROM <t>`, `EXCHANGE TABLES <t> AND <t>_new`, all commented |
| `TTL` change | commented `-- UNSAFE (MODIFY TTL can rewrite every part): ALTER TABLE … MODIFY TTL …;` |
| Table setting change | commented `-- REVIEW: ALTER TABLE … MODIFY SETTING k = v;` |
| Object only on left | commented: `-- DROP (only on left): DROP TABLE <t>;` |
| Expected difference (WB-039 annotation) | nothing; listed in the header as "ignored as expected" |

**Never DROP by default**: every `DROP` and destructive `ALTER` is commented out. There is no option that emits an
uncommented drop.

**Safe type changes** (allow-list, everything else is UNSAFE): widening integers of the same signedness
(`UInt8 → UInt16 → … → UInt256`, likewise `Int*`), `UIntN → IntM` with `M > N`, `Float32 → Float64`,
`String ↔ LowCardinality(String)`, `T → LowCardinality(T)` for `T` a string or number type, `T → Nullable(T)`,
`Enum8/16` where every left name keeps its value and the right only adds names. Renamed columns are not detected:
they appear as an add plus a commented drop, and the header says to check for renames.

**Order** (Kahn topological sort over dependencies from `wb_lineage::sql::refs` and engine arguments; ties by
section, then name):
1. Database. 2. Plain tables (MergeTree family, Memory, Null, external engines). 3. Column changes on existing
tables. 4. Tables that point at others: `Distributed` after its local table, `Buffer` after its destination, `Merge`
after its members. 5. Dictionaries after their source tables. 6. Materialized views after their `TO` target, their
`FROM` table and any dictionary they `dictGet`; refreshable views after their `DEPENDS ON` views. 7. Plain views. 8.
Commented UNSAFE, DROP and MANUAL blocks last. A dependency cycle among new objects emits them in name order under
`-- WARNING: dependency cycle, order may need editing`.

**Header**:

```sql
-- ClickHouse Workbench migration (generated, not run)
-- Runs on:  local default · database analytics   (LEFT)
-- Matches:  prod-eu · database analytics          (RIGHT, read only)
-- Compared: 2026-11-06T12:04:51Z · 41 objects · 6 differences · 11 expected differences ignored
-- Nothing in this file has been run. Review every statement, then run it yourself in the query tab.
-- Commented lines (UNSAFE, DROP, MANUAL, REVIEW) are deliberate. Renamed columns show as add + drop.
```

When LEFT is a remote with a cluster, the header adds "add `ON CLUSTER <name>` where needed"; the generator does not.

**Save and open.** Pressing Generate shows a preview `Dialog` (counts per section, first 40 lines) with "Save…" and
"Copy". Save opens `tx.save_file` with the suggested name `migrate-<left>-to-match-<right>-<YYYYMMDD-HHMM>.sql` in
the active project directory (home if none). After a successful save the app opens a query tab (WB-025) bound to the
LEFT `TargetId` with the file's text and path, cursor at line 1, and runs nothing. If LEFT is tagged `prod`, the tab
opens in its read-only state (WB-049) with the red frame, and the person must unlock it to run anything. Cancel in
the save dialog writes nothing and opens nothing. Copy puts the script on the clipboard and opens nothing.

## Data and commands

No SQL is executed and no chctl command is run by this feature. Inputs are WB-039's `Comparison` (normalized DDL,
`SideInventory.columns`). Public surface (`features/migration/generate.rs`, types in `types.rs`, pure):

```rust
pub struct MigrationOptions { pub if_not_exists: bool /* true */, pub left_label: String, pub right_label: String,
                              pub left_cluster: Option<String> }
pub enum Section { Database, Tables, Columns, Wrappers, Dictionaries, MaterializedViews, Views, Commented }
pub enum Disposition { Run, Unsafe(String), Drop, Manual, Review }
pub struct Planned { pub section: Section, pub object: String, pub disposition: Disposition, pub sql: String }
pub struct Migration { pub header: String, pub planned: Vec<Planned>, pub ignored_expected: usize }
impl Migration { pub fn to_sql(&self) -> String; pub fn counts(&self) -> BTreeMap<Section, usize>; }
pub fn generate(c: &Comparison, opts: &MigrationOptions, now: SystemTime) -> Migration; // no chrono in the workspace
pub fn is_safe_type_change(from: &str, to: &str) -> bool;
```

`generate` is deterministic for a given `now`; every non-`Run` statement is rendered with `-- ` on each line.

## UI

Preview dialog: `Dialog`, `Badge` per section count, mono preview (`rune_kit::syntax` SQL spans), `Button` "Save…",
"Copy", "Cancel". Element keys: `compare/generate`, `migration/preview`, `migration/preview/counts`,
`migration/save`, `migration/copy`, `migration/cancel`. Scenes: `migration-preview`,
`migration-preview-nothing` ("Left already matches right"), `migration-query-tab` (opened tab, local left),
`migration-query-tab-prod` (prod left, locked).

## Acceptance criteria

- [ ] `generate` on `fixtures/compare/` (WB-039's local-vs-cloud pair, swapped so the local side is RIGHT) equals the
      golden file `fixtures/compare/migrations/cloud-left.sql`; unit test.
- [ ] Ordering: in every golden file each MV comes after its target, its `FROM` table and its dictionaries; a dictionary
      after its source; `Distributed` after its local table; unit test walking `planned`.
- [ ] No line of any generated script starts with `DROP` or contains `DROP COLUMN` outside a comment; unit test over
      all fixtures plus a proptest over random comparisons.
- [ ] `is_safe_type_change` matches a table of 40 pairs (safe list above and its negatives); unit test.
- [ ] Generating, saving (`FileDialogs::scripted` save path) and opening produces a query tab whose target is the LEFT
      `TargetId` and whose text equals the file; `FakeClickHouse` (WB-024) records zero requests while generating,
      previewing and saving, and after the tab opens only that tab's own tagged read-only schema-pane reads (WB-029);
      `rune::Runtime` test.
- [ ] Cancelling the save dialog writes no file and opens no tab; `rune::Runtime` test.
- [ ] A prod LEFT opens the tab locked read-only; `--tree` assertion on `migration-query-tab-prod`.
- [ ] `#[ignore]` integration test: apply `cloud-left.sql`'s uncommented statements with `clickhouse local` (binary
      path from `clickhousectl local which --json`) on top of the left seed, then WB-039 `compare` against the right
      fixture reports only commented items; recorded in Log when run.
- [ ] Scenes reviewed as `--snap` PNGs.

## Out of scope

Running migrations, migration history or versioning tools, data backfills (left as comments), users, roles and grants,
`ON CLUSTER` rewriting, Postgres.

## Files

`workbench/crates/wb-app/src/features/migration/` (`mod.rs`, `generate.rs`, `types.rs`, `preview.rs`, `scenes.rs`),
`workbench/fixtures/compare/migrations/`. Registration points: `features/mod.rs`, `actions.rs`
(`compare.generate-migration`), `scenes.rs`. Calls WB-025's "open a query tab on a target with this text" entry point (the one WB-044's
`OpenQueryTab` action uses), passing the file path; if it lacks a path argument, note it to the orchestrator
rather than adding one here.

## Notes

- Direction is [D-14](../design/04-decisions.md#d-14--migration-direction): the script changes the LEFT target to
  match the RIGHT and opens on the left target only; to promote local schema to prod, Swap so prod is on the left.
- The safe list is conservative on purpose; ClickHouse accepts many more `MODIFY COLUMN` conversions, but some rewrite
  every part or fail midway on bad values. Extend it from real cases, one test each.

## Log

- 2026-11-07 — merged. `features/migration`: makes LEFT match RIGHT from a WB-039 comparison. Dependency-ordered
  creates, safe column changes live, everything else (unsafe types, drops, ORDER BY/engine as a copy-and-swap recipe,
  TTL, settings, MV backfill) commented; key-column type changes always UNSAFE. Preview dialog (Copy, Save…), then a
  query tab on LEFT with the file, nothing run; prod LEFT opens locked (WB-049). Goldens, no-live-DROP check, proptest.
  Doc drift: `SystemTime` (no chrono), zero-request criterion reworded. Passed round 1.
  Post-merge fix: the migration query-tab scenes prime the Schema pane (FU-12 test).
