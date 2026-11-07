//! `rune::Runtime` tests of Explain and Stats (WB-031) on the `m0-demo` inventory, with the
//! schema side pane open as in the app. A small transport answers EXPLAIN and `query_log`
//! requests from the captured 26.9 cassettes and everything else (the schema pane's and
//! completion's loads) with an empty result, and records what it was sent.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use rune::{Env, Runtime};
use wb_query::error::QueryError;
use wb_query::progress::StatsSource;
use wb_query::transport::{
    Caps, Finish, QueryEvent, QueryRequest, QueryStream, QueryTransport, Resolved, Route,
};

use super::stats::StatsLoad;
use super::{Load, scenes};
use crate::features::query::run::{plan, replay};
use crate::features::query::state::RunMode;
use crate::shell::TabId;
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;
const PLAN: &str = include_str!("../../../../../fixtures/http/26.9/explain-plan-indexes.json");
const FINISH: &str = include_str!("../../../../../fixtures/http/26.9/query-log-finish.json");
const BY_TEXT: &str = include_str!("../../../../../fixtures/http/26.9/query-log-by-text.json");

/// Answers by SQL: EXPLAIN PLAN with the plan cassette, a `query_log` lookup with `row`,
/// anything else with no rows.
struct Fixtures {
    caps: Caps,
    sent: Mutex<Vec<QueryRequest>>,
}

impl Fixtures {
    fn new(caps: Caps) -> Arc<Fixtures> {
        Arc::new(Fixtures {
            caps,
            sent: Mutex::new(Vec::new()),
        })
    }

    fn sent(&self, f: impl Fn(&QueryRequest) -> bool) -> Vec<QueryRequest> {
        let v = self.sent.lock().unwrap_or_else(PoisonError::into_inner);
        v.iter().filter(|q| f(q)).cloned().collect()
    }
}

fn events(cassette: &str) -> Vec<QueryEvent> {
    let rs = scenes::result_set(cassette);
    let mut v = vec![QueryEvent::Schema(rs.schema_arc().clone())];
    v.extend(rs.chunks().iter().cloned().map(QueryEvent::Rows));
    v.push(QueryEvent::Finished(Finish::default()));
    v
}

#[async_trait]
impl QueryTransport for Fixtures {
    async fn execute(&self, q: QueryRequest) -> Result<QueryStream, QueryError> {
        let evs = if q.sql.starts_with("EXPLAIN PLAN") {
            events(PLAN)
        } else if q.sql.contains("normalized_query_hash") {
            events(BY_TEXT)
        } else if q.sql.contains("system.query_log WHERE") {
            events(FINISH)
        } else {
            vec![QueryEvent::Finished(Finish::default())]
        };
        self.sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(q.clone());
        let (tx, stream) = QueryStream::channel(q.query_id, evs.len() + 1);
        tokio::spawn(async move {
            for e in evs {
                if tx.send(e).await.is_err() {
                    break;
                }
            }
        });
        Ok(stream)
    }
    async fn cancel(&self, _: &str) -> Result<(), QueryError> {
        Ok(())
    }
    fn capabilities(&self) -> Caps {
        self.caps
    }
}

/// A query tab on `default` whose statement ran over `route` (replayed), its resolver on `t`.
fn setup(t: Arc<Fixtures>, route: Route) -> (Runtime<AppState>, TabId) {
    let mut s = AppState::default();
    crate::services::prime(&mut s, "m0-demo.toml", "/fixture/acme")
        .unwrap_or_else(|e| panic!("m0-demo: {e}"));
    let workers = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap_or_else(|e| panic!("runtime: {e}"));
    s.services.set_runtime(workers);
    s.query.resolver = Arc::new(move |_| {
        Ok(Resolved {
            transport: t.clone(),
            route,
            wakes: false,
        })
    });
    s.query.active_target = s
        .inventory
        .store
        .iter()
        .find(|t| t.display_name == "default")
        .map(|t| t.id.clone());
    let id = crate::features::query::new_tab(&mut s);
    s.query
        .tab_mut(id)
        .set_text(&format!("{};\n", scenes::STMT));
    let planned = plan(&s.query.tabs[&id].edit.text, 0..0, 0, RunMode::All);
    let rows = crate::features::results::scenes::decode("[\"c\"]\n[\"UInt64\"]\n[0]\n", 10, None);
    replay(&mut s, id, planned, route, vec![rows]);
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    rt.frame(DT);
    (rt, id)
}

fn click(rt: &mut Runtime<AppState>, k: &str) {
    let (x, y) = rt.find(k).unwrap_or_else(|| panic!("no {k}"));
    rt.pointer_move(x, y);
    rt.frame(DT);
    rt.pointer_down(x, y);
    rt.frame(DT);
    rt.pointer_up(x, y);
    rt.frame(DT);
}

/// Frames until `done` holds (the work runs on the test's runtime).
fn until(rt: &mut Runtime<AppState>, what: &str, done: impl Fn(&AppState) -> bool) {
    for _ in 0..400 {
        rt.frame(DT);
        if done(&rt.state) {
            rt.frame(DT);
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("{what} never happened");
}

/// The results sub-tab segment for pane `id`.
fn pane_segment(rt: &Runtime<AppState>, tab: TabId, id: &str) -> String {
    let e = rt.state.query.tabs[&tab]
        .results
        .active_entry()
        .unwrap_or_else(|| panic!("no entry"));
    let i = crate::features::results::panes::tabs(e)
        .iter()
        .position(|t| t.0 == id)
        .unwrap_or_else(|| panic!("no {id} pane"));
    format!("results/panes/segment{i}")
}

fn explains(t: &Fixtures) -> usize {
    t.sent(|q| q.sql.starts_with("EXPLAIN")).len()
}

#[test]
fn explain_runs_once_indexes_reads_the_plan_and_rerun_asks_again() {
    let t = Fixtures::new(Caps::HTTP);
    let (mut rt, tab) = setup(t.clone(), Route::Http);
    assert!(
        rt.state.query.tabs[&tab].side.pane.is_open(),
        "the schema pane stays open"
    );
    assert_eq!(explains(&t), 0, "nothing until the pane opens");
    let seg = pane_segment(&rt, tab, "explain");
    click(&mut rt, &seg);
    until(&mut rt, "the plan", |s| {
        matches!(super::current(s).plan, Load::Ready(_))
    });
    assert_eq!(explains(&t), 1);
    let q = &t.sent(|q| q.sql.starts_with("EXPLAIN"))[0];
    assert_eq!(q.tag, Some("explain"));
    assert!(q.session.is_none(), "sessionless");
    assert!(q.sql.ends_with(scenes::STMT));
    assert!(rt.find("explain/plan-tree").is_some());
    // Indexes reads the plan already loaded.
    click(&mut rt, "explain/view/segment2");
    for _ in 0..10 {
        rt.frame(DT);
    }
    assert_eq!(explains(&t), 1, "switching to Indexes sends nothing");
    assert!(rt.find("explain/indexes").is_some());
    assert_eq!(super::current(&rt.state).view, super::ExplainView::Indexes);
    // Re-run asks the server again.
    click(&mut rt, "explain/rerun");
    until(&mut rt, "the re-run", |s| {
        matches!(super::current(s).plan, Load::Ready(_))
    });
    assert_eq!(explains(&t), 2);
}

#[test]
fn stats_on_a_local_target_flushes_then_lands_and_drops_the_approximation() {
    let t = Fixtures::new(Caps::HTTP);
    let (mut rt, tab) = setup(t.clone(), Route::Http);
    // WB-027's line was approximate (a processes poll) before the log row lands.
    rt.update(|s, _| {
        if let Some(e) = s.query.tab_mut(tab).results.entries.first_mut() {
            e.status.stats.source = StatsSource::Poll;
        }
    });
    let seg = pane_segment(&rt, tab, "stats");
    click(&mut rt, &seg);
    until(&mut rt, "the query_log row", |s| {
        matches!(super::current(s).stats, StatsLoad::Ready { .. })
    });
    let stats = t.sent(|q| q.tag == Some("stats"));
    let flush = stats.iter().position(|q| q.sql == "SYSTEM FLUSH LOGS");
    let look = stats
        .iter()
        .position(|q| q.sql.contains("FROM system.query_log WHERE"));
    assert!(flush.is_some() && flush < look, "{stats:?}");
    let e = rt.state.query.tabs[&tab]
        .results
        .active_entry()
        .unwrap_or_else(|| panic!("no entry"));
    assert_eq!(
        e.status.stats.source,
        StatsSource::Summary,
        "no `~` any more"
    );
    assert_eq!(e.status.stats.result_rows, 1);
    assert!(rt.find("explain/stats/events").is_some());
}

#[test]
fn a_query_api_run_offers_find_by_text() {
    let t = Fixtures::new(Caps::QUERY_API);
    let (mut rt, tab) = setup(t.clone(), Route::QueryApi);
    let seg = pane_segment(&rt, tab, "stats");
    click(&mut rt, &seg);
    rt.frame(DT);
    assert_eq!(super::current(&rt.state).stats, StatsLoad::NeedsText);
    assert!(
        t.sent(|q| q.tag == Some("stats")).is_empty(),
        "no lookup by a query id"
    );
    click(&mut rt, "explain/stats/find-by-text");
    until(&mut rt, "the text match", |s| {
        matches!(
            super::current(s).stats,
            StatsLoad::Ready { by_text: true, .. }
        )
    });
    let q = t.sent(|q| q.sql.contains("normalized_query_hash"));
    assert_eq!(q.len(), 1);
    assert!(
        q[0].params.is_empty(),
        "the Query API takes no parameters: inlined"
    );
    assert!(q[0].sql.contains("normalizedQueryHash('SELECT count()"));
    assert!(t.sent(|q| q.sql.contains("FLUSH")).is_empty());
    assert!(rt.find("explain/stats/matched").is_some());
}
