//! WB-027's scenes over the `m0-demo` inventory: the status line while a statement runs
//! (`query-running-inband` at 41 %, `query-running-poll` with no total, `query-running-api`
//! elapsed only, `query-waking` before the first byte of an idle service), its final line
//! (`query-done`, `query-error-midstream`), and how a cancel ended (`query-cancelled`,
//! `query-still-running`, `query-abandoned`). Scenes cannot await, so each lands its events
//! through `run::replay` and sets the live handles as a worker would.

use std::sync::Arc;
use std::time::Duration;

use wb_query::cancel::CancelOutcome;
use wb_query::decode::{RowDecoder, WireFormat};
use wb_query::error::{QueryError, parse_exception};
use wb_query::http::{HttpDirect, HttpEndpoint};
use wb_query::progress::{RunStats, StatsSource};
use wb_query::transport::{Finish, ProgressSource, QueryEvent, Route, ServerHeaders};

use super::cancel::{CancelNote, Retry};
use super::run::{plan, replay};
use super::scenes::behind;
use super::state::RunMode;
use crate::shell::TabId;
use crate::state::AppState;

const SCAN: &str =
    "SELECT toStartOfHour(ts) AS h, count() AS n\nFROM analytics.events\nGROUP BY h ORDER BY h;\n";

/// `n` decoded rows of `(h DateTime, n UInt64)`, without the terminal event.
fn rows(n: usize) -> Vec<QueryEvent> {
    let mut body = String::from("[\"h\",\"n\"]\n[\"DateTime\",\"UInt64\"]\n");
    for i in 0..n {
        body.push_str(&format!(
            "[\"2026-11-06 {:02}:00:00\",\"{}\"]\n",
            i % 24,
            48_000 + (i * 7919) % 4_000
        ));
    }
    let mut d = RowDecoder::new(WireFormat::CompactWithNamesAndTypes, 100_000);
    let mut evs = d.feed(body.as_bytes());
    evs.extend(d.flush());
    evs.retain(|e| matches!(e, QueryEvent::Schema(_) | QueryEvent::Rows(_)));
    evs
}

fn started() -> QueryEvent {
    QueryEvent::Started(ServerHeaders::default())
}

/// One statement on `target` replayed with `events`; returns the tab.
fn run(s: &mut AppState, target: &str, sql: &str, route: Route, events: Vec<QueryEvent>) -> TabId {
    let id = behind(s, target, sql);
    let t = s.query.tab_mut(id);
    t.edit.focused = false;
    let planned = plan(&t.edit.text, 0..0, 0, RunMode::All);
    replay(s, id, planned, route, vec![events]);
    id
}

fn stats(read: u64, bytes: u64, total: u64, mem: u64, wall_ms: u64, src: StatsSource) -> RunStats {
    RunStats {
        wall: Duration::from_millis(wall_ms),
        read_rows: read,
        read_bytes: bytes,
        total_rows_to_read: total,
        memory: mem,
        peak_memory: mem,
        source: src,
        ..RunStats::default()
    }
}

/// A running statement whose first byte came, its live numbers at `st`.
fn running(s: &mut AppState, target: &str, route: Route, source: ProgressSource, st: RunStats) {
    let id = run(s, target, SCAN, route, vec![started()]);
    let t = s.query.tab_mut(id);
    t.status.live.show(&st);
    if let Some(e) = t.results.entries.first_mut() {
        e.status.source = Some(source);
    }
}

pub fn running_inband(s: &mut AppState) {
    let st = stats(
        310_378_496,
        2_469_606_195,
        750_000_000,
        1_181_116_006,
        4_200,
        StatsSource::InBand,
    );
    running(s, "default", Route::Http, ProgressSource::InBand, st);
}

pub fn running_poll(s: &mut AppState) {
    let st = stats(1_200_000, 9_600_000, 0, 8_388_608, 1_200, StatsSource::Poll);
    running(s, "default", Route::Http, ProgressSource::ProcessesPoll, st);
}

pub fn running_api(s: &mut AppState) {
    let st = stats(0, 0, 0, 0, 3_400, StatsSource::Wall);
    running(
        s,
        "analytics",
        Route::QueryApi,
        ProgressSource::ElapsedOnly,
        st,
    );
}

/// Sent to the idle `etl` service, no byte back yet.
pub fn waking(s: &mut AppState) {
    run(s, "etl", SCAN, Route::QueryApi, Vec::new());
}

fn finished() -> QueryEvent {
    QueryEvent::Finished(Finish::default())
}

fn set_stats(s: &mut AppState, id: TabId, st: RunStats) {
    if let Some(e) = s.query.tab_mut(id).results.entries.first_mut() {
        e.status.stats = st;
    }
}

pub fn done(s: &mut AppState) {
    let mut evs = vec![started()];
    evs.extend(rows(24));
    evs.push(finished());
    let id = run(s, "default", SCAN, Route::Http, evs);
    let mut st = stats(
        1_200_000,
        38 << 20,
        1_200_000,
        112 << 20,
        52,
        StatsSource::InBand,
    );
    st.server_elapsed = Some(Duration::from_millis(41));
    st.result_rows = 24;
    st.finished = true;
    set_stats(s, id, st);
}

pub fn error_midstream(s: &mut AppState) {
    let mut evs = vec![started()];
    evs.extend(rows(40_000));
    let err = parse_exception(
        "Code: 241. DB::Exception: Memory limit (total) exceeded: would use 3.60 GiB (attempt to allocate chunk of 4.00 MiB), maximum: 3.60 GiB. (MEMORY_LIMIT_EXCEEDED) (version 26.9.1.1312 (official build))",
    );
    if let Some(e) = err {
        evs.push(QueryEvent::Failed(QueryError::Server(e)));
    }
    let id = run(s, "default", SCAN, Route::Http, evs);
    let st = stats(
        9_400_000,
        602 << 20,
        0,
        3_865_470_566,
        1_200,
        StatsSource::InBand,
    );
    set_stats(s, id, st);
}

/// A run stopped by ⌘. after `rows` rows, with `outcome`.
fn cancelled_with(
    s: &mut AppState,
    target: &str,
    route: Route,
    n: usize,
    outcome: CancelOutcome,
    retry: bool,
) {
    let mut evs = vec![started()];
    evs.extend(rows(n));
    let may_complete = outcome != CancelOutcome::Cancelled;
    evs.push(QueryEvent::Failed(QueryError::Cancelled { may_complete }));
    let id = run(s, target, SCAN, route, evs);
    let retry = retry
        .then(|| HttpDirect::new(HttpEndpoint::local(9)).ok())
        .flatten()
        .map(|h| Retry {
            transport: Arc::new(h),
            query_id: "00000000-0000-4000-8000-000000000001".into(),
            cluster: false,
        });
    let t = s.query.tab_mut(id);
    if let Some(e) = t.results.entries.first_mut() {
        e.status.stats = stats(0, 0, 0, 0, 4_200, StatsSource::Wall);
        if n > 0 {
            e.pane = Some("results");
        }
        e.status.cancel = Some(CancelNote {
            outcome,
            writes: false,
            retry,
            busy: false,
        });
    }
}

pub fn cancelled(s: &mut AppState) {
    cancelled_with(
        s,
        "default",
        Route::Http,
        3,
        CancelOutcome::Cancelled,
        false,
    );
}

pub fn still_running(s: &mut AppState) {
    cancelled_with(
        s,
        "default",
        Route::Http,
        0,
        CancelOutcome::StillRunning,
        true,
    );
}

pub fn abandoned(s: &mut AppState) {
    cancelled_with(
        s,
        "analytics",
        Route::QueryApi,
        0,
        CancelOutcome::Abandoned,
        false,
    );
}
