# WB-032 — Export results and quick charts

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M2 | wb-query, wb-app | M | WB-024-b, WB-026 | WB-051 |

## Summary

**Export** writes the full result of a statement to a file the user picks (CSV, TSV, JSON lines, Parquet) by
re-running it server-side with that `FORMAT` and streaming the bytes to disk, never from the capped grid. It
runs as a job with progress and cancel. **Quick charts** draw a line, bar or area chart of the loaded rows in a
Chart pane, with axes picked automatically, drawn from Rune primitives (Rune has no chart component).

## Why

Analyst persona ([00-vision.md](../design/00-vision.md) item 3: "export, quick charts"). The grid holds at most
the row cap, so exporting from it would silently drop data; and a glance at a time series answers more than
24 rows of numbers.

## User stories

- As an Analyst, I export a 40 M-row result to Parquet; the app streams it to disk with progress and I can cancel.
- As a Builder, I run `SELECT toStartOfHour(ts) h, count() FROM events GROUP BY h ORDER BY h` and the Chart pane
  shows a line over time without configuring anything.
- As an Analyst, I switch to bars, pick two Y columns, and hover to read exact values.

## Behaviour

### Export

- **Entry points**: results toolbar "Export ▾" (formats), the row-cap notice's Export (WB-026), the Table page's
  Data tab (WB-033, exports its generated SELECT), palette action `export.results`.
- **Source**: the executed text of the active result entry (WB-026 keeps it with the entry), with the tab's target,
  database, `readonly` policy and query parameters. Disabled with a tooltip when the statement does not return
  rows, has its own `FORMAT` clause ("Remove the FORMAT clause to export"), or was an `INSERT … FORMAT` with data.
- **Formats**:

  | Menu | Wire format | Ext. | Routes |
  | --- | --- | --- | --- |
  | CSV | `CSVWithNames` | `.csv` | HTTP, Query API |
  | TSV | `TabSeparatedWithNames` | `.tsv` | HTTP, Query API |
  | JSON lines | `JSONEachRow` | `.jsonl` | HTTP, Query API |
  | Parquet | `Parquet` | `.parquet` | HTTP only ("Parquet export needs a direct connection; add the service password"), since the Query API guidance is to use a native client for binary formats |

- **Flow**: choosing a format opens `tx.save_file(FileDialogOptions { title: "Export results", directory: the
  project dir, file_name: Some("<tab-title>-<YYYYMMDD-HHMMSS>.<ext>"), .. }.filter(<name>, &[<ext>]), cb)`.
  Cancelled dialog → nothing. Then a job "Export <file name>" starts (app-side, in the dock's **Exports** tab with
  WB-010's status glyphs and toasts: WB-010's `JobRunner` only runs chctl steps): a fresh `QueryRequest` with
  `format: Format::Raw(<wire>)`, `max_rows: 0` (no cap), sessionless (the tab's session may be busy; `SET`s
  recorded in the session are replayed as `settings` where they are plain `SET k = v`), new `query_id`.
  Bytes go to `<path>.part` through a 1 MiB buffered writer on a worker; on success fsync and rename to `<path>`;
  on failure or cancel the `.part` file is removed. An existing target file was already confirmed by the OS
  dialog's overwrite prompt.
- **Mid-stream errors in raw bytes.** `RawSink` holds back the last 64 KiB until the stream ends. If the response
  has `X-ClickHouse-Exception-Tag`, the tagged block is cut off and raised; else a trailing block that starts at a
  line beginning with `Code: <n>. DB::Exception:` and parses with WB-024's `parse_exception` is cut off and raised.
  Either way the job fails with the server error and the partial file is deleted. (Data that legitimately ends with
  such a line is the accepted false positive; the job says "server reported an error at the end of the stream".)
- **Progress and cancel**: the job shows bytes written, elapsed, and rows read when in-band progress or polling
  is available (WB-027's `RunStats`), else bytes only. Cancel in the Exports tab → WB-027's cancel path
  (`KILL QUERY` on HTTP; kill the child on the Query API, with its "may still complete" note, which for a
  read-only SELECT is harmless). Finished: toast "Exported 40 123 456 rows (2.1 GiB) to orders.parquet" with
  "Reveal in Finder". The Query API route also warns before starting: "The Query API stops after about 30 s;
  large exports may be cut off" and reports a gateway timeout as a failed job.
- ChctlQueryApi uses `--format <wire>`; its `stream_lines` output is written line by line with `\n` restored
  (CSV/TSV/JSONEachRow are newline-terminated; no CRLF setting is sent).

### Quick charts

- **Pane** `chart` in WB-026's `results::PANES`, available for an entry with rows (`ResultEntry::has_rows`), ≥ 2 of them, and ≥ 1 numeric
  column. Uses loaded rows only; when capped, a note "Chart of the first 100 000 rows".
- **Auto-detect** (`detect(schema, rows) -> ChartSpec`):
  - X: the first `Date`, `Date32`, `DateTime`, `DateTime64` column → time axis; else the first `String`,
    `LowCardinality(String)`, `FixedString`, `Enum`, `Bool` column → category axis; else the first numeric column
    that is non-decreasing over the loaded rows → numeric axis; else the row number.
  - Y: numeric columns (ints, floats, decimals; 128/256-bit ints converted to f64) other than X, skipping names
    `id`, `*_id`, `*Id`, up to 6 series.
  - Long format: X time + exactly one category column with ≤ 12 distinct loaded values + one numeric column →
    one series per category value.
  - Kind: time or numeric X → line; category X → bar.
  The user can change kind (Line · Bar · Area), X, and the Y set; the choice is kept per result entry.
- **Data prep** (pure, `chart::prepare`): values to f64; NULL, NaN and ±inf become gaps (lines break, bars
  skipped). Time X parses the server's text (`YYYY-MM-DD[ hh:mm:ss[.f…]]`) as naive time in the column's zone;
  the axis title names the zone. Line/area sort by X when the rows are not already sorted. Category bars keep row
  order, at most 200 categories ("first 200 of N").
- **Downsampling**: a line or area series over 2 000 points is reduced with Largest-Triangle-Three-Buckets to 2 000;
  the total across series is capped at 12 000 points (each series gets an equal share). Gaps are preserved
  (LTTB runs per contiguous run). Bars never downsample.
- **Axes**: Y ticks at 1/2/5 × 10ⁿ ("nice numbers", about 5 ticks), Y includes 0 for bar and area. Time ticks from
  the ladder 1 s, 5 s, 15 s, 30 s, 1 min, 5 min, 15 min, 30 min, 1 h, 3 h, 6 h, 12 h, 1 d, 2 d, 7 d, 1 mo, 3 mo, 1 y,
  choosing the smallest step giving ≤ 8 ticks; labels by step (`HH:mm`, `MMM d`, `MMM yyyy`, `yyyy`). Compact
  number labels (`1.2k`, `3.4M`). Category labels rotate never; they truncate with `truncate_fade`.
- **Drawing** (Rune primitives only): the plot is a `rune::canvas(Shape)` sized from `Cx::layout_size` of its
  container. Gridlines `Shape::line`; line series `Shape::stroke(points, 1.5, colour)`, one stroke per contiguous
  run; area fill as one quad per segment via `Shape::fill` (a single 2 000-vertex polygon would be ear-clipped,
  which is quadratic) under a 1.5 pt stroke, at 25% alpha; bars as `Shape::fill` rectangles, grouped side by side
  for several series. Axis labels and the legend are `text` elements placed with `El::absolute(x, y)` in the plot's
  container, set in the kit's small font with tabular figures. The `Shape` set is rebuilt only when data, spec,
  size or theme change (cached in the entry's chart state).
- **Series colours**: six categorical colours that hold contrast on both themes, from WB-002's theme if it defines
  chart tokens, else from `chart/palette.rs` here (accent first).
- **Hover**: `on_pointer_move_local` over the plot finds the nearest X by binary search; a vertical crosshair
  element moves with `.live_offset` (a `Live<[f32; 2]>`) and the handler says `tx.live_only()` while the
  nearest index is unchanged; when it changes, the value card (X label, one row per series) re-renders. The
  legend toggles series on click. Esc or leaving the plot hides the card.

## Data and commands

- Export: the statement with `default_format=<wire>` (HTTP) or `--format <wire>` (Query API); nothing else.

```rust
// wb-query/src/export.rs
pub enum ExportFormat { Csv, Tsv, JsonLines, Parquet }
impl ExportFormat { pub fn wire(self) -> &'static str; pub fn ext(self) -> &'static str; pub fn needs_http(self) -> bool; }
pub struct RawSink<W> { /* writer + 64 KiB tail */ }
impl<W: tokio::io::AsyncWrite + Unpin> RawSink<W> {
    pub fn new(w: W, exception_tag: Option<String>) -> Self;
    pub async fn write(&mut self, b: &[u8]) -> io::Result<()>;
    pub async fn finish(self) -> Result<u64 /* bytes */, ExportError>;   // ExportError::Server(ServerError) | Io
}
pub async fn export(t: &dyn QueryTransport, q: QueryRequest, f: ExportFormat, path: &Path,
    progress: impl Fn(ExportProgress) + Send) -> Result<ExportDone, ExportError>;
// wb-app/src/features/chart/
pub enum ChartKind { Line, Bar, Area }
pub enum XAxis { Time { col: usize, tz: Option<String> }, Category { col: usize }, Numeric { col: usize }, RowNumber }
pub struct ChartSpec { pub kind: ChartKind, pub x: XAxis, pub ys: Vec<usize>, pub split_by: Option<usize> }
pub fn detect(schema: &Schema, rows: &ResultSet) -> Option<ChartSpec>;
pub struct Series { pub name: String, pub points: Vec<[f64; 2]> /* NaN y = gap */ }
pub fn prepare(spec: &ChartSpec, rows: &ResultSet) -> (Vec<Series>, AxisInfo);
pub fn lttb(points: &[[f64; 2]], threshold: usize) -> Vec<[f64; 2]>;
pub fn nice_ticks(min: f64, max: f64, target: usize) -> Vec<f64>;
pub fn time_ticks(min_s: f64, max_s: f64, max_ticks: usize) -> (Vec<f64>, TimeStep);
```

## UI

```
 Results  Messages  (Chart)  Stats  Explain        [Line|Bar|Area]  X: h ▾   Y: count() ▾
 60k ┤                       ╭─╮
 40k ┤      ╭──╮      ╭──────╯ ╰──╮          │ 06:00  count() 51 204
 20k ┤╭─────╯  ╰──────╯           ╰───        │
   0 ┼────────┬────────┬────────┬────────┬──
     00:00    06:00    12:00    18:00    00:00   (Europe/Berlin)
```

Keys: `export/menu`, `export/format/<csv|tsv|jsonl|parquet>`, `export/warning`, `chart/pane`, `chart/kind`,
`chart/x`, `chart/y`, `chart/plot`, `chart/crosshair`, `chart/card`, `chart/legend/<i>`, `chart/note`.
Scenes: `chart-time-line` (hourly counts), `chart-category-bar`, `chart-area-multi` (3 series),
`chart-long-format` (pivoted), `chart-gaps` (NULLs), `chart-hover` (card open), `chart-none` (no numeric column),
`export-menu`, `export-job-running`, `export-done-toast`, `export-parquet-disabled`.

## Acceptance criteria

- [ ] Unit: `detect` golden cases: time+count → Line over time; string+2 numerics → Bar with 2 series; time+tag
      (5 values)+value → 5 series; `user_id`+`n` → `n` only; no numeric → `None`.
- [ ] Unit/property: `lttb` keeps first and last points, returns exactly `threshold` points for longer input,
      and is the identity below it; gaps split runs.
- [ ] Unit: `nice_ticks(0, 51204, 5)` = `[0, 10000, 20000, 30000, 40000, 50000, 60000]`; `time_ticks` over 24 h picks 3 h.
- [ ] Unit: `RawSink` cuts a tagged exception block and a plain trailing `Code: 241. DB::Exception:` block, returns
      `ExportError::Server` with the code, and passes clean streams byte-for-byte.
- [ ] Integration (`FakeClickHouse`): export of a generated 1 M-row cassette writes exactly the served bytes to
      the chosen path, the request has `default_format=Parquet` and no `max_result_rows`, and no `.part` remains;
      a mid-stream exception cassette leaves no file.
- [ ] `rune::Runtime` test: Export ▾ → CSV → scripted save dialog path → a job appears in the dock's Exports tab; cancel
      sends `KILL QUERY` and removes the `.part` file.
- [ ] `rune::Runtime` test: on a Query API target the Parquet item is disabled with its tooltip.
- [ ] `rune::Runtime` test: moving the pointer within one X bucket commits no view (`live_only_events` count rises,
      commit count does not); crossing to the next bucket updates `chart/card`.
- [ ] `--snap` reviewed: every chart scene (lines crisp, labels not overlapping, colours distinct).

## Out of scope

Exporting to clipboard formats (WB-026 copies), `INTO OUTFILE`, compressed exports, scatter/pie/heatmap charts,
stacked bars, saving charts as images, dashboards.

## Files

- Owns `wb-query/src/export.rs`, `wb-query/tests/export.rs`, `wb-app/src/features/export/{mod,menu,job,scenes,tests}.rs`,
  `wb-app/src/features/chart/{mod,detect,prepare,downsample,ticks,draw,hover,palette,scenes,tests}.rs`,
  `wb-app/tests/{export,chart}.rs`, `fixtures/http/*/export-*.json` (new).
- Registration points: `features/mod.rs` (two features), `features/results/panes.rs` (one line: `chart`; owned by
  WB-026), `state.rs` (one field per feature, only if it keeps state outside the query tab), `scenes.rs`,
  `actions.rs` (`export.results`, `export.reveal` (the done toast's button), `chart.kind_line`, `chart.kind_bar`,
  `chart.kind_area`). Two one-line seams in WB-026's files: the "Export ▾" button in `results/panes.rs`'s bar and the
  cap notice's Export in `results/grid.rs` (WB-026's Log left both waiting for this issue).

## Notes

- Export streams a server-side format to a file on every route ([01-architecture.md](../design/01-architecture.md#query-transport)),
  never `INTO OUTFILE`: that is a feature of `clickhouse-client` and `clickhouse-local`, not the HTTP interface.
- Check Rune for whether `canvas(shape)` sizes to its container or needs an explicit size; `Shape::view_box`
  can map data coordinates directly if that is simpler.
- Long exports through the Query API are limited by its ~30 s gateway timeout
  ([query-api.md](../../docs/reference/query-api.md#timeouts-and-long-running-queries)).

## Log


- 2026-11-07 — merged. Landed: `wb-query` export (`RawSink` strips a tagged or trailing `Code: N.` error block;
  bytes go to `<path>.part`, fsynced and renamed, deleted on failure or cancel; sessionless, no row cap; 1M-row
  Parquet test on FakeClickHouse) and `features/export/` (Export ▾, cap-notice Export, `export.results`, Save
  dialog, Query API timeout warning with Parquet disabled, cancel via KILL QUERY or child kill, "Reveal in Finder").
  `features/chart/` in results::PANES: detect, prepare (gaps, 200-category cap), LTTB downsampling, nice/time ticks,
  a theme palette with no status colours, hover crosshair as live-only events, Line/Bar/Area. Drift: WB-010's
  JobRunner only runs chctl steps, so exports are app-side jobs in a new **Exports** dock tab (same glyphs and
  toasts); merging them into Jobs is a candidate follow-up. Two one-line seams in WB-026's files (Export ▾ in
  `results/panes.rs`, cap notice in `results/grid.rs`) that WB-026's Log left for this issue. Contract row for
  Query API export added. Verifier passed round 1.
  Merge-time fix (orchestrator): rebased over WB-031 — `results::PANES` keeps WB-031's stats, explain order with
  the chart pane after them; other registration lines unioned.
