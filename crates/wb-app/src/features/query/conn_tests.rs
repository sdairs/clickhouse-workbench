//! `rune::Runtime` tests of the wired transports (FU-03) on the m0-demo inventory: ⌘↩ on the
//! local `default` server goes through `HttpDirect` to `FakeClickHouse` (with the session renewed
//! after code 372), on the password-less Cloud service `analytics` through `ChctlQueryApi` on
//! Services' chctl, and runs wake the UI through Services' waker with no timed frames.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rune::{Env, Key, KeyEvent, Mods, Runtime};
use wb_chctl::fake::Scenario;
use wb_chctl::{Chctl, ChctlError, FakeChctl, Invocation, LineStream, Output};
use wb_core::{Engine, Location, Protocol, Scope, Status, TargetId, Update};
use wb_query::fake::FakeClickHouse;
use wb_query::result::CellRef;
use wb_query::scripted::ScriptedTransport;
use wb_query::transport::{Caps, Finish, QueryEvent, Resolved, Route};

use crate::features::query::new_tab;
use crate::features::query::state::{EntryState, RunOutcome};
use crate::shell::TabId;
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;
const PROJECT: &str = "/home/user/acme";
/// `analytics` in m0-demo: running, no password saved.
const ANALYTICS: &str = "00000000-0000-4000-8000-000000000002";

fn fixtures() -> PathBuf {
    wb_chctl::fake::fixtures_dir()
}

fn tokio_rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap_or_else(|e| panic!("runtime: {e}"))
}

/// m0-demo primed, Services on `rt` with a waker that counts.
fn primed(rt: tokio::runtime::Runtime) -> (AppState, Arc<AtomicUsize>) {
    let mut s = AppState::default();
    crate::services::prime(&mut s, "m0-demo.toml", PROJECT)
        .unwrap_or_else(|e| panic!("m0-demo: {e}"));
    s.services.set_runtime(rt);
    let wakes = Arc::new(AtomicUsize::new(0));
    let w = wakes.clone();
    s.services.set_waker(Arc::new(move || {
        w.fetch_add(1, Ordering::SeqCst);
    }));
    (s, wakes)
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

/// A new tab on `target` holding `text`, the editor unfocused (no caret blink deadlines).
fn tab_with(s: &mut AppState, target: Option<TargetId>, text: &str) -> TabId {
    let id = new_tab(s);
    if let Some(t) = target {
        crate::features::query::target_chip::set_target(s, id, t);
    }
    // Counted requests are the editor's: keep WB-029's schema side pane (same resolver) closed.
    crate::features::query::tests::close_side_pane(s, id);
    let t = s.query.tab_mut(id);
    t.set_text(text);
    t.edit.focused = false;
    id
}

fn run_all(rt: &mut Runtime<AppState>) {
    rt.key(KeyEvent {
        key: Key::Enter,
        mods: Mods {
            cmd: true,
            shift: true,
            ..Mods::default()
        },
    });
    rt.frame(DT);
}

/// Frames (with no logical time passing) until the tab's run is over.
fn wait_idle(rt: &mut Runtime<AppState>, id: TabId) {
    for _ in 0..1000 {
        rt.frame(0.0);
        if !rt.state.query.tabs[&id].running() {
            rt.frame(0.0);
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("the run never finished");
}

/// A deadline someone asked for within the next 50 ms of logical time.
fn soon(rt: &Runtime<AppState>) -> bool {
    rt.wake_deadline().is_some_and(|d| d - rt.clock < 0.05)
}

#[test]
fn local_default_runs_over_http_and_renews_a_lost_session() {
    let tokio = tokio_rt();
    let fake = tokio.block_on(FakeClickHouse::start(
        &fixtures().join("http/handwritten/session-not-found.json"),
    ));
    let (mut s, _) = primed(tokio);
    // Point `default`'s HTTP endpoint at the fake (the fixture says 8123).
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
    let port = s
        .inventory
        .store
        .get(&default)
        .and_then(|t| t.endpoints.iter().find(|e| e.protocol == Protocol::Http))
        .map(|e| e.port);
    assert_eq!(port, Some(fake.port()));
    let id = tab_with(&mut s, Some(default), "SET max_threads = 1;\nSELECT 1 AS n");
    let mut rt = runtime(s);
    let old = rt.state.query.tabs[&id].session.id().clone();
    run_all(&mut rt);
    wait_idle(&mut rt, id);

    let tab = &rt.state.query.tabs[&id];
    assert_eq!(tab.route, Some(Route::Http));
    let states: Vec<_> = tab.results.entries.iter().map(|e| e.state).collect();
    assert_eq!(
        states,
        [EntryState::Done(RunOutcome::Ok); 2],
        "{:?}",
        tab.results.entries
    );
    let rows = &tab.results.entries[1].rows;
    assert_eq!(rows.len(), 1);
    assert!(matches!(rows.cell(0, 0), CellRef::UInt(1)));
    // The server lost the session on the SELECT: a new id, the SET replayed, the SELECT re-sent,
    // and the tab told.
    let new = tab.session.id().clone();
    assert_ne!(old, new);
    assert_eq!(tab.session.recorded(), ["SET max_threads = 1"]);
    assert_eq!(rt.state.toasts.len(), 1);
    let seen: Vec<(String, Option<String>)> = fake
        .requests()
        .into_iter()
        .filter(|r| r.body == "SET max_threads = 1" || r.body == "SELECT 1 AS n")
        .map(|r| (r.body.clone(), r.param("session_id").map(str::to_owned)))
        .collect();
    assert_eq!(
        seen,
        [
            ("SET max_threads = 1".to_owned(), Some(old.0.clone())),
            ("SELECT 1 AS n".to_owned(), Some(old.0.clone())),
            ("SET max_threads = 1".to_owned(), Some(new.0.clone())),
            ("SELECT 1 AS n".to_owned(), Some(new.0.clone())),
        ]
    );
    let f = rt
        .state
        .query
        .finished
        .back()
        .unwrap_or_else(|| panic!("no run logged"));
    assert_eq!((f.route, f.result_rows), (Route::Http, Some(1)));
}

/// A `Chctl` that keeps every invocation (stdin included) and answers from a `FakeChctl`.
struct Recording {
    fake: FakeChctl,
    invs: Mutex<Vec<Invocation>>,
}

#[async_trait::async_trait]
impl Chctl for Recording {
    async fn run(&self, inv: Invocation) -> Result<Output, ChctlError> {
        self.invs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(inv.clone());
        self.fake.run(inv).await
    }
    async fn stream_lines(&self, inv: Invocation) -> Result<LineStream, ChctlError> {
        self.invs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(inv.clone());
        self.fake.stream_lines(inv).await
    }
    fn version(&self) -> &semver::Version {
        self.fake.version()
    }
}

const QUERY_API: &str = r#"
name = "fu-03-query-api"
chctl_version = "0.5.0"

[[rule]]
argv = ["cloud", "service", "query", "00000000-0000-4000-8000-000000000002", "**"]
stdout_inline = '''
["n"]
["UInt8"]
[1]
'''
"#;

#[test]
fn a_cloud_service_without_a_password_runs_through_the_query_api() {
    let (mut s, _) = primed(tokio_rt());
    let scenario = Scenario::parse(QUERY_API, &fixtures()).unwrap_or_else(|e| panic!("{e}"));
    let rec = Arc::new(Recording {
        fake: FakeChctl::new(scenario, crate::services::sink(&s)),
        invs: Mutex::default(),
    });
    // A window's chctl: the resolver builds the Query API on it.
    s.services.chctl = Some(rec.clone());
    let analytics = s
        .inventory
        .store
        .iter()
        .find(|t| matches!(&t.id, TargetId::CloudService { id, .. } if id == ANALYTICS))
        .map(|t| (t.id.clone(), t.status))
        .unwrap_or_else(|| panic!("no analytics service"));
    assert_eq!(analytics.1, Status::Running);
    let id = tab_with(&mut s, Some(analytics.0), "SELECT 1 AS n");
    let mut rt = runtime(s);
    run_all(&mut rt);
    wait_idle(&mut rt, id);

    let tab = &rt.state.query.tabs[&id];
    assert_eq!(tab.route, Some(Route::QueryApi));
    let e = &tab.results.entries[0];
    assert_eq!(e.state, EntryState::Done(RunOutcome::Ok), "{e:?}");
    assert_eq!(e.rows.len(), 1);
    // FakeChctl answered exactly one `cloud service query`, in the cloud cwd, the SQL only on
    // stdin.
    // (WB-016's status check also runs on this chctl; only the query matters here.)
    let calls: Vec<_> = rec
        .fake
        .calls()
        .into_iter()
        .filter(|c| c.args.get(2).is_some_and(|a| a == "query"))
        .collect();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].args[..4], ["cloud", "service", "query", ANALYTICS]);
    assert!(calls[0].rule.is_some());
    assert!(calls[0].args.iter().any(|a| a == "--no-auto-enable"));
    assert!(calls[0].args.iter().all(|a| !a.contains("SELECT")));
    assert_eq!(calls[0].cwd.as_deref(), Some(std::path::Path::new(PROJECT)));
    let invs = rec.invs.lock().unwrap_or_else(|e| e.into_inner());
    let query = invs
        .iter()
        .find(|i| i.args.get(2).is_some_and(|a| a == "query"))
        .unwrap_or_else(|| panic!("no query invocation"));
    let stdin = query.stdin_secret.as_ref().map(|s| s.expose().to_owned());
    assert_eq!(stdin.as_deref(), Some("SELECT 1 AS n"));
    let f = rt
        .state
        .query
        .finished
        .back()
        .unwrap_or_else(|| panic!("no run logged"));
    assert_eq!(f.route, Route::QueryApi);
}

#[test]
fn runs_wake_through_the_services_waker_and_idle_frames_stay_at_zero() {
    let make_state = || {
        let (mut s, wakes) = primed(tokio_rt());
        let t = Arc::new(ScriptedTransport::new(
            vec![(
                Duration::from_millis(300),
                QueryEvent::Finished(Finish::default()),
            )],
            Caps::HTTP,
        ));
        s.query.resolver = Arc::new(move |_| {
            Ok(Resolved {
                transport: t.clone(),
                route: Route::Http,
                wakes: false,
            })
        });
        let id = tab_with(&mut s, None, "SELECT 1");
        (s, wakes, id)
    };

    let (s, wakes, id) = make_state();
    let mut rt = runtime(s);
    // Settle whatever the first frames animate, then hold the logical clock.
    for _ in 0..120 {
        if !soon(&rt) {
            break;
        }
        rt.frame(DT);
    }
    assert!(!soon(&rt), "an idle window asks for timed frames");
    run_all(&mut rt);
    for _ in 0..1000 {
        rt.frame(0.0);
        if !rt.state.query.tabs[&id].running() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        !rt.state.query.tabs[&id].running(),
        "the run never finished"
    );
    // Routed, Begin, the Finished event and Done: one wake each.
    assert_eq!(wakes.load(Ordering::SeqCst), 4);
    // Let any busy-indicator exit transition finish, then confirm idle frames stay at zero.
    for _ in 0..30 {
        if !soon(&rt) {
            break;
        }
        rt.frame(DT);
    }
    assert!(!soon(&rt), "idle again, yet a timed frame is due");
    std::thread::sleep(Duration::from_millis(50));
    rt.frame(0.0);
    assert_eq!(wakes.load(Ordering::SeqCst), 4, "no wakes while idle");

    // While a run is in flight, `shell::poll` itself must not request timed frames (tested on an
    // empty view so the busy tab's `Spinner` animation doesn't populate `wake_deadline`).
    let (s, wakes, id) = make_state();
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(s, |_, _| rune::el(), (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    rt.frame(DT);
    for _ in 0..120 {
        if !soon(&rt) {
            break;
        }
        rt.frame(DT);
    }
    assert!(!soon(&rt), "an idle poll loop asks for timed frames");
    run_all(&mut rt);
    let mut asked = false;
    for _ in 0..1000 {
        rt.frame(0.0);
        if !rt.state.query.tabs[&id].running() {
            break;
        }
        asked |= soon(&rt);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        !rt.state.query.tabs[&id].running(),
        "the run never finished"
    );
    assert!(!asked, "a run in flight asked for timed frames");
    assert_eq!(wakes.load(Ordering::SeqCst), 4);
}
