# WB-038 — Throughput and errors on lineage edges

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M3 | wb-lineage, wb-app | M | WB-035 | WB-051 |

## Summary

A "Metrics" toggle on the Lineage tab that labels edges with rows/s over a window (5 min / 15 min / 1 h) from
`system.part_log`, `system.query_views_log`, `system.kafka_consumers` and the S3Queue / AzureQueue tables, marks
edges and nodes with errors, and shows refresh cadence on refreshable MVs. Each missing log degrades to a legend
chip that says how to turn it on, never to an error.

## Why

Vision item 5 ("click an edge to see its throughput and errors") and the M3 demo ("Kafka → MV → target graph with
rows/s"). An MV that silently stopped writing is the most common pipeline failure, and the graph is where it shows.

## User stories

- As an operator, I turn on Metrics and see 12k/s into `events_in` but 0/s out of `mv_geo`, red with 418 errors,
  and read the exception in the inspector.
- As a builder, I see `rmv_daily · every 1h · last 2.1 s · next 13:00` on the card.
- As a local user without `query_views_log`, I see which edges have no data and why.

## Behaviour

**When it runs.** Off by default per tab; the toggle (`M` on the tab, a feature key: the action registry refuses
unmodified chords, so the palette action `lineage.metrics.toggle` has no shortcut) state persists per tab (WB-007 workspace state). While on
and the tab is visible: a probe once per target per session, then the metric queries every 15 s (window ≥ 15 min)
or 5 s (5 min window); paused when hidden; an idle Cloud service is not queried (the legend says "idle"). Queries
go through WB-024 with `readonly = true`, tagged `lineage-metrics` (the leading `/* chwb:lineage-metrics */`
marker) and, where `Caps.settings`, `log_comment = 'chwb:lineage-metrics'`. On Cloud each `system.<log>`
below is read as `clusterAllReplicas('default', system.<log>)`.

**What each edge shows** (pure function `wb_lineage::overlay`, inputs: the `Graph`, the latest `MetricRows`, the
previous `MetricRows` for counter deltas):

| Edge / node | Value | Basis |
| --- | --- | --- |
| `Triggers` table → MV | MV's `read_rows / window` (rows pushed into the MV; correct for Null and Kafka sources, which have no parts) | `query_views_log` |
| `WritesTo` MV → target | MV's `written_rows / window`, errors, p95 duration | `query_views_log` |
| `WritesTo` RMV → target | `written_rows` of the last refresh ("12k/refresh"), not a rate | `view_refreshes` |
| `Consumes` endpoint → Kafka table | Δ`num_messages_read` / Δt summed over the table's consumers; first sample shows "—"; errors are the exceptions the consumers hold | `kafka_consumers` |
| `Consumes` endpoint → S3Queue / AzureQueue | files and `rows_processed` with `processing_end_time` in the window; failed files as errors | `s3queue_metadata_cache` / `azure_queue_metadata_cache` |
| `Ingests` pipe → table, and any edge into a table with no better basis | destination's NewPart `rows / window` | `part_log` |
| Table / MV node badge | errors only; NewPart rows/s and last insert time stay in the overlay for the edges and the inspector (rates live in edge chips, FU-10; inner-table rows go to the owning MV) | `part_log` |
| Refreshable MV node | `every <schedule> · last <last_success_duration_ms> · next <next_refresh_time>`, status, exception | `view_refreshes` (already fetched by WB-035; refreshed with metrics) |
| Dictionary node | last update, loading duration, `last_exception` | `system.dictionaries` (its own read: WB-035's rows lack `loading_start_time` and `loading_duration`) |

Reference edges (`Reads`, `Lookup`, `LoadsFrom`, `DependsOn`, `Unions`, `InnerStorage`) carry no rows: no metrics,
no label chip. On a card the refresh line is split to fit: `every 1 h · next 13:00` as its own second line (cut at the
end, never in the middle) and `last 2.1 s` beside the name; a dictionary shows `load 5 ms` there (FU-10).

Labels: `12.3k/s`, `210/s`, `<1/s`, `0/s`, `—` (no basis). Edge width grows with `log10(rows/s)` from 1.5 to 5 pt.
An edge with errors > 0 draws in the danger colour with a count chip; selecting it (label chip press) puts the
basis, window, rows, bytes, p95, error count and the latest exception (first 2 000 characters, mono) in the
inspector. Exception text stays in the UI: it can contain data values, so it is not exported to the context bridge
summary.

**Absence.** The probe decides which bases exist. Missing ones turn into legend chips and those edges show `—`:
`part_log off` (enable `<part_log>`), `query_views_log off` (`<query_views_log>` in config and the
`log_query_views` setting, default 1, both needed), `no Kafka tables`, `S3Queue metadata unavailable`. For local
servers the chip's help names `clickhousectl local clickhouse configs` and the snippet to add. A query failing at
runtime (permissions, `UNKNOWN_TABLE`) marks that basis unavailable for the session and logs it in the command
log, without a toast per poll.

## Data and commands

Probe:

```sql
SELECT name FROM system.tables WHERE database = 'system' AND name IN
  ('part_log', 'query_views_log', 'kafka_consumers', 's3queue_metadata_cache', 's3_queue_settings',
   'azure_queue_metadata_cache', 'azure_queue_settings');
SELECT value FROM system.settings WHERE name = 'log_query_views';
```

Metrics (`{m}` = window in minutes, formatted by the app):

```sql
SELECT database, table, sum(rows) AS rows, sum(size_in_bytes) AS bytes, count() AS parts,
       countIf(error != 0) AS failed_parts, max(event_time) AS last_insert
FROM system.part_log
WHERE event_date >= toDate(now() - toIntervalMinute({m})) AND event_time >= now() - toIntervalMinute({m})
  AND event_type = 'NewPart'
GROUP BY database, table;

SELECT view_name, toString(view_type) AS view_type, view_target, count() AS runs,
       sum(read_rows) AS read_rows, sum(written_rows) AS written_rows, sum(written_bytes) AS written_bytes,
       quantile(0.95)(view_duration_ms) AS p95_ms,
       countIf(status IN ('ExceptionBeforeStart', 'ExceptionWhileProcessing')) AS errors,
       argMaxIf(exception, event_time, exception != '') AS last_exception, max(event_time) AS last_run
FROM system.query_views_log
WHERE event_date >= toDate(now() - toIntervalMinute({m})) AND event_time >= now() - toIntervalMinute({m})
GROUP BY view_name, view_type, view_target;

SELECT database, table, consumer_id, num_messages_read, num_commits, last_poll_time, last_commit_time,
       is_currently_used, length(exceptions.text) AS exception_count, exceptions.text[-1] AS last_exception
FROM system.kafka_consumers;

SELECT s.database, s.table, c.file_name, c.rows_processed, toString(c.status) AS status, c.processing_end_time, c.exception
FROM system.s3queue_metadata_cache AS c
INNER JOIN (SELECT DISTINCT database, table, value AS keeper_path FROM system.s3_queue_settings WHERE name = 'keeper_path') AS s
  ON c.zookeeper_path = s.keeper_path
WHERE c.processing_end_time >= now() - toIntervalMinute({m});   -- same shape for azure_queue_*

SELECT database, view, toString(status) AS status, last_success_duration_ms, written_rows,
       toString(next_refresh_time) AS next_refresh_time, exception
FROM system.view_refreshes;

SELECT database, name, toString(status) AS status, toString(loading_start_time) AS last_update,
       loading_duration, last_exception
FROM system.dictionaries;
```

Column names checked against `system.columns` on 26.9 for `kafka_consumers`, `view_refreshes`,
`s3queue_metadata_cache`, `s3_queue_settings` and `azure_queue_metadata_cache`; `part_log` and `query_views_log` are
created on first flush, so the capture step below confirms them with `DESCRIBE`.

```rust
pub struct MetricRows { pub window_secs: u32, pub sampled_at_ms: i64, pub available: Availability,
    pub parts: Vec<PartLogRow>, pub views: Vec<ViewLogRow>, pub kafka: Vec<KafkaConsumerRow>,
    pub queues: Vec<QueueFileRow>, pub refreshes: Vec<RefreshMetricRow>, pub dictionaries: Vec<DictionaryMetricRow> } // all #[derive(Deserialize)]
pub struct Availability { pub part_log: bool, pub query_views_log: bool, pub kafka_consumers: bool, pub s3queue: bool, pub azure_queue: bool }
pub enum MetricBasis { ViewsLog, PartLog, KafkaDelta, QueueFiles, Refresh, Unavailable }
pub struct EdgeMetrics { pub rows_per_sec: Option<f64>, pub rows_per_refresh: Option<u64>, pub bytes_per_sec: Option<f64>,
    pub files: Option<u64> /* queue files */, pub errors: u64, pub p95_ms: Option<f64>, pub last_exception: Option<String>, pub basis: MetricBasis }
pub struct NodeMetrics { pub inserted_rows_per_sec: Option<f64>, pub last_insert: Option<String>,
    pub refresh: Option<RefreshBadge>, pub dictionary: Option<DictionaryBadge>, pub errors: u64 }
pub struct Overlay { pub edges: BTreeMap<EdgeId, EdgeMetrics>, pub nodes: BTreeMap<NodeId, NodeMetrics>, pub available: Availability }
pub fn overlay(graph: &Graph, now: &MetricRows, previous: Option<&MetricRows>) -> Overlay;
pub fn format_rate(rows_per_sec: Option<f64>) -> String;
```

`view_name` and `view_target` are `db.name` strings; map them to `NodeId` with WB-034's id rules, and inner-table
names to their MV (`overlay::attribute_inner(rows, &inputs.tables)`, which the app runs first, since
`.inner_id.<uuid>` needs the MV's uuid). A counter that goes backwards (server restart) gives no rate for that sample.

## UI

Header additions on the Lineage tab: `Metrics` toggle (`lineage/metrics`), window `Select` (`lineage/metrics/window`),
legend row (`lineage/metrics/legend`, chips `lineage/metrics/legend/<basis>`). Edge label chips
`lineage/edge-label/<EdgeId>` at `EdgeRoute::label_at`, drawn in the world so they pan with the camera; node badges
inside cards. Label text uses `TextStyle::features("'tnum' 1")` so numbers don't jitter. Inspector section
`inspector/lineage/edge`. Scenes: `lineage-metrics` (seed with traffic), `lineage-metrics-errors`
(failing MV), `lineage-metrics-logs-off` (no part_log, no query_views_log), `lineage-metrics-kafka` (two samples).

## Acceptance criteria

- [ ] `overlay` on `fixtures/lineage/metrics/seed-traffic.json` gives the expected label for every edge (snapshot of
      `EdgeId → format_rate` lines); unit test.
- [ ] `Triggers` from the Null table `raw.events_in` gets a rate from `query_views_log` although `part_log` has no rows
      for it; unit test.
- [ ] Kafka: first sample "—", second sample Δmessages/Δt; a decreasing counter gives "—"; unit test on two-sample fixture.
- [ ] An MV with `errors > 0` yields an `EdgeMetrics` with the count and the latest exception, and the edge draws in the
      danger colour; unit test + `--tree` assertion on `lineage-metrics-errors`.
- [ ] With `Availability` all false, every edge shows "—", the legend shows the chips, and no error toast appears;
      `rune::Runtime` test on `lineage-metrics-logs-off`.
- [ ] Polling stops when the tab is hidden and resumes on show; `rune::Runtime` test counting `FakeClickHouse` requests.
- [ ] Every metric query uses `clusterAllReplicas('default', …)` for Cloud targets and plain tables otherwise; unit test.
- [ ] Scenes reviewed as `--snap` PNGs: labels legible at zoom 1 and hidden below zoom 0.3 (labels fade, edges stay;
      FU-10 lowered it from 0.5 and grows the chips up to 1.3× as the camera zooms out, so a graph fitted whole with
      metrics on still reads its rates).

## Out of scope

Historical charts per edge (WB-032 could draw one later), alerting, Cloud ClickPipes metrics from Prometheus
(`cloud service prometheus`), and column-level metrics.

## Files

`workbench/crates/wb-lineage/src/overlay.rs` (+ `tests/overlay.rs`), `workbench/fixtures/lineage/metrics/`,
`workbench/crates/wb-app/src/features/lineage/metrics.rs` and `metrics_view.rs`. Registration points:
`actions.rs` (`lineage.metrics.toggle` M), `scenes.rs`.

## Notes

- Capture: on the WB-034 seed server, run `INSERT INTO raw.events_in SELECT now() - number, number % 1000,
  ['DE', 'FR', 'US'][number % 3 + 1], '' FROM numbers(100000)` three times with `materialized_views_ignore_errors = 1`
  (the seed's `mart.mv_orphan` has a dropped target, so a plain insert fails with `UNKNOWN_TABLE`), then `SYSTEM FLUSH LOGS`, then the
  queries above as `FORMAT JSONEachRow` into `seed-traffic.json`. The failing-MV fixture comes from an MV whose
  select divides by a zero column (`intDiv(1, user_id - user_id)`), inserted into with
  `materialized_views_ignore_errors = 1` so the insert still lands.
- The real source reaches WB-024-b through WB-035's `QueryLineageSource`; the overlay function and scenes work on
  fixtures without it.
- All metric SQL parses and runs on 26.9 (`clickhouse local`, empty tables). Confirm on a server with an S3Queue table
  that `system.s3_queue_settings` names the setting `keeper_path` (it may carry the `s3queue_` prefix on older
  versions). `system.s3queue_log` exists only with `s3queue_enable_logging_to_s3queue_log`; the metadata cache is
  used because it needs no setting.
- Cloud ClickPipes errors live in `system.clickpipes_log` (named in `cloud clickpipe --help`). Check its columns on a
  live service and add it as a basis for `Ingests` edges in a follow-up.

## Log


- 2026-11-07 — merged. Landed: `wb-lineage/overlay.rs` (pure overlay, inner-table attribution, formatting) and
  `features/lineage/metrics*.rs` (polling only while the tab is in front, never on an idle Cloud service; readonly
  tagged reads; clusterAllReplicas on Cloud; edge chips, card badges, edge inspector; five scenes). Fixtures captured
  on a scratch 26.9 server, since removed. Drift fixed in the issue: `M` handled in on_key; reference edges get no
  metrics; dictionaries need their own read. Left: refreshable-MV cadence line truncates on narrow cards;
  `s3_queue_settings.keeper_path` unconfirmed; ClickPipes basis is a follow-up. Passed round 1.
