//! `rune::Runtime` tests of the query tab (WB-025), on WB-024-a's `ScriptedTransport` over the
//! `m0-demo` inventory: run under the caret, Run All stopping at a failure, the error mark, files
//! and close, persistence.

use std::sync::Arc;
use std::time::Duration;

use rune::{Env, Key, KeyEvent, Mods, Runtime};
use wb_query::error::{QueryError, parse_exception_body};
use wb_query::scripted::ScriptedTransport;
use wb_query::transport::{Caps, Finish, QueryEvent, Resolved, Route};

use super::state::{EntryState, PERSIST_LIMIT, RunOutcome};
use super::{KIND, new_tab};
use crate::shell::TabId;
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

fn finished() -> Vec<(Duration, QueryEvent)> {
    vec![(Duration::ZERO, QueryEvent::Finished(Finish::default()))]
}

/// The m0-demo inventory with one query tab on `default`, its resolver on `t`.
fn setup(t: Arc<ScriptedTransport>) -> (Runtime<AppState>, TabId) {
    let mut s = AppState::default();
    crate::services::prime(&mut s, "m0-demo.toml", "/home/user/acme")
        .unwrap_or_else(|e| panic!("m0-demo: {e}"));
    // Runs spawn on Services' runtime, which a window starts; a test hands one over.
    let workers = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap_or_else(|e| panic!("runtime: {e}"));
    s.services.set_runtime(workers);
    s.query.resolver = Arc::new(move |_target| {
        Ok(Resolved {
            transport: t.clone(),
            route: Route::Http,
            wakes: false,
        })
    });
    let id = new_tab(&mut s);
    // These tests count the editor's own requests: keep the side pane (WB-029's schema tree loads
    // through the same resolver while it shows) closed.
    close_side_pane(&mut s, id);
    s.completion.enabled = false; // WB-030's index and catalog loads go through the same resolver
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

/// Closes `id`'s side pane if it is open.
pub(super) fn close_side_pane(s: &mut AppState, id: TabId) {
    let pane = &mut s.query.tab_mut(id).side.pane;
    if pane.is_open() {
        pane.toggle();
    }
}

fn key(rt: &mut Runtime<AppState>, key: Key, f: impl FnOnce(&mut Mods)) {
    let mut mods = Mods::default();
    f(&mut mods);
    rt.key(KeyEvent { key, mods });
    rt.frame(DT);
}

fn type_text(rt: &mut Runtime<AppState>, text: &str) {
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            key(rt, Key::Enter, |_| {});
        }
        for c in line.chars() {
            key(rt, Key::Text(c.to_string()), |_| {});
        }
    }
}

fn click(rt: &mut Runtime<AppState>, k: &str) {
    let (x, y) = rt.find(k).unwrap_or_else(|| panic!("no {k}"));
    rt.pointer_down(x, y);
    rt.frame(DT);
    rt.pointer_up(x, y);
    rt.frame(DT);
}

/// Frames until the tab's run is over (the worker runs on Services' runtime).
fn wait_idle(rt: &mut Runtime<AppState>, id: TabId) {
    for _ in 0..400 {
        rt.frame(DT);
        if !rt.state.query.tabs[&id].running() {
            rt.frame(DT);
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("the run never finished");
}

fn cmd_enter(rt: &mut Runtime<AppState>, shift: bool) {
    key(rt, Key::Enter, |m| (m.cmd, m.shift) = (true, shift));
}

#[test]
fn cmd_return_runs_only_the_statement_under_the_caret() {
    let t = Arc::new(ScriptedTransport::new(finished(), Caps::HTTP));
    let (mut rt, id) = setup(t.clone());
    click(&mut rt, "query/editor-input");
    type_text(&mut rt, "SELECT 1;\nSELECT 2");
    assert_eq!(rt.state.query.tabs[&id].edit.text, "SELECT 1;\nSELECT 2");
    cmd_enter(&mut rt, false);
    wait_idle(&mut rt, id);
    let reqs = t.requests();
    assert_eq!(reqs.len(), 1, "{reqs:?}");
    assert_eq!(reqs[0].sql, "SELECT 2");
    assert_eq!(reqs[0].tag, None, "user SQL goes byte-identical");
    let tab = &rt.state.query.tabs[&id];
    assert_eq!(reqs[0].session.as_ref(), Some(tab.session.id()));
    assert_eq!(tab.results.entries.len(), 1);
    assert_eq!(
        tab.results.entries[0].state,
        EntryState::Done(RunOutcome::Ok)
    );
    // The finished-run log has it, for history.
    let f = rt
        .state
        .query
        .finished
        .back()
        .unwrap_or_else(|| panic!("no run logged"));
    assert_eq!(&*f.sql, "SELECT 2");
    assert!(f.ok() && f.tab == id && f.route == Route::Http);
}

#[test]
fn run_all_stops_at_the_first_failure() {
    let fail = QueryError::Server(
        wb_query::error::parse_exception(
            "Code: 60. DB::Exception: Unknown table expression identifier 'nope'. (UNKNOWN_TABLE) (version 26.9.1.1312 (official build))",
        )
        .unwrap_or_else(|| panic!("parse")),
    );
    let t = Arc::new(
        ScriptedTransport::new(finished(), Caps::HTTP)
            .then(vec![(Duration::ZERO, QueryEvent::Failed(fail))])
            .then(finished()),
    );
    let (mut rt, id) = setup(t.clone());
    rt.update(|s, _| {
        let tab = s.query.tab_mut(id);
        tab.set_text("SELECT 1;\nSELECT * FROM nope;\nSELECT 3;");
    });
    rt.frame(DT);
    cmd_enter(&mut rt, true);
    wait_idle(&mut rt, id);
    let sqls: Vec<String> = t.requests().into_iter().map(|r| r.sql).collect();
    assert_eq!(sqls, ["SELECT 1", "SELECT * FROM nope"]);
    let tab = &rt.state.query.tabs[&id];
    assert_eq!(tab.results.entries.len(), 2);
    assert!(!tab.results.entries[0].is_error());
    assert!(tab.results.entries[1].is_error());
    assert!(rt.find("results/entry/1").is_some());
    // ⌘↩ again while idle runs again; two failures logged as such.
    let errs: Vec<_> = rt
        .state
        .query
        .finished
        .iter()
        .map(|f| f.error.clone())
        .collect();
    assert_eq!(errs, [None, Some((60, Some("UNKNOWN_TABLE".into())))]);
}

#[test]
fn a_syntax_error_marks_the_token_and_moves_the_caret() {
    let path = wb_chctl::fake::fixtures_dir().join("http/26.9/syntax-error.json");
    let fixture: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display())),
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let sql = fixture["request"]["sql"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let body: String = fixture["response"]["chunks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["body"].as_str())
        .collect();
    let err =
        parse_exception_body(&body, None).unwrap_or_else(|| panic!("no exception in fixture"));
    assert_eq!(err.position.map(|p| p.byte), Some(20));
    let t = Arc::new(ScriptedTransport::new(finished(), Caps::HTTP).then(vec![(
        Duration::ZERO,
        QueryEvent::Failed(QueryError::Server(err)),
    )]));
    let (mut rt, id) = setup(t.clone());
    let buffer = format!("SELECT 1;\n{sql};\n");
    rt.update(|s, _| s.query.tab_mut(id).set_text(&buffer));
    rt.frame(DT);
    cmd_enter(&mut rt, true);
    wait_idle(&mut rt, id);
    assert_eq!(
        t.requests()[1].sql,
        sql,
        "statement 2 is sent byte-identical"
    );
    let tab = &rt.state.query.tabs[&id];
    let abs = "SELECT 1;\n".len() + 20;
    let mark = tab
        .error_mark
        .clone()
        .unwrap_or_else(|| panic!("no error mark"));
    assert_eq!(mark, abs..abs + 1);
    assert_eq!(&tab.edit.text[mark], "2");
    assert_eq!(tab.edit.range(), (abs, abs), "the caret is at the error");
    assert!(rt.find("query/error-mark").is_some());
    // An edit inside the token clears the mark.
    rt.update(|s, _| {
        let t = s.query.tab_mut(id);
        t.edit.set_caret(abs + 1);
        t.edit.insert("3");
        super::run::shift_ranges(s, id);
    });
    rt.frame(DT);
    assert!(rt.state.query.tabs[&id].error_mark.is_none());
    assert!(rt.find("query/error-mark").is_none());
}

fn title_of(rt: &Runtime<AppState>, id: TabId) -> crate::feature::TabTitle {
    let spec = crate::feature::tab_spec(KIND).unwrap_or_else(|| panic!("no query kind"));
    (spec.title)(&rt.state, id)
}

#[test]
fn open_edit_save_and_close_dirty() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let path = dir.path().join("report.sql");
    std::fs::write(&path, "SELECT 1;\n").unwrap_or_else(|e| panic!("{e}"));
    let t = Arc::new(ScriptedTransport::new(Vec::new(), Caps::HTTP));
    let (mut rt, _) = setup(t);
    key(&mut rt, Key::Command('o'), |m| m.cmd = true);
    assert!(rt.file_dialog().is_some(), "⌘O asks for a file");
    rt.resolve_file_dialog(Some(path.clone()))
        .unwrap_or_else(|e| panic!("{e:?}"));
    rt.frame(DT);
    rt.frame(DT);
    let id = super::active(&rt.state).unwrap_or_else(|| panic!("no query tab"));
    assert_eq!(rt.state.query.tabs[&id].edit.text, "SELECT 1;\n");
    let title = title_of(&rt, id);
    assert_eq!(title.text, "report.sql");
    assert!(!title.dirty);
    // The empty untitled tab was reused, not a second one opened.
    assert_eq!(
        rt.state
            .shell
            .tabs
            .iter()
            .filter(|t| t.kind == KIND)
            .count(),
        1
    );
    click(&mut rt, "query/editor-input");
    key(&mut rt, Key::End, |m| m.cmd = true);
    type_text(&mut rt, "SELECT 2;");
    assert!(title_of(&rt, id).dirty);
    key(&mut rt, Key::Command('s'), |m| m.cmd = true);
    let on_disk = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(on_disk, rt.state.query.tabs[&id].edit.text);
    assert!(on_disk.contains("SELECT 2;"));
    assert!(!title_of(&rt, id).dirty);
    // Dirty again, then ⌘W asks first.
    type_text(&mut rt, " ");
    key(&mut rt, Key::Command('w'), |m| m.cmd = true);
    let confirm = rt.state.shell.confirm.as_ref().map(|c| c.message.clone());
    assert_eq!(confirm.as_deref(), Some("Save changes to report.sql?"));
}

#[test]
fn an_empty_plan_flashes_and_runs_nothing() {
    let t = Arc::new(ScriptedTransport::new(finished(), Caps::HTTP));
    let (mut rt, id) = setup(t.clone());
    rt.update(|s, _| s.query.tab_mut(id).set_text("-- just a comment\n"));
    rt.frame(DT);
    cmd_enter(&mut rt, false);
    rt.frame(DT);
    assert!(t.requests().is_empty());
    assert!(rt.find("query/status-flash").is_some());
}

#[test]
fn a_query_api_target_sends_no_session() {
    let t = Arc::new(ScriptedTransport::new(finished(), Caps::QUERY_API));
    let (mut rt, id) = setup(t.clone());
    rt.update(|s, _| s.query.tab_mut(id).set_text("USE analytics;\nSELECT 1"));
    rt.frame(DT);
    cmd_enter(&mut rt, true);
    wait_idle(&mut rt, id);
    let reqs = t.requests();
    assert_eq!(reqs.len(), 2);
    assert!(reqs.iter().all(|r| r.session.is_none()));
    // The successful USE moved the second statement's database and the tab's.
    assert_eq!(reqs[1].database.as_deref(), Some("analytics"));
    let tab = &rt.state.query.tabs[&id];
    assert_eq!(tab.database.as_deref(), Some("analytics"));
    assert_eq!(tab.session.recorded(), ["USE analytics"]);
}

#[test]
fn persistence_round_trips_and_skips_big_buffers() {
    let t = Arc::new(ScriptedTransport::new(Vec::new(), Caps::HTTP));
    let (mut rt, id) = setup(t);
    let spec = crate::feature::tab_spec(KIND).unwrap_or_else(|| panic!("no query kind"));
    rt.update(|s, _| {
        let tab = s.query.tab_mut(id);
        tab.set_text("SELECT 42;");
        tab.database = Some("analytics".into());
    });
    let saved = (spec.save)(&rt.state, id).unwrap_or_else(|| panic!("not saved"));
    let target = rt.state.query.tabs[&id].target.clone();
    let mut s = AppState::default();
    let new_id = s.shell.tabs.open(KIND);
    assert!((spec.restore)(&mut s, new_id, &saved));
    let r = &s.query.tabs[&new_id];
    assert_eq!(r.target, target);
    assert!(r.target.is_some());
    assert_eq!(r.database.as_deref(), Some("analytics"));
    assert_eq!(r.edit.text, "SELECT 42;");
    // Over 1 MiB: not persisted, and an untitled one restores empty with a toast.
    let big = "x".repeat(PERSIST_LIMIT + 1);
    rt.update(|s, _| s.query.tab_mut(id).set_text(&big));
    let saved = (spec.save)(&rt.state, id).unwrap_or_else(|| panic!("not saved"));
    assert!(saved["text"].is_null());
    let mut s = AppState::default();
    let new_id = s.shell.tabs.open(KIND);
    assert!((spec.restore)(&mut s, new_id, &saved));
    assert_eq!(s.query.tabs[&new_id].edit.text, "");
    assert_eq!(s.toasts.len(), 1);
}
