//! `rune::Runtime` tests of Connections (WB-037) over the m0-demo inventory: Live and Last N hours
//! on `FakeClickHouse` (`fixtures/connections/http-*.json`) through `HttpDirect`, the kill confirm
//! (one `KILL QUERY … ASYNC`, none on Cancel, the typed name on prod), Live pausing while hidden,
//! "query_log is off", pinning a consumer, and over `FakeChctl` an idle Cloud service never queried
//! and kill disabled under OAuth.

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design

use std::sync::Arc;
use std::time::Duration;

use rune::{Env, Key, KeyEvent, Mods, Runtime, TextEdit};
use wb_core::consumers::ConsumerStore;
use wb_core::persist::FileKind;
use wb_core::{EnvTag, TargetId};
use wb_query::fake::{FakeClickHouse, RecordedRequest, cassette};
use wb_query::http::{HttpDirect, HttpEndpoint};
use wb_query::transport::{Resolved, Route};

use super::{History, KIND, open, scenes};
use crate::features::env_tags::confirm;
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;
/// The agent's long query in `processes-local.json`.
const QID: &str = "00000000-0000-4000-8000-00000000c001";

struct Rig {
    rt: Runtime<AppState>,
    fake: FakeClickHouse,
    target: TargetId,
    _tokio: tokio::runtime::Runtime,
}

fn tokio_rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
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
    rt
}

/// m0-demo with `default`'s Connections tab open, every query going to a `FakeClickHouse`
/// with `cassettes` over `HttpDirect`.
fn rig(cassettes: &str) -> Rig {
    let tokio = tokio_rt();
    let c = cassette::load(&scenes::fixtures_dir().join(cassettes)).unwrap();
    let fake = tokio.block_on(FakeClickHouse::with(c));
    let http = Arc::new(HttpDirect::new(HttpEndpoint::local(fake.port())).unwrap());
    let mut s = AppState::default();
    crate::services::prime(&mut s, "m0-demo.toml", scenes::PROJECT).unwrap();
    s.query.resolver = Arc::new(move |_t| {
        Ok(Resolved {
            transport: http.clone(),
            route: Route::Http,
            wakes: false,
        })
    });
    s.connections.exec = Some(tokio.handle().clone());
    let target = scenes::local(&s).unwrap();
    open(&mut s, target.clone());
    Rig {
        rt: runtime(s),
        fake,
        target,
        _tokio: tokio,
    }
}

impl Rig {
    /// Frames (no logical time) and real time for the workers, until `f` holds.
    fn until(&mut self, what: &str, f: impl Fn(&AppState) -> bool) {
        for _ in 0..800 {
            self.rt.frame(0.0);
            if f(&self.rt.state) {
                self.rt.frame(0.0);
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("never reached: {what}");
    }

    fn loaded(&mut self) {
        let t = self.target.clone();
        self.until("Live and Last N hours", move |s| {
            s.connections
                .views
                .get(&t)
                .is_some_and(|v| v.live.is_some() && v.history.is_some() && !v.history_busy)
        });
        // Let the rows settle where they are drawn before pressing them.
        for _ in 0..30 {
            self.rt.frame(DT);
        }
    }

    fn requests(&self, f: impl Fn(&RecordedRequest) -> bool) -> usize {
        self.fake.requests().iter().filter(|r| f(r)).count()
    }

    fn kills(&self) -> Vec<RecordedRequest> {
        self.fake
            .requests()
            .into_iter()
            .filter(RecordedRequest::is_kill)
            .collect()
    }

    fn click(&mut self, key: &str) {
        let (x, y) = self.rt.find(key).unwrap_or_else(|| panic!("no {key}"));
        self.rt.pointer_move(x, y);
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.rt.frame(DT);
        self.rt.frame(DT);
    }

    fn type_text(&mut self, t: &str) {
        for c in t.chars() {
            self.rt.key(KeyEvent {
                key: Key::Text(c.to_string()),
                mods: Mods::default(),
            });
        }
        self.rt.frame(DT);
    }
}

fn is_live(r: &RecordedRequest) -> bool {
    r.body.contains("FROM system.processes") && !r.is_kill()
}

#[test]
fn selecting_a_live_row_shows_its_full_query_in_the_inspector() {
    let mut r = rig("http-local.json");
    r.loaded();
    r.click(&format!("connections/live/row/{QID}"));
    assert_eq!(
        r.rt.state.shell.selection,
        crate::feature::Selection::Item {
            feature: KIND,
            id: format!("{}{QID}", super::LIVE_SEL),
        }
    );
    assert!(r.rt.find("inspector/connections/live/query").is_some());
    assert!(r.rt.find("inspector/connections/live/query-id").is_some());
    assert!(r.rt.find("inspector/connections/live/read").is_some());
    assert!(
        r.rt.state.connections.live_rows[0]
            .row
            .query
            .lines()
            .count()
            > 1,
        "the fixture's query spans lines"
    );
    // The whole query wraps in the inspector: several lines, not the table's one.
    let (insp, _) = r.rt.presented("inspector/connections/live/query").unwrap();
    let (cell, _) =
        r.rt.presented(&format!("connections/live/query/{QID}"))
            .unwrap();
    assert!(insp[3] >= cell[3] * 3.0, "{insp:?} vs a line {cell:?}");
    // The table's first line keeps its floor beside the inspector at 1280 px.
    assert!(
        cell[2] >= super::view::LIVE_QUERY_MIN - 24.0,
        "query cell {cell:?}"
    );

    // Kill from the inspector goes through the same confirm.
    r.click("connections/inspector-kill");
    assert!(r.rt.state.env_tags.confirm.is_open());
    r.click("env_tags/confirm/cancel");

    // A history group takes the selection back.
    let key = r.rt.state.connections.groups[0].key.clone();
    r.click(&format!("connections/history/row/{key}"));
    assert_eq!(
        r.rt.state.connections.selected.as_deref(),
        Some(key.as_str())
    );
    assert_eq!(r.rt.state.connections.live_table.selected_len(), 0);
    assert!(r.rt.find("inspector/connections/live/query").is_none());
}

#[test]
fn confirming_a_kill_sends_one_kill_query_and_cancel_sends_none() {
    let mut r = rig("http-local.json");
    r.loaded();
    let kill = format!("connections/live/kill/{QID}");

    r.click(&kill);
    assert!(r.rt.state.env_tags.confirm.is_open(), "✕ asks first");
    r.click("env_tags/confirm/cancel");
    assert!(!r.rt.state.env_tags.confirm.is_open());
    std::thread::sleep(Duration::from_millis(100));
    r.rt.frame(0.0);
    assert!(r.kills().is_empty(), "Cancel sends nothing");

    r.click(&kill);
    r.click("env_tags/confirm/ok");
    let t = r.target.clone();
    r.until("the kill landed", move |s| {
        s.connections
            .views
            .get(&t)
            .is_some_and(|v| v.cancelling.contains_key(QID))
    });
    let kills = r.kills();
    assert_eq!(kills.len(), 1, "exactly one KILL QUERY");
    assert!(
        kills[0]
            .body
            .ends_with("KILL QUERY WHERE query_id = {qid:String} ASYNC"),
        "{}",
        kills[0].body
    );
    assert_eq!(kills[0].param("param_qid"), Some(QID));
    assert_eq!(kills[0].param("readonly"), None, "a kill is not a read");
    // The row says so until it leaves system.processes (the cassette keeps listing it).
    r.rt.frame(DT);
    assert!(
        r.rt.find(&format!("connections/live/cancelling/{QID}"))
            .is_some()
    );
    // Ten seconds on it is "still running".
    for _ in 0..12 {
        r.rt.frame(1.0);
        std::thread::sleep(Duration::from_millis(5));
    }
    r.until("stuck", |s| {
        s.connections
            .view()
            .is_some_and(|v| v.cancelling.get(QID).is_some_and(|c| c.stuck))
    });
    assert!(
        r.rt.find(&format!("connections/live/stuck/{QID}"))
            .is_some()
    );
    assert_eq!(r.kills().len(), 1, "nothing re-sent");
}

#[test]
fn on_prod_confirm_waits_for_the_typed_name() {
    let mut r = rig("http-local.json");
    r.loaded();
    let t = r.target.clone();
    let store = r.rt.state.store.store().clone();
    r.rt.state.env_tags.use_store(Some(store));
    crate::features::env_tags::set(&mut r.rt.state, &t, Some(EnvTag::Prod));
    r.rt.frame(DT);
    r.click(&format!("connections/live/kill/{QID}"));
    assert!(r.rt.state.env_tags.confirm.is_open());
    assert!(!confirm::can_confirm(&r.rt.state));
    r.click("env_tags/confirm/ok");
    assert!(
        r.rt.state.env_tags.confirm.is_open(),
        "a disabled Confirm does nothing"
    );
    r.click("env_tags/confirm/typed");
    r.type_text("defaul");
    assert!(!confirm::can_confirm(&r.rt.state));
    r.type_text("t");
    assert!(confirm::can_confirm(&r.rt.state));
    assert!(r.kills().is_empty());
    r.click("env_tags/confirm/ok");
    r.until("the kill", |s| {
        s.connections
            .view()
            .is_some_and(|v| v.cancelling.contains_key(QID))
    });
    assert_eq!(r.kills().len(), 1);
}

#[test]
fn live_refresh_stops_while_the_tab_is_hidden() {
    let mut r = rig("http-local.json");
    r.loaded();
    let before = r.requests(is_live);
    // Ten virtual seconds showing: a read every 2 s.
    for _ in 0..100 {
        r.rt.frame(0.1);
        std::thread::sleep(Duration::from_millis(3));
    }
    std::thread::sleep(Duration::from_millis(50));
    r.rt.frame(0.0);
    let shown = r.requests(is_live) - before;
    assert!((4..=6).contains(&shown), "{shown} Live reads in 10 s");
    // Another tab in front: ten more virtual seconds, no reads.
    crate::features::query::new_tab(&mut r.rt.state);
    r.rt.frame(DT);
    std::thread::sleep(Duration::from_millis(50));
    let hidden_from = r.requests(is_live);
    for _ in 0..100 {
        r.rt.frame(0.1);
        std::thread::sleep(Duration::from_millis(3));
    }
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(r.requests(is_live), hidden_from, "no reads while hidden");
    assert!(r.rt.state.connections.shown.is_none());
    // Back in front: it reads again.
    let id = *r.rt.state.connections.tabs.keys().next().unwrap();
    r.rt.state.shell.tabs.activate(id);
    r.until("a read after showing", move |_| true);
    std::thread::sleep(Duration::from_millis(50));
    r.rt.frame(0.0);
    assert!(r.requests(is_live) > hidden_from);
}

#[test]
fn reopening_the_tab_runs_last_n_hours_again() {
    let mut r = rig("http-local.json");
    r.loaded();
    let is_history = |q: &RecordedRequest| q.body.contains("FROM system.query_log");
    assert_eq!(r.requests(is_history), 1);
    let id = *r.rt.state.connections.tabs.keys().next().unwrap();
    r.rt.state.shell.tabs.close(id);
    r.rt.state.shell.sync();
    r.rt.frame(DT);
    assert!(r.rt.state.connections.tabs.is_empty());
    assert!(r.rt.state.connections.shown.is_none());
    let t = r.target.clone();
    open(&mut r.rt.state, t);
    for _ in 0..800 {
        r.rt.frame(0.0);
        if r.requests(is_history) >= 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(r.requests(is_history), 2);
}

#[test]
fn reads_are_tagged_and_hide_the_apps_own_queries() {
    let mut r = rig("http-local.json");
    r.loaded();
    let reqs = r.fake.requests();
    let ours: Vec<_> = reqs
        .iter()
        .filter(|q| q.body.contains("system.processes") || q.body.contains("query_log"))
        .collect();
    assert!(!ours.is_empty());
    for q in ours {
        assert!(q.body.starts_with("/* chwb:connections */ "), "{}", q.body);
        assert_eq!(q.param("log_comment"), Some("chwb:connections"));
    }
    // The fixture's fourth row is this app's own query: hidden until the switch is on.
    let hidden = "connections/live/row/00000000-0000-4000-8000-00000000c004";
    assert!(r.rt.find(&format!("connections/live/row/{QID}")).is_some());
    assert!(r.rt.find(hidden).is_none());
    r.click("connections/show-workbench");
    assert!(r.rt.find(hidden).is_some());
}

#[test]
fn missing_query_log_is_explained_not_an_error() {
    let mut r = rig("http-no-query-log.json");
    r.loaded();
    assert!(matches!(
        r.rt.state
            .connections
            .view()
            .and_then(|v| v.history.clone()),
        Some(Ok(History::NoQueryLog))
    ));
    assert!(r.rt.find("connections/no-query-log").is_some());
    assert!(r.rt.find("connections/history/error").is_none());
    assert!(
        r.rt.find("connections/no-query-log/copy").is_some(),
        "local servers get the chctl hint"
    );
    assert_eq!(
        r.requests(|q| q.body.contains("FROM system.query_log")),
        0,
        "the aggregation never runs"
    );
}

#[test]
fn pinning_a_group_saves_it_lists_it_first_and_survives_a_reload() {
    let mut r = rig("http-local.json");
    r.loaded();
    let key =
        r.rt.state
            .connections
            .groups
            .iter()
            .find(|g| g.user == "etl")
            .map(|g| g.key.clone())
            .unwrap();
    assert_ne!(
        r.rt.state.connections.groups[0].key, key,
        "not first before"
    );
    r.click(&format!("connections/pin/{key}"));
    assert!(r.rt.state.connections.pin.is_some());
    r.rt.state.connections.pin.as_mut().unwrap().name = TextEdit::new("nightly-etl");
    r.click("connections/pin-dialog/save");
    assert!(r.rt.state.connections.pin.is_none());
    assert_eq!(r.rt.state.connections.groups[0].key, key, "pinned first");
    assert!(r.rt.find(&format!("connections/pin/{key}")).is_none());
    assert!(
        r.rt.find(&format!("connections/history/row/{key}"))
            .is_some()
    );

    let store = r.rt.state.store.store().clone();
    let bytes = store
        .read(FileKind::Consumers)
        .unwrap()
        .expect("consumers.toml written");
    let text = String::from_utf8(bytes).unwrap();
    assert!(text.contains("name = \"nightly-etl\""), "{text}");
    let reloaded = ConsumerStore::load_from(store.as_ref()).unwrap();
    let g = r.rt.state.connections.groups[0].client_group();
    assert_eq!(
        reloaded.matching(&r.target, &g).map(|p| p.name.as_str()),
        Some("nightly-etl")
    );

    // Let the dialog exit and the pinned row settle at the top before pressing it.
    for _ in 0..30 {
        r.rt.frame(DT);
    }
    // Unpin from the inspector.
    r.click(&format!("connections/history/row/{key}"));
    assert_eq!(
        r.rt.state.connections.selected.as_deref(),
        Some(key.as_str())
    );
    r.click("connections/unpin");
    assert!(r.rt.state.connections.consumers.is_empty());
    assert!(r.rt.find(&format!("connections/pin/{key}")).is_some());
}

fn cloud_app(tokio: &tokio::runtime::Runtime) -> AppState {
    let mut s = AppState::default();
    crate::services::prime(&mut s, "connections-cloud.toml", scenes::PROJECT).unwrap();
    s.connections.exec = Some(tokio.handle().clone());
    s
}

fn service(s: &AppState, name: &str) -> TargetId {
    s.inventory
        .store
        .iter()
        .find(|t| t.display_name == name)
        .map(|t| t.id.clone())
        .unwrap()
}

fn queries(fake: &wb_chctl::FakeChctl) -> usize {
    fake.calls()
        .into_iter()
        .chain(fake.unmatched())
        .filter(|c| {
            c.args
                .starts_with(&["cloud".into(), "service".into(), "query".into()])
        })
        .count()
}

#[test]
fn an_idle_cloud_service_is_never_queried() {
    let tokio = tokio_rt();
    let mut s = cloud_app(&tokio);
    let fake = s.services.fake().cloned().unwrap();
    let idle = service(&s, "staging-eu");
    open(&mut s, idle.clone());
    let mut rt = runtime(s);
    for _ in 0..60 {
        rt.frame(0.5);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        queries(&fake),
        0,
        "no `cloud service query` for an idle service"
    );
    assert!(rt.find("connections/idle").is_some());
    // Its ClickPipes still come from chctl.
    assert!(
        fake.calls()
            .iter()
            .any(|c| c.args[..3] == ["cloud", "clickpipe", "list"])
    );

    // The running one is queried (over the Query API: no password saved).
    let prod = service(&rt.state, "prod-eu");
    open(&mut rt.state, prod);
    for _ in 0..200 {
        rt.frame(0.1);
        if queries(&fake) > 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(queries(&fake) > 0, "a running service is queried");
}

#[test]
fn kill_is_disabled_on_an_oauth_cloud_target() {
    let mut s = AppState::default();
    scenes::cloud_scene(&mut s);
    let mut rt = runtime(s);
    rt.frame(DT);
    rt.frame(DT);
    assert_eq!(
        rt.state.cloud_auth.write_ability(),
        crate::features::cloud_auth::WriteAbility::NeedsApiKey
    );
    let key = format!("connections/live/kill/{QID}");
    let els = rt.elements();
    let b = els
        .iter()
        .find(|e| e.key.as_deref() == Some(key.as_str()))
        .unwrap_or_else(|| panic!("no {key}"));
    assert!(!b.focusable, "disabled");
    assert!(b.help.as_deref().is_some_and(|h| h.contains("OAuth")));
    // The Cloud side read the scenario's fixtures.
    assert!(rt.find("connections/pipes/0").is_some());
    assert!(rt.find("connections/endpoints/saved").is_some());
    assert!(rt.find("connections/endpoints/service").is_some());
    // At 1280 x 800 the ✕ stays inside the Live table and the endpoints line on screen.
    let (tbl, _) = rt.presented("connections/live").unwrap();
    let (x, _) = rt.presented(&key).unwrap();
    assert!(x[0] + x[2] <= tbl[0] + tbl[2] + 0.5, "{x:?} past {tbl:?}");
    let t = rt.state.connections.shown.clone().unwrap();
    let page = crate::features::cloud_services::page::page_key(&t);
    let (pg, _) = rt.presented(&page).unwrap();
    let (ep, _) = rt.presented("connections/endpoints/service").unwrap();
    assert!(
        ep[1] + ep[3] <= pg[1] + pg[3],
        "endpoints at {ep:?} below {pg:?}"
    );
    // Pressing it asks nothing.
    let (x, y) = rt.find(&key).unwrap();
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(DT);
    assert!(!rt.state.env_tags.confirm.is_open());
}

/// Every scene renders its state's keys.
#[test]
fn scenes_show_their_state() {
    type Case = (fn(&mut AppState), &'static str);
    let cases: &[Case] = &[
        (scenes::local_scene, "connections/history"),
        (scenes::no_query_log, "connections/no-query-log"),
        (scenes::live_selected, "inspector/connections/live/query"),
        (scenes::kill_confirm, "env_tags/confirm"),
        (scenes::kill_prod, "env_tags/confirm/typed"),
        (scenes::idle, "connections/idle"),
        (scenes::error, "connections/history/error"),
        (scenes::loading, "connections/history/loading"),
        (scenes::empty, "connections/history/empty"),
    ];
    for (f, key) in cases {
        let mut s = AppState::default();
        f(&mut s);
        let mut rt = runtime(s);
        rt.frame(DT);
        assert!(rt.find(key).is_some(), "{key}");
    }
    assert_eq!(KIND, "connections");
}

/// FU-12 7, 16: an idle Cloud service's Connections offers Wake. Read-only (OAuth) it is
/// disabled with the reason and "Use API key…"; with an API key it runs WB-019's Wake.
#[test]
fn an_idle_service_offers_wake() {
    let mut s = AppState::default();
    scenes::idle(&mut s);
    let mut rt = runtime(s);
    rt.frame(1.0 / 60.0);
    let focusable = |rt: &Runtime<AppState>, key: &str| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("no {key}"))
            .focusable
    };
    assert!(!focusable(&rt, "connections/wake"), "read-only: disabled");
    assert!(rt.find("connections/wake/use-key").is_some());

    let mut s = AppState::default();
    crate::features::cloud_lifecycle::scenes::on(&mut s, "cloud-wake-ok");
    let staging = crate::features::cloud_lifecycle::scenes::service(
        crate::features::cloud_lifecycle::scenes::STAGING,
    );
    let tab = crate::features::cloud_services::page::open(&mut s, &staging);
    if let Some(p) = s.cloud_services.pages.get_mut(&tab) {
        p.tab = KIND;
    }
    let mut rt = runtime(s);
    rt.frame(1.0 / 60.0);
    assert!(focusable(&rt, "connections/wake"), "an API key: enabled");
    assert!(rt.find("connections/wake/use-key").is_none());
    let (x, y) = rt.find("connections/wake").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    // staging is untagged: Wake runs at once (a tagged one confirms first) as WB-019's job.
    if rt.state.env_tags.confirm.is_open() {
        confirm::resolve(&mut rt.state, true);
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        crate::features::cloud_lifecycle::actions::check(
            &rt.state,
            crate::features::cloud_lifecycle::jobs::Lifecycle::Wake
        )
        .err(),
        Some(crate::features::cloud_lifecycle::actions::BUSY),
        "the Wake job runs"
    );
    assert!(matches!(
        &rt.state.shell.selection,
        crate::feature::Selection::Item { id, .. } if *id == staging.key()
    ));
}
