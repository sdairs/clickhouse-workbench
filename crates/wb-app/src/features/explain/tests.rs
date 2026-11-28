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

/// Opens results pane `id`: its sub-tab segment, or through "More ▾" when the sub-tab didn't
/// fit beside the side pane (FU-16 item 1).
fn open_pane(rt: &mut Runtime<AppState>, tab: TabId, id: &str) {
    let e = rt.state.query.tabs[&tab]
        .results
        .active_entry()
        .unwrap_or_else(|| panic!("no entry"));
    let title = crate::features::results::panes::tabs(e)
        .iter()
        .find(|t| t.0 == id)
        .unwrap_or_else(|| panic!("no {id} pane"))
        .1;
    let panes_seg = format!("{}/segment", rune::path_segment("results/panes"));
    let shown = rt
        .elements()
        .into_iter()
        .find(|e| e.path.contains(&panes_seg) && e.label.as_deref() == Some(title))
        .and_then(|e| e.key);
    match shown {
        Some(seg) => click(rt, &format!("results/panes/{seg}")),
        None => {
            click(rt, crate::features::results::panes::MORE_KEY);
            click(rt, &format!("results/panes-more/{id}"));
        }
    }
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
    open_pane(&mut rt, tab, "explain");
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
    open_pane(&mut rt, tab, "stats");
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
    open_pane(&mut rt, tab, "stats");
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

/// FU-11 item 17: the message's "position N" counts from the EXPLAIN-prefixed text; the card
/// shows positions in the statement the user wrote.
#[test]
fn explain_error_positions_map_back_onto_the_statement() {
    let mut s = AppState::default();
    scenes::error(&mut s);
    let e = s
        .explain
        .entries
        .values()
        .find_map(|x| match &x.plan {
            Load::Failed(QueryError::Server(se)) => Some(se.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no failed plan"));
    let sql = "SELECT count( FROM default.t";
    let p = e.position.unwrap_or_else(|| panic!("no position"));
    assert_eq!(&sql[p.byte..p.byte + 7], "default");
    let msg = super::error::unshift_message(&e);
    // `default` is 1-based position 20, the `(` position 13.
    assert!(msg.contains("position 20 "), "{msg}");
    assert!(msg.contains("position 13 "), "{msg}");
    assert!(!msg.contains("position 104"), "{msg}");
    // A position the parser dropped (inside the clause) leaves the message alone.
    let dropped = wb_query::error::ServerError {
        position: None,
        ..e.clone()
    };
    assert_eq!(super::error::unshift_message(&dropped), dropped.message);
}

/// FU-11 item 20: "Waiting for the server's query log" is the poll-only path. The local,
/// untagged `default` flushes first (it never waits), so the waiting scene runs on a target that
/// polls.
#[test]
fn the_waiting_scene_is_on_a_target_that_polls() {
    use wb_query::query_log::{FlushPolicy, flush_policy};
    let mut s = AppState::default();
    scenes::stats_waiting(&mut s);
    let t = s
        .query
        .tabs
        .values()
        .next()
        .unwrap_or_else(|| panic!("no tab"));
    let id = t.target.clone().unwrap_or_else(|| panic!("no target"));
    assert_eq!(
        flush_policy(&id, s.env_tags.tags.get(&id)),
        FlushPolicy::PollOnly
    );
    let local = s
        .inventory
        .store
        .iter()
        .find(|t| t.display_name == "default" && t.kind == wb_core::Engine::ClickHouse)
        .map(|t| t.id.clone())
        .unwrap_or_else(|| panic!("no default"));
    assert_eq!(
        flush_policy(&local, s.env_tags.tags.get(&local)),
        FlushPolicy::FlushFirst
    );
}

/// FU-11 item 13: Stats' empty states are the shared one, Ready has Re-run, and a long events
/// table cuts its last row in half.
#[test]
fn stats_states_use_the_shared_empty_state() {
    for scene in [
        scenes::stats_not_found as fn(&mut AppState),
        scenes::stats_not_logged,
        scenes::stats_no_query_log,
    ] {
        let mut s = AppState::default();
        scene(&mut s);
        let env = Env {
            system_dark: true,
            scale: 2.0,
        };
        let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
        rt.frame(0.0);
        rt.frame(DT);
        assert!(rt.find("explain/stats/empty/state").is_some());
    }
    assert!(super::stats::events_height(40) < super::stats::events_height(12) + 1.0);
    assert!(super::stats::events_height(40) > super::stats::events_height(11));
}
