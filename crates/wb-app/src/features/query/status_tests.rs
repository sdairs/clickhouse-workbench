//! `rune::Runtime` tests of the status line and cancel (WB-027) on the m0-demo inventory: a 10 s
//! stream with progress commits a handful of times while the elapsed text advances; ⌘. on a
//! Query API run abandons it and says the statement may still complete; ⌘. on an `HttpDirect`
//! run kills it on `FakeClickHouse` and confirms it gone; ⌘. with nothing running does nothing.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use rune::{Env, Key, KeyEvent, Mods, Runtime};
use wb_chctl::FakeChctl;
use wb_chctl::fake::Scenario;
use wb_core::{Engine, Location, Protocol, Scope, TargetId, Update};
use wb_query::cancel::CancelOutcome;
use wb_query::fake::{FakeClickHouse, cassette};
use wb_query::progress::Progress;
use wb_query::scripted::ScriptedTransport;
use wb_query::transport::{Caps, Finish, QueryEvent, Resolved, Route, ServerHeaders};

use super::new_tab;
use super::state::{EntryState, RunOutcome};
use crate::shell::TabId;
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;
const PROJECT: &str = "/home/user/acme";
/// `analytics` in m0-demo: running, no password saved.
const ANALYTICS: &str = "00000000-0000-4000-8000-000000000002";

fn primed() -> AppState {
    let mut s = AppState::default();
    crate::services::prime(&mut s, "m0-demo.toml", PROJECT)
        .unwrap_or_else(|e| panic!("m0-demo: {e}"));
    let workers = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap_or_else(|e| panic!("runtime: {e}"));
    s.services.set_runtime(workers);
    // A waker, so nothing in flight asks for timed frames: every commit below is a transition.
    let wakes = Arc::new(AtomicUsize::new(0));
    s.services.set_waker(Arc::new(move || {
        wakes.fetch_add(1, Ordering::SeqCst);
    }));
    s
}

fn tab_with(s: &mut AppState, target: Option<TargetId>, text: &str) -> TabId {
    let id = new_tab(s);
    if let Some(t) = target {
        super::target_chip::set_target(s, id, t);
    }
    super::tests::close_side_pane(s, id);
    let t = s.query.tab_mut(id);
    t.set_text(text);
    t.edit.focused = false;
    id
}

fn runtime(s: AppState) -> Runtime<AppState> {
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    rt.frame(DT);
    rt
}

fn cmd(rt: &mut Runtime<AppState>, key: Key, shift: bool) {
    rt.key(KeyEvent {
        key,
        mods: Mods {
            cmd: true,
            shift,
            ..Mods::default()
        },
    });
    rt.frame(DT);
}

fn run_all(rt: &mut Runtime<AppState>) {
    cmd(rt, Key::Enter, true);
}

fn cancel_key(rt: &mut Runtime<AppState>) {
    cmd(rt, Key::Text(".".into()), false);
}

/// The `text` of the element keyed `key`.
fn text_of(rt: &Runtime<AppState>, key: &str) -> Option<String> {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key))
        .and_then(|e| e.text)
}

/// Frames until `f` holds, sleeping between them (the worker runs on another thread).
fn wait(rt: &mut Runtime<AppState>, what: &str, f: impl Fn(&AppState) -> bool) {
    let until = Instant::now() + Duration::from_secs(20);
    while Instant::now() < until {
        rt.frame(DT);
        if f(&rt.state) {
            rt.frame(DT);
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("timed out waiting for {what}");
}

fn first_byte(s: &AppState, id: TabId) -> bool {
    s.query.tabs[&id]
        .results
        .entries
        .first()
        .is_some_and(|e| e.status.source.is_some())
}

#[test]
fn a_ten_second_stream_commits_a_few_times_while_the_timer_advances() {
    let mut s = primed();
    let mut script = vec![(
        Duration::ZERO,
        QueryEvent::Started(ServerHeaders::default()),
    )];
    for i in 1..=100u64 {
        let p = Progress {
            read_rows: i * 1_000_000,
            read_bytes: i * 8_000_000,
            total_rows_to_read: 100_000_000,
            elapsed_ns: i * 100_000_000,
            ..Progress::default()
        };
        script.push((Duration::from_millis(100), QueryEvent::Progress(p)));
    }
    script.push((
        Duration::from_millis(10),
        QueryEvent::Finished(Finish::default()),
    ));
    let t = Arc::new(ScriptedTransport::new(script, Caps::HTTP));
    s.query.resolver = Arc::new(move |_| {
        Ok(Resolved {
            transport: t.clone(),
            route: Route::Http,
            wakes: false,
        })
    });
    let id = tab_with(&mut s, None, "SELECT count() FROM numbers(100000000)");
    let mut rt = runtime(s);
    rt.check_live_only(false);
    run_all(&mut rt);
    wait(&mut rt, "the first byte", |s| first_byte(s, id));
    let before = rune::commit_generation();
    let started = Instant::now();
    let mut samples = Vec::new();
    while rt.state.query.tabs[&id].running() {
        rt.frame(DT);
        let at = started.elapsed();
        if (samples.is_empty() && at > Duration::from_secs(2))
            || (samples.len() == 1 && at > Duration::from_secs(6))
        {
            let elapsed = text_of(&rt, "query/status/elapsed").unwrap_or_default();
            let rows = text_of(&rt, "query/status/rows").unwrap_or_default();
            let pct = text_of(&rt, "query/status/pct").unwrap_or_default();
            samples.push((elapsed, format!("{rows} {pct}")));
        }
        assert!(at < Duration::from_secs(30), "the run never finished");
        std::thread::sleep(Duration::from_millis(50));
    }
    let commits = rune::commit_generation() - before;
    assert!(commits < 10, "{commits} commits during the stream");
    assert_eq!(samples.len(), 2, "{samples:?}");
    let secs = |t: &str| t.trim_end_matches(" s").parse::<f64>().unwrap_or(0.0);
    assert!(secs(&samples[0].0) >= 1.5, "{samples:?}");
    assert!(
        secs(&samples[1].0) > secs(&samples[0].0) + 3.0,
        "{samples:?}"
    );
    assert!(samples[1].1.contains("rows read ("), "{samples:?}");
    assert_ne!(samples[0].1, samples[1].1, "the counters move too");
    // The final line uses the last progress value.
    rt.frame(DT);
    let line = text_of(&rt, "query/status/text").unwrap_or_default();
    assert!(line.starts_with("OK · 100M rows read"), "{line}");
    assert!(line.contains("10.0 s"), "{line}");
    let f = rt.state.query.finished.back().map(|f| f.read_rows);
    assert_eq!(f, Some(Some(100_000_000)), "history gets the numbers");
}

#[test]
fn cmd_dot_on_the_query_api_abandons_and_says_it_may_complete() {
    let mut s = primed();
    let path = wb_chctl::fake::fixtures_dir().join("scenarios/query-api-hang.toml");
    let scenario = Scenario::load(&path).unwrap_or_else(|e| panic!("{e}"));
    let fake = Arc::new(FakeChctl::new(scenario, crate::services::sink(&s)));
    s.services.chctl = Some(fake.clone());
    let analytics = s
        .inventory
        .store
        .iter()
        .find(|t| matches!(&t.id, TargetId::CloudService { id, .. } if id == ANALYTICS))
        .map(|t| t.id.clone())
        .unwrap_or_else(|| panic!("no analytics"));
    let id = tab_with(&mut s, Some(analytics), "SELECT count() FROM events");
    let mut rt = runtime(s);
    // ⌘. with nothing running does nothing.
    cancel_key(&mut rt);
    assert!(!rt.state.query.tabs[&id].status.cancelling);
    run_all(&mut rt);
    wait(&mut rt, "the Query API to start", |s| first_byte(s, id));
    assert!(rt.find("query/cancel").is_some());
    assert_eq!(
        text_of(&rt, "query/status/text").as_deref(),
        Some("waiting for the Query API")
    );
    cancel_key(&mut rt);
    wait(&mut rt, "the run to stop", |s| !s.query.tabs[&id].running());

    let e = &rt.state.query.tabs[&id].results.entries[0];
    assert_eq!(e.state, EntryState::Done(RunOutcome::Cancelled));
    let note = e.status.cancel.as_ref().map(|n| &n.outcome);
    assert_eq!(note, Some(&CancelOutcome::Abandoned));
    let words = text_of(&rt, "query/cancel-notice").unwrap_or_default();
    assert!(words.contains("may still complete"), "{words}");
    assert!(words.contains("analytics"), "{words}");
    assert!(rt.find("query/show-running").is_some());
    let f = rt
        .state
        .query
        .finished
        .back()
        .unwrap_or_else(|| panic!("no run logged"));
    assert_eq!(
        (f.route, f.outcome),
        (Route::QueryApi, RunOutcome::Cancelled)
    );
    assert_eq!(
        fake.calls()
            .iter()
            .filter(|c| c.args.get(2).is_some_and(|a| a == "query"))
            .count(),
        1
    );
}

#[test]
fn cmd_dot_over_http_kills_the_query_and_confirms_it_gone() {
    let tokio = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap_or_else(|e| panic!("{e}"));
    let dir = wb_chctl::fake::fixtures_dir().join("http/handwritten");
    let mut cs = Vec::new();
    for case in ["cancel-hang", "kill-query", "processes-empty"] {
        cs.extend(
            cassette::load(&dir.join(format!("{case}.json"))).unwrap_or_else(|e| panic!("{e}")),
        );
    }
    let fake = tokio.block_on(FakeClickHouse::with(cs));
    let mut s = primed();
    // Point the local servers' HTTP endpoints at the fake.
    let targets: Vec<_> = s
        .inventory
        .store
        .iter()
        .filter(|t| t.kind == Engine::ClickHouse && matches!(t.location, Location::Local { .. }))
        .cloned()
        .map(|mut t| {
            for e in &mut t.endpoints {
                if e.protocol == Protocol::Http {
                    e.port = fake.port();
                }
            }
            t
        })
        .collect();
    s.inventory.store.apply(Update {
        scope: Scope::LocalProject {
            project: PathBuf::from(PROJECT),
            engine: Engine::ClickHouse,
        },
        targets,
        at: 0.0,
    });
    let default = TargetId::LocalClickHouse {
        project: PathBuf::from(PROJECT),
        name: "default".into(),
    };
    let id = tab_with(
        &mut s,
        Some(default),
        "SELECT number, sleepEachRow(1) FROM numbers(100);\nSELECT 2",
    );
    let mut rt = runtime(s);
    run_all(&mut rt);
    wait(&mut rt, "the first byte", |s| first_byte(s, id));
    cancel_key(&mut rt);
    assert_eq!(
        text_of(&rt, "query/status/text").as_deref(),
        Some("cancelling…")
    );
    wait(&mut rt, "the run to stop", |s| !s.query.tabs[&id].running());

    let tab = &rt.state.query.tabs[&id];
    assert_eq!(
        tab.results.entries.len(),
        1,
        "Run All stopped at the cancel"
    );
    let e = &tab.results.entries[0];
    assert_eq!(e.state, EntryState::Done(RunOutcome::Cancelled));
    assert_eq!(
        e.status.cancel.as_ref().map(|n| &n.outcome),
        Some(&CancelOutcome::Cancelled)
    );
    // (HttpDirect holds the hung stream's one decoded row until its next read, so none reached
    // the grid; rows that did are kept, which `query-cancelled` shows.)
    let words = text_of(&rt, "query/cancel-notice").unwrap_or_default();
    assert!(words.contains("gone from system.processes"), "{words}");
    let qid = e.query_id.clone().unwrap_or_default();
    let kill = fake
        .requests()
        .into_iter()
        .find(|r| r.is_kill())
        .unwrap_or_else(|| panic!("no KILL QUERY"));
    assert_eq!(kill.param("param_qid"), Some(qid.as_str()));
    assert_eq!(kill.param("session_id"), None, "the kill is sessionless");
    assert!(kill.body.ends_with("ASYNC"));
}

#[test]
fn messages_say_cancelling_until_the_server_confirms_the_stop() {
    let words = |scene: fn(&mut AppState)| {
        let mut s = AppState::default();
        scene(&mut s);
        // The Messages sub-tab, whichever the scene opened.
        for t in s.query.tabs.values_mut() {
            for e in &mut t.results.entries {
                e.pane = Some("messages");
            }
        }
        let mut rt = runtime(s);
        for _ in 0..10 {
            rt.frame(DT);
        }
        text_of(&rt, "results/messages/text").unwrap_or_default()
    };
    let still = words(super::status_scenes::still_running);
    assert!(still.starts_with("Cancelling"), "{still}");
    let done = words(super::status_scenes::cancelled);
    assert!(done.starts_with("Cancelled"), "{done}");
}
