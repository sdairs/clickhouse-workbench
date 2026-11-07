# WB-031 — EXPLAIN views and finished-query stats

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M2 | wb-query, wb-app | M | WB-024-b, WB-026 | WB-051 |

## Summary

Two results-area panes for a statement: **Explain** (Plan as an indented tree, Pipeline, Indexes showing parts
and granules skipped per index, Estimate) and **Stats** (what the server recorded for the finished query in
`system.query_log`, looked up by `query_id`: rows and bytes read, memory, duration and ProfileEvents), with
honest handling of the query log's flush delay.

## Why

Builder persona ([00-vision.md](../design/00-vision.md) item 3, "EXPLAIN views"; vision "why" item 3): ClickHouse
performance is about granules skipped by the primary key and skip indexes, and a generic IDE shows none of it.
Operators want the server's own numbers, not the client's estimate.

## User stories

- As a Builder, I open Explain → Indexes and see the primary key cut 77 granules to 3 and the bloom filter to 0.
- As a Builder, after a slow query I open Stats and see 1.2 GiB read, 3.1 GiB peak memory and the top ProfileEvents.
- As an Operator on a Cloud service, Stats tells me it is waiting for the log flush rather than showing nothing.

## Behaviour

- **Panes.** Registered in WB-026's `features/results/panes.rs`: `explain` (available when the entry's
  `kind` is `Select`, or `Insert` with a `SELECT`, i.e. statements `EXPLAIN` accepts) and `stats` (available when
  the entry has a `query_id` and finished, failed after start, or was cancelled). Opening a pane runs its queries
  for that entry once; results are kept with the entry until the next run. A "Re-run" button repeats them.
- **Explain sub-views** (`SegmentedControl`: Plan · Pipeline · Indexes · Estimate), each a sessionless request
  `QueryRequest::internal` with the statement text prefixed by the EXPLAIN clause (offsets of errors are shifted
  back by the prefix length before display):

  | View | SQL | Rendering |
  | --- | --- | --- |
  | Plan | `EXPLAIN PLAN json = 1, actions = 1, indexes = 1, description = 1 <stmt>` | `rune_kit::Tree` of `Plan`/`Plans` nodes: label `Node Type`, detail `Description`; expanding a node shows `Expression.Inputs` and the action list (`Result Name : Result Type`) as child rows; `ReadFromMergeTree` nodes show a granules badge (`3 / 77`). Expanded to depth 3 by default. |
  | Pipeline | `EXPLAIN PIPELINE <stmt>` | the text rows parsed by indentation into a `Tree`: `(Step)` lines are plan steps (bold), others processors with `× N` parallelism and `A → B` port counts as badges |
  | Indexes | from the Plan JSON (no extra query) | a `rune_kit::Table`: table, index `Type` (`MinMax`/`Min-Max`, `Partition`, `PrimaryKey`, `Skip` with `Name` and `Description`), keys, condition, parts `Selected/Initial`, granules `Selected/Initial`, a bar of the share skipped, plus `Search Algorithm` when present. One row per index per `ReadFromMergeTree`, in plan order. "No MergeTree reads" when empty. |
  | Estimate | `EXPLAIN ESTIMATE <stmt>` | a table of `database, table, parts, rows, marks` |

  EXPLAIN output arrives as rows of one `explain` String column; rows are joined with `\n` before parsing.
  The JSON key `Min-Max` (26.9) vs `MinMax` (older) and missing keys are tolerated. EXPLAIN errors show in the pane
  with the error mark mapped into the editor like a run error. `EXPLAIN` runs with the tab's `readonly` policy.
  Plain-text `EXPLAIN PLAN` is never parsed: its layout changed between 24.10 (indented) and 26.9 (tree glyphs and
  an `Output:` header, checked); only `json = 1` is stable.
- **Stats lookup** (after the entry finishes; never for `ChctlQueryApi` runs except as below):
  ```sql
  SELECT type, event_time_microseconds, query_duration_ms, read_rows, read_bytes, written_rows, written_bytes,
         result_rows, result_bytes, memory_usage, exception_code, exception, query_kind, databases, tables,
         used_functions, ProfileEvents, Settings /*, peak_threads_usage when present */
  FROM system.query_log
  WHERE event_date >= toDate({started:DateTime}) - 1 AND event_time >= {started:DateTime} - INTERVAL 1 MINUTE
    AND query_id = {qid:String} AND type IN ('QueryFinish', 'ExceptionWhileProcessing', 'ExceptionBeforeStart')
  ORDER BY event_time_microseconds DESC LIMIT 1
  ```
  Cloud targets read `clusterAllReplicas(default, system.query_log)` (the query may have run on another replica).
  The time predicates let the server prune `query_log`'s `event_date` partitions.
- **No query log.** A server without a `query_log` section in its config has no `system.query_log` table (code 60):
  clickhousectl 0.5.1's own local servers are like that (checked on 24.10 and 26.9). Stats says "This server keeps no
  query log" rather than an error. `SYSTEM FLUSH LOGS` still succeeds there.
- **Flush delay.** `system.query_log` is written by a background flush (`flush_interval_milliseconds`, 7 500 ms by
  default), so the row is usually absent right after the query. Policy:
  - **Local targets** (`TargetId::LocalClickHouse`) and not `prod`-tagged: run `SYSTEM FLUSH LOGS` once, then look up.
  - **Everything else** (Cloud, Remote, any `prod` target): never flush (needs the `SYSTEM FLUSH LOGS`
    privilege and forces writes on a shared server). Poll: 1 s after finishing, then 2 s, 4 s, 8 s (≈ 15 s total),
    with "Waiting for the server's query log (written every few seconds)…" and a spinner.
  - Not found after the schedule: "Not in query_log yet" + Retry. If `SELECT value FROM system.settings WHERE name =
    'log_queries'` is `0`, say "This server does not log queries (log_queries = 0)" and stop.
  - `ChctlQueryApi` runs have no ClickHouse `query_id`; Stats offers "Find by text" which looks up the newest
    `QueryFinish` with `user = currentUser()`, `normalized_query_hash = normalizedQueryHash({sql:String})` and
    `event_time` within the run's window, labelled "matched by query text".
- **Stats pane.** Header facts: outcome (`QueryFinish` ✓ / exception code), duration, read rows/bytes, written
  rows/bytes, result rows/bytes, peak memory, threads. Tables and functions used (chips). ProfileEvents: a
  `rune_kit::Table` (name, value, description from `SELECT name, description FROM system.events`, cached per
  server version), sorted by value, with a pinned group shown first when present: `SelectedParts`,
  `SelectedRanges`, `SelectedMarks`, `SelectedRows`, `SelectedBytes`, `ReadCompressedBytes`, `OSReadBytes`,
  `MarkCacheHits`, `MarkCacheMisses`, `RealTimeMicroseconds`, `UserTimeMicroseconds`, `SystemTimeMicroseconds`,
  `NetworkSendBytes`. Descriptions come with `system_events_show_zero_values = 1` (else `system.events` lists only
  events that already happened on the server). Byte-valued events (`…Bytes`) and time (`…Microseconds`) format with units. Changed
  `Settings` listed under a collapsible. When the lookup lands, WB-027's final line switches to these values (drops `~`).

## Data and commands

SQL as above, plus `SYSTEM FLUSH LOGS` (local only), `SELECT name, description FROM system.events`, and the
`log_queries` probe. Column presence (`peak_threads_usage`) is probed once via `system.columns`.

```rust
// wb-query/src/explain.rs
pub struct PlanNode { pub node_type: String, pub description: Option<String>, pub inputs: Vec<(String, String)>,
    pub actions: Vec<String>, pub indexes: Vec<IndexUse>, pub children: Vec<PlanNode>, pub extra: serde_json::Map<String, serde_json::Value> }
pub struct IndexUse { pub kind: String, pub name: Option<String>, pub description: Option<String>, pub keys: Vec<String>,
    pub condition: Option<String>, pub parts: (u64, u64), pub granules: (u64, u64), pub search: Option<String>,
    pub table: Option<String> }
pub fn parse_plan_json(text: &str) -> Result<Vec<PlanNode>, ExplainError>;
pub fn indexes(plan: &[PlanNode]) -> Vec<IndexUse>;          // plan order, table from Description
pub struct PipeNode { pub label: String, pub is_step: bool, pub parallel: Option<u32>, pub ports: Option<(u32, u32)>, pub children: Vec<PipeNode> }
pub fn parse_pipeline(text: &str) -> Vec<PipeNode>;
pub fn explain_sql(kind: ExplainKind, stmt: &str) -> (String, usize /* prefix bytes */);
// wb-query/src/query_log.rs
pub struct QueryLogRow { pub kind: String, pub duration_ms: u64, pub read_rows: u64, pub read_bytes: u64,
    pub written_rows: u64, pub written_bytes: u64, pub result_rows: u64, pub result_bytes: u64, pub memory: u64,
    pub exception_code: i32, pub exception: String, pub tables: Vec<String>, pub functions: Vec<String>,
    pub profile_events: Vec<(String, u64)>, pub settings: Vec<(String, String)>, pub peak_threads: Option<u64> }
pub enum FlushPolicy { FlushFirst, PollOnly }
pub fn flush_policy(target: &TargetId, env: Option<&EnvTag>) -> FlushPolicy; // untagged allowed
pub async fn lookup(t: &dyn QueryTransport, qid: &str, started: SystemTime, cluster: bool,
    policy: FlushPolicy, on_wait: impl Fn(Duration)) -> Result<Option<QueryLogRow>, QueryError>;
```

## UI

```
 Results  Messages  Chart  Stats  (Explain)
 [Plan] Pipeline  Indexes  Estimate                                                        Re-run
 ▾ Expression  (Project names + Projection)
   ▾ Aggregating
     ▾ Expression  Before GROUP BY
       ▸ ReadFromMergeTree  default.t                                                     3 / 77 granules
 ────────────────────────────────────────────────────────────────────────────────────────────────────────
 Indexes:  Type        Keys          Condition                Parts   Granules   skipped
           Min-Max     d             (d in [20485, +Inf))     2/3     37/77      ███████░ 52%
           PrimaryKey  k             (k in (-Inf, 299])       2/2     3/37       █████████ 92%
           Skip iv     bloom_filter  —                        0/2     0/3        ██████████ 100%
```

Keys: `explain/pane`, `explain/view` (a `SegmentedControl`, so its segments are `explain/view/segment<0-3>` in
Plan · Pipeline · Indexes · Estimate order), `explain/plan-tree`,
`explain/pipeline-tree`, `explain/indexes`, `explain/estimate`, `explain/rerun`, `explain/stats`,
`explain/stats/waiting`, `explain/stats/events`, `explain/stats/retry`. Scenes: `explain-plan`,
`explain-indexes`, `explain-pipeline`, `explain-estimate`, `explain-error`, `stats-done`, `stats-waiting`,
`stats-not-logged`, `stats-matched-by-text` (plus `explain-loading`, `stats-not-found`, `stats-no-query-log`).

At 1280 × 800 with the schema pane and inspector open the query column is about 410 points wide, so the Plan view
sums the index analysis up in one line under the tree ("Granules kept: Min-Max 37/77 · …") instead of the table
the wireframe shows, the Indexes table merges parts and granules into one column, shows the table column only for
plans reading several tables (else a caption) and puts `Search Algorithm` in the caption. The tree also opens every
step on the way to a table read, so the granules badge (the read's own `Granules` over the first index's initial
count) is visible. Rune's tree rows have one font, so pipeline steps keep their parentheses in strong ink rather
than bold.

## Acceptance criteria

- [ ] Unit: `parse_plan_json` on `fixtures/http/26.9/explain-plan-indexes.json` (the MergeTree example with Min-Max,
      Partition, PrimaryKey and Skip) yields the nesting and `indexes()` returns four rows with
      parts/granules (2,3)(37,77), (2,2)(37,37), (2,2)(3,37), (0,2)(0,3); a 24.10 fixture with `MinMax` parses too.
- [ ] Unit: `parse_pipeline` on the 24.10 and 26.9 `numbers_mt` outputs gives steps, `× 4` and `4 → 1`.
- [ ] Unit: `explain_sql` prefixes correctly and an error at byte n of the EXPLAIN text maps to byte n − prefix.
- [ ] Unit: `flush_policy` is `FlushFirst` only for a local, non-prod target.
- [ ] Integration (`FakeClickHouse`): a local lookup sends `SYSTEM FLUSH LOGS` then the select; a Cloud lookup never
      sends `SYSTEM FLUSH LOGS`, uses `clusterAllReplicas`, and retries on the 1/2/4/8 s schedule (virtual time).
- [ ] `rune::Runtime` test: opening Explain on a finished SELECT issues one EXPLAIN request; switching to Indexes
      issues none; Re-run issues it again.
- [ ] `--tree` assertion on `stats-waiting`: `explain/stats/waiting` present; on `stats-done`: the pinned
      ProfileEvents appear first in `explain/stats/events`.
- [ ] `--snap` reviewed: every scene.

## Out of scope

`EXPLAIN AST`/`SYNTAX`/`QUERY TREE` (one-liners to add later), `EXPLAIN PIPELINE graph = 1` rendering, flame graphs
from `system.trace_log`, historical query analysis across many queries (WB-037's Connections).

## Files

- Owns `wb-query/src/{explain,query_log}.rs`, `wb-query/tests/{explain,query_log}.rs`,
  `wb-app/src/features/explain/{mod,plan,pipeline,indexes,estimate,stats,scenes,tests}.rs` (`chwb` is a binary crate,
  so the `rune::Runtime` tests live beside the feature), `wb-app/tests/explain.rs`,
  `fixtures/http/*/explain-*.json`, `fixtures/http/*/query-log-*.json` (new; `handwritten/query-log-missing.json`
  holds bodies captured from a local server without `query_log`).
- `wb-query/src/lib.rs`: two `pub mod` lines (`explain`, `query_log`).
- Registration points: `features/mod.rs`, `features/results/panes.rs` (two lines: `explain`, `stats`; owned by
  WB-026), `scenes.rs`, `actions.rs` (`explain.open`, `explain.rerun`), `state.rs` (one field, only if the feature
  keeps state outside the query tab).

## Notes

- The parsers live in `wb-query` so they are unit-testable without UI. Depends on WB-024 transitively through
  WB-026; it also reads WB-029's `Tree` usage patterns but not its code.
- `description = 1` is the default for `EXPLAIN PLAN`; it is spelled out so a server default change cannot drop it.
- `SYSTEM FLUSH LOGS` on a local server is safe (single-user, ours); the prohibition elsewhere follows D-12's
  "nothing writes to prod as a side effect".
- Cloud `clusterAllReplicas(default, …)` is a live-checklist item, as in WB-027.
- The plan fixture's table sets `auto_statistics_types = ''`: with 26.x's default automatic statistics the plan
  gains a `Statistics` index row (which here pruned every part before the primary key ran). The parser keeps any
  `Type` it sees, so a `Statistics` row shows as one more index.

## Log


- 2026-11-07 — merged. Landed: `features/explain/` — EXPLAIN views (plan, pipeline, estimate, indexes) and
  finished-query stats from `query_log` in the results panes, on FakeClickHouse. Verifier round 1: estimate's Marks
  column and indexes' Skipped labels fit inside their borders at 1280×800 (`--tree` tests), stats Retry keeps its
  natural width, the pipeline scene shows its own SQL. Also fixed a temp-file race in `tests/explain.rs`. Passed
  round 2.
