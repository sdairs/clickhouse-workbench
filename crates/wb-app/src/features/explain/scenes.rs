//! Explain and Stats scenes (WB-031): a query tab on the `m0-demo` inventory's `default` server
//! whose statement ran (replayed), with the pane open and its answers landed from cassettes
//! captured on scratch local servers (`fixtures/http/26.9/explain-*.json`, `query-log-*.json`).
//!
//! `explain-plan`, `explain-indexes`, `explain-pipeline`, `explain-estimate`, `explain-loading`,
//! `explain-error`; `stats-done`, `stats-waiting`, `stats-not-found`, `stats-not-logged`,
//! `stats-no-query-log`, `stats-matched-by-text`.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use wb_query::error::{QueryError, parse_exception_body};
use wb_query::query_log::{decode_row, order_events};
use wb_query::result::ResultSet;
use wb_query::transport::{QueryEvent, Route};

use super::stats::StatsLoad;
use super::{EntryExplain, EntryKey, ExplainView, apply, events_key};
use crate::features::query::run::{plan, replay};
use crate::features::query::state::RunMode;
use crate::features::results::scenes::decode;
use crate::shell::TabId;
use crate::state::AppState;

const PLAN: &str = include_str!("../../../../../fixtures/http/26.9/explain-plan-indexes.json");
const PIPELINE: &str = include_str!("../../../../../fixtures/http/26.9/explain-pipeline.json");
const ESTIMATE: &str = include_str!("../../../../../fixtures/http/26.9/explain-estimate.json");
const SYNTAX: &str = include_str!("../../../../../fixtures/http/26.9/explain-syntax-error.json");
const FINISH: &str = include_str!("../../../../../fixtures/http/26.9/query-log-finish.json");
const BY_TEXT: &str = include_str!("../../../../../fixtures/http/26.9/query-log-by-text.json");
const EVENTS: &str = include_str!("../../../../../fixtures/http/26.9/query-log-events.json");

/// The statement of the plan cassette (`EXPLAIN` clause and marker removed).
pub const STMT: &str =
    "SELECT count() FROM default.t WHERE d >= '2026-02-01' AND k <= 299 AND v = 7";
const COUNT: &str = "[\"count()\"]\n[\"UInt64\"]\n[0]\n";
/// The statement of the pipeline cassette (`EXPLAIN PIPELINE` and marker removed), and its sum.
const PIPELINE_STMT: &str = "SELECT sum(number) FROM numbers_mt(1000000) SETTINGS max_threads = 4";
const SUM: &str = "[\"sum(number)\"]\n[\"UInt64\"]\n[499999500000]\n";

fn body(cassette: &str) -> String {
    let v: Value = serde_json::from_str(cassette).unwrap_or_default();
    v["response"]["chunks"]
        .as_array()
        .map(|cs| cs.iter().filter_map(|c| c["body"].as_str()).collect())
        .unwrap_or_default()
}

/// A cassette's rows as a result set.
pub fn result_set(cassette: &str) -> ResultSet {
    let mut rs = ResultSet::default();
    for ev in decode(&body(cassette), 100_000, None) {
        match ev {
            QueryEvent::Schema(s) => rs = ResultSet::new(s),
            QueryEvent::Rows(c) => rs.push(c),
            _ => {}
        }
    }
    rs
}

/// A query tab on `default` that ran `sql` (its events `events`, over `route`), its active
/// entry showing `pane`.
fn ran(
    s: &mut AppState,
    sql: &str,
    events: Vec<QueryEvent>,
    route: Route,
    pane: &'static str,
) -> TabId {
    ran_on(s, "default", sql, events, route, pane)
}

/// [`ran`] on the m0-demo target named `target`.
fn ran_on(
    s: &mut AppState,
    target: &str,
    sql: &str,
    events: Vec<QueryEvent>,
    route: Route,
    pane: &'static str,
) -> TabId {
    if let Err(e) = crate::services::prime(s, "m0-demo.toml", "/fixture/acme") {
        s.services.error = Some(format!("m0-demo: {e}"));
    }
    s.query.active_target = s
        .inventory
        .store
        .iter()
        .find(|t| t.display_name == target)
        .map(|t| t.id.clone());
    let id = crate::features::query::new_tab(s);
    crate::features::schema::scenes::prime_catalog(s);
    let t = s.query.tab_mut(id);
    t.set_text(&format!("{sql};\n"));
    t.database = Some("default".into());
    t.edit.focused = false;
    let planned = plan(&s.query.tabs[&id].edit.text, 0..0, 0, RunMode::All);
    replay(s, id, planned, route, vec![events]);
    if let Some(e) = s.query.tab_mut(id).results.entries.first_mut() {
        e.elapsed = Duration::from_millis(3);
        e.pane = Some(pane);
    }
    id
}

/// The active entry's results, created.
fn entry(s: &mut AppState, id: TabId) -> &mut EntryExplain {
    let key = s.query.tabs[&id]
        .results
        .active_entry()
        .map(|e| EntryKey::of(id, e));
    match key {
        Some(k) => s.explain.entries.entry(k).or_default(),
        None => &mut s.explain.empty,
    }
}

fn explain(s: &mut AppState, view: ExplainView) -> TabId {
    explain_of(s, STMT, COUNT, view)
}

fn explain_of(s: &mut AppState, sql: &str, result: &str, view: ExplainView) -> TabId {
    let id = ran(s, sql, decode(result, 100, None), Route::Http, "explain");
    let x = entry(s, id);
    x.view = view;
    id
}

pub fn plan_view(s: &mut AppState) {
    let id = explain(s, ExplainView::Plan);
    apply(
        entry(s, id),
        wb_query::explain::ExplainKind::Plan,
        Ok(result_set(PLAN)),
    );
}

pub fn indexes(s: &mut AppState) {
    let id = explain(s, ExplainView::Indexes);
    apply(
        entry(s, id),
        wb_query::explain::ExplainKind::Plan,
        Ok(result_set(PLAN)),
    );
}

pub fn pipeline(s: &mut AppState) {
    let id = explain_of(s, PIPELINE_STMT, SUM, ExplainView::Pipeline);
    apply(
        entry(s, id),
        wb_query::explain::ExplainKind::Pipeline,
        Ok(result_set(PIPELINE)),
    );
}

pub fn estimate(s: &mut AppState) {
    let id = explain(s, ExplainView::Estimate);
    apply(
        entry(s, id),
        wb_query::explain::ExplainKind::Estimate,
        Ok(result_set(ESTIMATE)),
    );
}

pub fn loading(s: &mut AppState) {
    let id = explain(s, ExplainView::Plan);
    entry(s, id).plan = super::Load::Loading;
}

/// A statement with a syntax error: the run failed, and so does its EXPLAIN, whose position
/// (captured from 26.9, counted in the EXPLAIN text) is mapped back into the editor.
pub fn error(s: &mut AppState) {
    let sql = "SELECT count( FROM default.t";
    let (q, prefix) = wb_query::explain::request(wb_query::explain::ExplainKind::Plan, sql);
    let err = || {
        parse_exception_body(&body(SYNTAX), None)
            .map(|e| wb_query::explain::unprefix(q.unmark(QueryError::Server(e)), prefix))
    };
    let (Some(run_err), Some(err)) = (err(), err()) else {
        return;
    };
    let id = ran(
        s,
        sql,
        vec![QueryEvent::Failed(run_err)],
        Route::Http,
        "explain",
    );
    if let QueryError::Server(se) = &err
        && let Some(p) = se.position
    {
        let key = s.query.tabs[&id]
            .results
            .active_entry()
            .map(|e| EntryKey::of(id, e));
        if let Some(k) = key {
            super::mark_error(s, &k, p.byte);
        }
    }
    apply(entry(s, id), wb_query::explain::ExplainKind::Plan, Err(err));
}

fn stats(s: &mut AppState, route: Route, load: StatsLoad) -> TabId {
    let id = ran(s, STMT, decode(COUNT, 100, None), route, "stats");
    entry(s, id).stats = load;
    id
}

fn ready(s: &mut AppState, cassette: &str, by_text: bool) {
    let Some(row) = decode_row(&result_set(cassette)) else {
        return;
    };
    let route = if by_text {
        Route::QueryApi
    } else {
        Route::Http
    };
    let id = stats(
        s,
        route,
        StatsLoad::Ready {
            events: Arc::new(order_events(&row.profile_events)),
            row: Arc::new(row.clone()),
            by_text,
        },
    );
    let key = s.query.tabs[&id]
        .results
        .active_entry()
        .map(|e| EntryKey::of(id, e));
    if let Some(k) = key {
        super::stats::status_from_log(s, &k, &row);
    }
    // Event descriptions, cached for the target's server.
    if let Some(t) = s.query.tabs[&id]
        .target
        .as_ref()
        .and_then(|t| s.inventory.store.get(t))
    {
        let ck = events_key(&t.id, t.version.as_deref());
        let rs = result_set(EVENTS);
        let d = (0..rs.len())
            .map(|r| {
                let get = |c| match rs.cell(r, c) {
                    wb_query::result::CellRef::Text(t) => t.to_owned(),
                    _ => String::new(),
                };
                (get(0), get(1))
            })
            .collect();
        s.explain.events.insert(ck, Arc::new(d));
    }
}

pub fn stats_done(s: &mut AppState) {
    ready(s, FINISH, false);
}

pub fn stats_matched_by_text(s: &mut AppState) {
    ready(s, BY_TEXT, true);
}

/// Waiting is the poll-only path (FU-11 item 20): the local `default` flushes the log first and
/// never waits, so this runs on the Cloud service `analytics`, which polls.
pub const WAITING_TARGET: &str = "analytics";

pub fn stats_waiting(s: &mut AppState) {
    let id = ran_on(
        s,
        WAITING_TARGET,
        STMT,
        decode(COUNT, 100, None),
        Route::Http,
        "stats",
    );
    entry(s, id).stats = StatsLoad::Waiting {
        wait: Duration::from_secs(2),
    };
}

pub fn stats_not_found(s: &mut AppState) {
    stats(s, Route::Http, StatsLoad::NotYet { by_text: false });
}

pub fn stats_not_logged(s: &mut AppState) {
    stats(s, Route::Http, StatsLoad::NotLogged);
}

pub fn stats_no_query_log(s: &mut AppState) {
    stats(s, Route::Http, StatsLoad::NoQueryLog);
}
