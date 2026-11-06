# WB-027 — Live progress, stats line and cancel

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M2 | wb-query, wb-app | M | WB-024-b, WB-026 | WB-051 |

## Summary

The status line between editor and results: a live elapsed timer, rows/bytes read with a progress bar when the
server knows the total, memory, result rows, then a final stats line. ⌘. (or the Cancel button) stops the
running statement: `KILL QUERY` on a second connection for `HttpDirect`, killing the subprocess for
`ChctlQueryApi`, with an honest "may still complete" message where cancel cannot be guaranteed.

## Why

Analyst and Builder ([00-vision.md](../design/00-vision.md) item 3): a scan of a billion rows needs to show it is
moving and how far along it is, and a mistaken query must be stoppable without guessing whether it stopped.

## User stories

- As an Analyst, I see `⟳ 4.2 s · 310M rows read (41%) · 2.3 GiB · 1.1 GiB mem` update smoothly, then a final line.
- As a Builder, I press ⌘. on a runaway query and the app tells me it is gone from `system.processes`.
- As a user on the Query API route, cancel says the statement may still finish on the service.

## Behaviour

- **Progress sources** (from WB-024 `Caps.progress`):

  | Source | When | How |
  | --- | --- | --- |
  | `InBand` | `HttpDirect`, server has `JSONCompactEachRowWithProgress` (≥ 25.1) | `QueryEvent::Progress` lines in the body; values are cumulative |
  | `ProcessesPoll` | `HttpDirect`, older servers | `ProgressPoller`: first poll 300 ms after start, then every 500 ms, sessionless, until the stream ends |
  | `ElapsedOnly` | `ChctlQueryApi` | client timer only; "waiting for the Query API" |

  Poll query: `SELECT elapsed, read_rows, read_bytes, total_rows_approx, written_rows, memory_usage,
  peak_memory_usage FROM system.processes WHERE query_id = {qid:String}`; Cloud targets read
  `clusterAllReplicas(default, system.processes)` because the second connection may land on another replica.
  Zero rows while the stream is open means "starting" (or finished between polls). A failing poll (e.g. no
  privilege on `system.processes`) stops polling and drops to elapsed-only for that run, silently.
  `send_progress_in_http_headers` is not used: see WB-024 Notes (headers are invisible to reqwest until the body
  starts, and a long query overflows hyper's header limit).
- **Running line.** `⟳ <elapsed> · <read_rows> rows read [(<pct>%)] · <read_bytes> · <memory> mem · <result rows> rows`.
  `pct = read_rows / total_rows_to_read` when the total is known and non-zero (clamped 0–99 until finished), shown
  with a thin bar under the line. Elapsed is the client wall clock (server `elapsed_ns` is used for the final line).
  Rows: `999`, `12.3k`, `1.2M`, `3.4B`; bytes binary `KiB/MiB/GiB/TiB` with one decimal; elapsed `0.041 s`,
  `3.4 s`, `1:02.3`. Before the first byte: `⟳ connecting…`, or `⟳ waking <service>…` for an `Idle` Cloud target.
- **Rendering without re-running the view.** The timer and the counters are `rune::LiveText` handles
  (placeholders as wide as each box's widest value, e.g. `00.0 s` / `00.0M rows read`, size the boxes,
  `TextStyle` with `'tnum' 1`; the `(41%)`, memory and a past-ten-minutes clock each add or widen a box once,
  the only progress-driven view run). Where the line is wider than the pane left of Cancel it drops memory,
  then bytes, never the result rows; a Tokio interval task (100 ms)
  sets the elapsed text and the forwarding task sets counters on each progress event. The bar fill is a
  `Live<[f32; 4]>` bound with `.live_rect`. The view re-runs only on state transitions (start, first rows,
  finish, cancel), so a 10-minute query costs no commits for its progress.
- **Final line.** `✓ <result rows> rows · <read_rows> rows read · <read_bytes> · <elapsed> · <peak memory> mem`
  (matches the [02-ux.md](../design/02-ux.md#window) wireframe). Values come from the last in-band progress, else
  `X-ClickHouse-Summary` (final for non-row statements, sent with `wait_end_of_query=1`), else the last poll
  (prefixed `~`). The same values fill the stats fields of WB-025's `FinishedRun` (so history records them). Writes add
  `· <written_rows> written`. Errors: `✕ Code 60 UNKNOWN_TABLE · after 1.2 s`
  (+ `· 40 000 rows received` when mid-stream). Capped: `✓ 100 000 rows (capped) · …`. WB-031 may later replace the
  numbers with `system.query_log` values; the line then drops its `~`.
- **Cancel.** ⌘. or the Cancel button (at the status line's right end, as the UI wireframe shows; the header's
  Run stays, disabled, while running) → the tab's cancel switch flips and the line shows `◌ cancelling…`:
  1. `HttpDirect`: drop the response stream (the request carried `cancel_http_readonly_queries_on_client_close=1`,
     so a SELECT stops server-side), then on a fresh sessionless connection
     `KILL QUERY WHERE query_id = {qid:String} ASYNC` (`ON CLUSTER default` for Cloud), without `readonly`
     (read-only users may kill their own queries). Then poll `system.processes` for the id every 250 ms up to 5 s.
     Gone → `Cancelled`. Still there → `StillRunning` ("Cancel requested; the server is still stopping", with
     Retry and `KILL … SYNC`). The stream finished before the kill landed → `FinishedFirst` (results kept, line
     says "finished before cancel"). KILL refused (497 ACCESS_DENIED) → error with the code.
  2. `ChctlQueryApi`: drop the `LineStream` (WB-004 kills the child) → `Abandoned`: "Stopped waiting. The Cloud
     Query API may still complete this statement on <service>." For statements whose kind `writes()`, add "Check
     before running it again", and offer "Show running queries" (runs `SELECT query_id, elapsed, read_rows, query
     FROM system.processes WHERE user = currentUser()` as a new result entry).
  3. Writes on any route add: "Rows already written are not rolled back."
  Rows received before cancel stay in the grid, marked cancelled. Run All stops at a cancelled statement.
- ⌘. with nothing running does nothing. Closing a tab or switching its target while running cancels first.

## Data and commands

- SQL above (`system.processes`, `KILL QUERY … ASYNC|SYNC`), all sessionless via the tab's transport.

```rust
// wb-query/src/progress.rs (additions to WB-024's Progress)
pub struct RunStats { pub wall: Duration, pub server_elapsed: Option<Duration>, pub read_rows: u64,
    pub read_bytes: u64, pub total_rows_to_read: u64, pub written_rows: u64, pub result_rows: u64,
    pub memory: u64, pub peak_memory: u64, pub source: StatsSource /* InBand | Summary | Poll | Wall */ }
impl RunStats { pub fn apply(&mut self, p: &Progress, src: StatsSource); pub fn percent(&self) -> Option<f32>; }
pub struct ProgressPoller;
impl ProgressPoller { pub fn spawn(t: Arc<dyn QueryTransport>, query_id: String, cluster: bool,
    every: Duration) -> (tokio::task::JoinHandle<()>, tokio::sync::mpsc::Receiver<Progress>); }
// wb-query/src/cancel.rs
pub enum CancelOutcome { Cancelled, FinishedFirst, StillRunning, Abandoned, Failed(QueryError) }
pub async fn cancel_http(t: &dyn QueryTransport, query_id: &str, cluster: bool, wait: Duration) -> CancelOutcome;
// wb-app/src/features/query/status.rs
pub struct StatusLive { pub elapsed: rune::LiveText, pub rows: rune::LiveText, pub bytes: rune::LiveText,
    pub pct: rune::LiveText, pub mem: rune::LiveText, pub result: rune::LiveText, pub bar: rune::Live<[f32; 4]> }
pub fn fmt_rows(n: u64) -> String; pub fn fmt_bytes(n: u64) -> String; pub fn fmt_elapsed(d: Duration) -> String;
```

## UI

```
 ⟳ 4.2 s · 310M rows read (41%) · 2.3 GiB · 1.1 GiB mem · 0 rows                                 [■ Cancel ⌘.]
 ▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓░░░░░░░░░░░░░░░░░░░░░░
 ✓ 24 rows · 1.2M rows read · 38 MiB · 0.041 s · 112 MiB mem
 ◌ Stopped waiting. The Cloud Query API may still complete this statement on prod-eu.   [Show running queries]
```

Keys: `query/status`, `query/status/elapsed`, `query/status/rows`, `query/status/bar`, `query/cancel`,
`query/cancel-notice`, `query/show-running`. Scenes: `query-running-inband` (41%), `query-running-poll`
(no total), `query-running-api` (elapsed only), `query-waking`, `query-done`, `query-cancelled`,
`query-still-running`, `query-abandoned`, `query-error-midstream`.

## Acceptance criteria

- [ ] Unit: `fmt_rows`, `fmt_bytes`, `fmt_elapsed` golden cases (0, 999, 1 000, 1 234 567, 2^40, 0.041 s, 62.3 s).
- [ ] Unit: `RunStats::apply` keeps maxima across cumulative in-band lines, `percent` is `None` without a total
      and never 100 before `Finished`.
- [ ] Integration (`FakeClickHouse`, `withprogress-slow`): four in-band `{"progress":…}` rows arrive before the
      first data row and the final line uses the last one's `elapsed_ns`; no request carries
      `send_progress_in_http_headers` and the cassettes carry no `X-ClickHouse-Progress` headers.
- [ ] Integration (`slow-stream` + `processes-poll`): the poller issues the `system.processes` query with the
      run's `query_id`, at most every 500 ms, and stops when the stream ends.
- [ ] Integration: `cancel_http` on a hung stream sends `KILL QUERY WHERE query_id = {qid:String} ASYNC` (the id as
      `param_qid`, like every app query) sessionless
      and returns `Cancelled` once the fake's processes cassette goes empty; `FinishedFirst` when the stream
      completes first; `StillRunning` after the wait when the process row stays.
- [ ] `rune::Runtime` test: during a 10 s fake stream with progress, the view commits fewer than 10 times
      (`rt` commit count) while `query/status/elapsed` text advances (`--tree` text at two times).
- [ ] `rune::Runtime` test: ⌘. on a `ChctlQueryApi` run (FakeChctl scenario with a hanging stream) shows
      `query/cancel-notice` with the "may still complete" text and `query/show-running`.
- [ ] `--snap` reviewed: every scene; the bar and numbers do not shift width as digits change.

## Out of scope

`system.query_log` stats and EXPLAIN (WB-031), the Connections live view's kill button (WB-037), retries.

## Files

- Owns `wb-query/src/cancel.rs`, the `RunStats`/`ProgressPoller` additions in `wb-query/src/progress.rs`,
  `wb-query/tests/progress_cancel.rs`, `wb-app/src/features/query/{status,status_view,cancel,status_scenes,status_tests}.rs`
  (`chwb` is a binary crate, so the `rune::Runtime` tests live beside the feature), `wb-app/tests/query_status.rs`
  (`--tree` assertions on the scenes).
- Hooks into WB-025/026 code (one line or a few each): a `status` field on `QueryTab` and `ResultEntry`,
  `Msg::Status`, the status line in the query view, the run worker calling `cancel::run_statement` per statement,
  `abandon` signalling cancel instead of aborting, and `set_target` cancelling first.
- Fixtures (new, hand-written in `fixtures/http/handwritten/`): `withprogress-slow.json`, `slow-stream.json`,
  `processes-poll.json`, `processes-empty.json`, `kill-query.json`, `kill-query-none.json`, `kill-query-denied.json`,
  and the `fixtures/scenarios/query-api-hang.toml` FakeChctl scenario.
- Registration points: `scenes.rs`, `actions.rs` (`query.cancel`).

## Notes

- `KILL QUERY` defaults to `ASYNC`; `SYNC` waits for the query to stop and can hang on queries slow to cancel, so
  it is offered only as an explicit retry.
- `ON CLUSTER default` for Cloud and `clusterAllReplicas(default, …)` are live-checklist items: confirm against a
  multi-replica Cloud service before M2's demo.
- Check Rune for whether `LiveText` can be set from a Tokio task (README says producer threads may `set`); if a
  `Waker` is needed per window, take it from `AppSpec::setup`.

## Log


- 2026-11-06 — merged. Landed: the query status line (`features/query/status.rs` formatters, `status_view.rs` view)
  — live elapsed, rows/bytes read with a progress bar when the total is known (never 100 % before Finished), memory,
  result rows, then the final stats line, laid out to fit 1280×800 with the side pane and inspector open (lower-
  priority counters drop first); cancel (⌘. / button) via `KILL QUERY` on a second connection for HttpDirect and by
  killing the subprocess for ChctlQueryApi, with an honest "the server is still stopping" notice. Nine scenes.
  Verifier rounds: 1 (the running line clipped at the default size) and 2 (`status.rs` over 800 lines; notices
  wrapping an orphan word) fixed; passed round 3. A parallel-test temp-file clash in `tests/query_status.rs` fixed.
