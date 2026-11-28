#![allow(clippy::expect_used, clippy::unwrap_used)]
//! `rune::Runtime` tests of WB-049 on `ScriptedTransport` (and `FakeClickHouse` for the wire):
//! the typed-name dialog before a prod DROP, read-only runs and the write warning on a locked
//! tab, the Query API block, unlock never persisting, and relocking on tag and target changes.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use rune::{Env, Key, KeyEvent, Mods, Runtime};
use wb_core::safety::query::Unlock;
use wb_core::{EnvTag, Protocol, Scope, TargetId, Update};
use wb_query::fake::FakeClickHouse;
use wb_query::scripted::ScriptedTransport;
use wb_query::transport::{Caps, QueryRequest, Resolved, Route};

use super::scenes::{PROD, prod_tab};
use crate::features::env_tags::confirm;
use crate::shell::TabId;
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

fn workers() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap()
}

/// A prod tab (`prod-eu`, over HTTP) holding `text`, every run going to `t`.
fn setup(t: &Arc<ScriptedTransport>, text: &str) -> (Runtime<AppState>, TabId) {
    let mut s = AppState::default();
    let id = prod_tab(&mut s, text);
    s.services.set_runtime(workers());
    let t = t.clone();
    s.query.resolver = Arc::new(move |_| {
        Ok(Resolved {
            transport: t.clone(),
            route: Route::Http,
            wakes: false,
        })
    });
    close_side_pane(&mut s, id);
    s.completion.enabled = false;
    (runtime(s), id)
}

fn close_side_pane(s: &mut AppState, id: TabId) {
    let pane = &mut s.query.tab_mut(id).side.pane;
    if pane.is_open() {
        pane.toggle();
    }
}

fn runtime(s: AppState) -> Runtime<AppState> {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    rt.frame(DT);
    rt
}

fn transport() -> Arc<ScriptedTransport> {
    Arc::new(ScriptedTransport::new(Vec::new(), Caps::HTTP))
}

/// The user's requests (the app's own carry a `chwb` tag).
fn sent(t: &ScriptedTransport) -> Vec<QueryRequest> {
    t.requests()
        .into_iter()
        .filter(|r| r.tag.is_none())
        .collect()
}

fn frames(rt: &mut Runtime<AppState>, n: usize) {
    rt.invalidate();
    for _ in 0..n {
        rt.frame(DT);
    }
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
    // Let layout moves settle (a new banner slides the editor down).
    frames(rt, 40);
}

fn click(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
    rt.pointer_down(x, y);
    rt.frame(DT);
    rt.pointer_up(x, y);
    frames(rt, 40);
}

fn shown(rt: &Runtime<AppState>, key: &str) -> Option<String> {
    let els = rt.elements();
    let e = els
        .iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(key))?;
    Some(
        e.label
            .clone()
            .or_else(|| e.text.clone())
            .unwrap_or_default(),
    )
}

fn type_text(rt: &mut Runtime<AppState>, text: &str) {
    for c in text.chars() {
        rt.key(KeyEvent {
            key: Key::Text(c.to_string()),
            mods: Mods::default(),
        });
        rt.frame(DT);
    }
}

fn wait_idle(rt: &mut Runtime<AppState>, id: TabId) {
    for _ in 0..400 {
        rt.frame(DT);
        let t = &rt.state.query.tabs[&id];
        if !t.running() && rt.state.prodsafety.go.is_none() {
            rt.frame(DT);
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("the run never finished");
}

fn set_text(rt: &mut Runtime<AppState>, id: TabId, text: &str) {
    rt.state.query.tab_mut(id).set_text(text);
    frames(rt, 40);
}

fn prod_id(rt: &Runtime<AppState>) -> TargetId {
    rt.state
        .inventory
        .store
        .iter()
        .find(|t| t.display_name == PROD)
        .map(|t| t.id.clone())
        .unwrap()
}

/// Pushes changed tags to the inventory, as `env_tags::set` does.
fn retag(rt: &mut Runtime<AppState>) {
    let tags = rt.state.env_tags.tags.clone();
    rt.state.inventory.store.set_env_tags(&tags);
}

/// Unlocks `id` through the chip and its click confirmation.
fn unlock_by_chip(rt: &mut Runtime<AppState>, id: TabId) {
    assert_eq!(shown(rt, "prodsafety/lock").as_deref(), Some("read-only"));
    click(rt, "prodsafety/lock");
    let title = rt.state.env_tags.confirm.title().map(str::to_owned);
    assert_eq!(
        title.as_deref(),
        Some("Allow writes to prod-eu in this tab?")
    );
    assert!(
        shown(rt, "env_tags/confirm/typed").is_none(),
        "a click confirmation"
    );
    click(rt, "env_tags/confirm/ok");
    assert!(rt.state.prodsafety.unlock(id).is_unlocked());
    assert_eq!(
        shown(rt, "prodsafety/lock").as_deref(),
        Some("writes allowed")
    );
}

#[test]
fn an_unlocked_prod_drop_waits_for_the_typed_name_and_cancel_sends_nothing() {
    let t = transport();
    let (mut rt, id) = setup(&t, "DROP TABLE x");
    unlock_by_chip(&mut rt, id);

    // Cancel: nothing is sent.
    run_all(&mut rt);
    assert!(rt.state.env_tags.confirm.is_open());
    assert!(shown(&rt, "env_tags/confirm/typed").is_some(), "TypedName");
    // The statement as plain SQL, not a `$` command card (FU-10).
    let code = shown(&rt, "env_tags/confirm/code").expect("the statement");
    assert_eq!(code, "DROP TABLE x");
    let cmd_seg = rune::path_segment("env_tags/confirm/commands");
    let cmd_seg: &str = &cmd_seg;
    assert!(
        !rt.elements().iter().any(|e| e.path.contains(cmd_seg)),
        "no command card for SQL"
    );
    click(&mut rt, "env_tags/confirm/cancel");
    frames(&mut rt, 5);
    assert!(!rt.state.env_tags.confirm.is_open());
    assert!(sent(&t).is_empty());

    // Run again: nothing until the name is typed exactly.
    run_all(&mut rt);
    assert!(rt.state.env_tags.confirm.is_open());
    click(&mut rt, "env_tags/confirm/ok");
    assert!(rt.state.env_tags.confirm.is_open(), "Confirm is disabled");
    click(&mut rt, "env_tags/confirm/typed");
    type_text(&mut rt, "prod-EU");
    click(&mut rt, "env_tags/confirm/ok");
    frames(&mut rt, 5);
    assert!(sent(&t).is_empty(), "wrong case sends nothing");
    rt.state.env_tags.confirm.typed = rune::TextEdit::new("");
    frames(&mut rt, 1);
    click(&mut rt, "env_tags/confirm/typed");
    type_text(&mut rt, PROD);
    assert!(confirm::can_confirm(&rt.state));
    click(&mut rt, "env_tags/confirm/ok");
    wait_idle(&mut rt, id);
    let reqs = sent(&t);
    assert_eq!(reqs.len(), 1, "{reqs:?}");
    assert_eq!(reqs[0].sql, "DROP TABLE x");
    assert!(!reqs[0].readonly, "an unlocked tab runs writable");
}

#[test]
fn a_locked_prod_tab_reads_readonly_and_warns_before_a_write() {
    let t = transport();
    let (mut rt, id) = setup(&t, "SELECT 1");
    assert!(shown(&rt, "prodsafety/frame").is_some());
    assert_eq!(shown(&rt, "prodsafety/lock").as_deref(), Some("read-only"));
    run_all(&mut rt);
    wait_idle(&mut rt, id);
    assert!(shown(&rt, "prodsafety/warning").is_none());
    let reqs = sent(&t);
    assert_eq!(reqs.len(), 1);
    assert!(reqs[0].readonly);

    set_text(&mut rt, id, "INSERT INTO t VALUES (1)");
    run_all(&mut rt);
    let w = shown(&rt, "prodsafety/warning").expect("the warning");
    assert!(w.contains("(INSERT)") && w.contains(PROD), "{w}");
    assert_eq!(sent(&t).len(), 1, "nothing sent before an answer");
    // A write: readonly=2 would only refuse it, so there is no Run read-only (FU-10).
    assert!(shown(&rt, "prodsafety/warning/run").is_none());
    assert!(shown(&rt, "prodsafety/warning/unlock").is_some());

    // An Admin statement readonly=2 may run (SET) is offered Run read-only.
    set_text(&mut rt, id, "SET max_threads = 1");
    run_all(&mut rt);
    assert!(shown(&rt, "prodsafety/warning").is_some());
    click(&mut rt, "prodsafety/warning/run");
    wait_idle(&mut rt, id);
    let reqs = sent(&t);
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[1].sql, "SET max_threads = 1");
    assert!(reqs[1].readonly);
    assert!(shown(&rt, "prodsafety/warning").is_none());

    set_text(&mut rt, id, "INSERT INTO t VALUES (1)");
    // Cancel drops the warning; an edit drops it too.
    run_all(&mut rt);
    assert!(shown(&rt, "prodsafety/warning").is_some());
    click(&mut rt, "prodsafety/warning/cancel");
    assert!(shown(&rt, "prodsafety/warning").is_none());
    run_all(&mut rt);
    assert!(shown(&rt, "prodsafety/warning").is_some());
    set_text(&mut rt, id, "INSERT INTO t VALUES (2)");
    assert!(shown(&rt, "prodsafety/warning").is_none());
    assert_eq!(sent(&t).len(), 2);
}

#[test]
fn unlock_to_run_from_the_warning_runs_a_write_writable() {
    let t = transport();
    let (mut rt, id) = setup(&t, "CREATE TABLE t (x UInt8) ENGINE = Memory");
    run_all(&mut rt);
    click(&mut rt, "prodsafety/warning/unlock");
    assert!(rt.state.env_tags.confirm.is_open());
    click(&mut rt, "env_tags/confirm/ok");
    wait_idle(&mut rt, id);
    let reqs = sent(&t);
    assert_eq!(reqs.len(), 1);
    assert!(!reqs[0].readonly);
    assert!(rt.state.prodsafety.unlock(id).is_unlocked());
}

#[test]
fn over_the_query_api_a_locked_tab_blocks_writes_until_unlocked() {
    let t = transport();
    let (mut rt, id) = setup(&t, "INSERT INTO t VALUES (1)");
    rt.state.query.tab_mut(id).route = Some(Route::QueryApi);
    frames(&mut rt, 2);
    run_all(&mut rt);
    let w = shown(&rt, "prodsafety/warning").expect("the warning");
    assert!(w.contains("(INSERT)"), "{w}");
    assert!(
        shown(&rt, "prodsafety/warning/run").is_none(),
        "no way around it"
    );
    assert!(shown(&rt, "prodsafety/warning/unlock").is_some());
    assert!(sent(&t).is_empty());
    // A read still runs (the Query API has no `readonly` to send).
    set_text(&mut rt, id, "SELECT 1");
    run_all(&mut rt);
    wait_idle(&mut rt, id);
    assert_eq!(sent(&t).len(), 1);
}

#[test]
fn a_destructive_statement_off_prod_asks_simply() {
    let t = transport();
    let (mut rt, id) = setup(&t, "TRUNCATE TABLE t");
    let prod = prod_id(&rt);
    // Staging, not cleared: its Cloud tag `env=prod` would keep it prod (FU-18 2).
    rt.state.env_tags.tags.set(&prod, EnvTag::Staging);
    retag(&mut rt);
    frames(&mut rt, 3);
    assert!(shown(&rt, "prodsafety/frame").is_none());
    run_all(&mut rt);
    assert!(rt.state.env_tags.confirm.is_open());
    assert!(shown(&rt, "env_tags/confirm/typed").is_none(), "Simple");
    assert!(sent(&t).is_empty());
    click(&mut rt, "env_tags/confirm/ok");
    wait_idle(&mut rt, id);
    let reqs = sent(&t);
    assert_eq!(reqs.len(), 1);
    assert!(!reqs[0].readonly);
}

#[test]
fn unlock_ends_with_the_tab_and_never_reaches_workspace_json() {
    let t = transport();
    let (mut rt, id) = setup(&t, "SELECT 1");
    unlock_by_chip(&mut rt, id);
    let snap = serde_json::to_string(&crate::shell::ShellState::snapshot(&rt.state)).unwrap();
    assert!(!snap.to_lowercase().contains("unlock"), "{snap}");
    assert!(snap.contains("\"query\""), "the query tab is saved");
    let saved = rt.state.shell.tabs.get(id).map(|_| ());
    assert!(saved.is_some());

    // An untitled tab with text asks to save first; empty, it closes at once.
    set_text(&mut rt, id, "");
    rt.state.shell.tabs.activate(id);
    rt.update(|s, tx| (crate::shell::actions::CLOSE_TAB.run)(s, tx));
    frames(&mut rt, 3);
    assert!(!rt.state.query.tabs.contains_key(&id));
    assert_eq!(rt.state.prodsafety.unlock(id), Unlock::Locked);

    // Reopened from history: a new tab, locked.
    let target = prod_id(&rt);
    let again =
        crate::features::history::open_sql(&mut rt.state, target, None, "INSERT INTO t VALUES (1)");
    frames(&mut rt, 3);
    assert_ne!(again, id);
    assert_eq!(rt.state.prodsafety.unlock(again), Unlock::Locked);
    assert_eq!(shown(&rt, "prodsafety/lock").as_deref(), Some("read-only"));
}

#[test]
fn a_tag_or_target_change_relocks() {
    let t = transport();
    let (mut rt, id) = setup(&t, "SELECT 1");
    unlock_by_chip(&mut rt, id);
    let prod = prod_id(&rt);
    // No longer prod: relocked, no frame; prod again: still locked.
    // Staging, not cleared: its Cloud tag `env=prod` would keep it prod (FU-18 2).
    rt.state.env_tags.tags.set(&prod, EnvTag::Staging);
    retag(&mut rt);
    frames(&mut rt, 3);
    assert_eq!(rt.state.prodsafety.unlock(id), Unlock::Locked);
    assert!(shown(&rt, "prodsafety/frame").is_none());
    rt.state.env_tags.tags.set(&prod, EnvTag::Prod);
    retag(&mut rt);
    frames(&mut rt, 3);
    assert_eq!(rt.state.prodsafety.unlock(id), Unlock::Locked);
    assert!(shown(&rt, "prodsafety/frame").is_some());

    // Another target and back: relocked.
    unlock_by_chip(&mut rt, id);
    let other = rt
        .state
        .inventory
        .store
        .iter()
        .find(|t| t.display_name == "staging")
        .map(|t| t.id.clone())
        .unwrap();
    crate::features::query::target_chip::set_target(&mut rt.state, id, other);
    frames(&mut rt, 3);
    crate::features::query::target_chip::set_target(&mut rt.state, id, prod);
    frames(&mut rt, 3);
    assert_eq!(rt.state.prodsafety.unlock(id), Unlock::Locked);

    // The chip relocks at once, without asking.
    unlock_by_chip(&mut rt, id);
    click(&mut rt, "prodsafety/lock");
    assert!(!rt.state.env_tags.confirm.is_open());
    assert_eq!(rt.state.prodsafety.unlock(id), Unlock::Locked);
}

/// m0-demo's `default`, tagged prod, its HTTP endpoint on `fake`.
fn on_fake(s: &mut AppState, fake: &FakeClickHouse) -> TargetId {
    const PROJECT: &str = "/home/user/acme";
    crate::services::prime(s, "m0-demo.toml", PROJECT).unwrap();
    s.env_tags.use_store(None);
    let id = TargetId::LocalClickHouse {
        project: PathBuf::from(PROJECT),
        name: "default".into(),
    };
    let targets: Vec<_> = s
        .inventory
        .store
        .iter()
        .filter(|t| matches!(t.id, TargetId::LocalClickHouse { .. }))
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
            engine: wb_core::Engine::ClickHouse,
        },
        targets,
        at: 0.0,
    });
    s.env_tags.tags.set(&id, EnvTag::Prod);
    id
}

/// Integration over `HttpDirect` (WB-024) to `FakeClickHouse`: a locked prod tab's SELECT carries
/// `readonly=2` (never `1`) next to the pinned output settings, and a locked tab never sends a
/// DROP read-only only for the server to refuse it (FU-10).
#[test]
fn a_locked_prod_tab_sends_readonly_2_with_the_pinned_settings() {
    let tokio = workers();
    let fixtures = wb_chctl::fake::fixtures_dir().join("http/handwritten");
    let mut cassettes = Vec::new();
    for f in ["select-one.json", "readonly-write.json"] {
        cassettes.extend(wb_query::fake::cassette::load(&fixtures.join(f)).unwrap());
    }
    let fake = tokio.block_on(FakeClickHouse::with(cassettes));
    let mut s = AppState::default();
    let target = on_fake(&mut s, &fake);
    s.services.set_runtime(tokio);
    s.query.active_target = Some(target.clone());
    let id = crate::features::query::new_tab(&mut s);
    close_side_pane(&mut s, id);
    s.completion.enabled = false;
    let t = s.query.tab_mut(id);
    t.set_text("SELECT 1 AS n");
    t.edit.focused = false;
    let mut rt = runtime(s);
    assert!(shown(&rt, "prodsafety/frame").is_some());
    run_all(&mut rt);
    wait_idle(&mut rt, id);
    let reqs: Vec<_> = fake
        .requests()
        .into_iter()
        .filter(|r| r.body == "SELECT 1 AS n")
        .collect();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].param("readonly"), Some("2"));
    for (k, v) in wb_query::http::request::PINNED {
        assert_eq!(reqs[0].param(k), Some(v), "{k}");
    }
    let tab = &rt.state.query.tabs[&id];
    assert!(
        !tab.results.entries[0].is_error(),
        "{:?}",
        tab.results.entries
    );

    set_text(&mut rt, id, "DROP TABLE t");
    run_all(&mut rt);
    assert!(shown(&rt, "prodsafety/warning").is_some());
    assert!(shown(&rt, "prodsafety/warning/run").is_none());
    frames(&mut rt, 10);
    assert!(!fake.requests().iter().any(|r| r.body == "DROP TABLE t"));
    assert!(
        fake.requests()
            .iter()
            .all(|r| r.param("readonly") != Some("1"))
    );
}

/// FU-10 item 17: a locked prod tab offers "Run read-only" only for statements `readonly=2` can
/// run: never for a write, a destructive statement or admin other than `SET` (the server would
/// refuse them).
#[test]
fn run_read_only_is_offered_only_where_readonly_2_can_run() {
    use wb_core::safety::query::{StatementClass, WriteKind};
    assert!(!super::readonly_can_run(&StatementClass::Destructive(
        "DROP TABLE"
    )));
    assert!(!super::readonly_can_run(&StatementClass::Write(
        WriteKind::Data
    )));
    assert!(!super::readonly_can_run(&StatementClass::Write(
        WriteKind::Ddl
    )));
    assert!(super::readonly_can_run(&StatementClass::Admin("SET")));
    assert!(!super::readonly_can_run(&StatementClass::Admin("SYSTEM")));
    assert!(!super::readonly_can_run(&StatementClass::Admin("GRANT")));
    assert!(super::readonly_can_run(&StatementClass::Unknown));

    let t = transport();
    for (sql, offered) in [
        ("DROP TABLE events_old", false),
        ("TRUNCATE TABLE events", false),
        ("INSERT INTO t VALUES (1)", false),
        ("CREATE TABLE t (x UInt8) ENGINE = Memory", false),
        ("SET max_threads = 1", true),
        ("SYSTEM FLUSH LOGS", false),
        ("GRANT SELECT ON db.t TO u", false),
    ] {
        let (mut rt, _) = setup(&t, sql);
        run_all(&mut rt);
        assert!(shown(&rt, "prodsafety/warning").is_some(), "{sql}");
        assert!(shown(&rt, "prodsafety/warning/unlock").is_some(), "{sql}");
        assert_eq!(
            shown(&rt, "prodsafety/warning/run").is_some(),
            offered,
            "{sql}"
        );
    }
    assert!(sent(&t).is_empty(), "nothing runs before an answer");
}
