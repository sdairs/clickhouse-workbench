//! `rune::Runtime` tests of history and saved queries (WB-028), over `saved-queries.toml`:
//! ⌘Y, a search landing as one `Latest` answer, Return opening the row; recording redacts before
//! the disk; Save to Cloud runs `create` with the SQL on stdin and every `--param`; the list
//! follows `nextCursor`; OAuth disables writes.

use std::sync::Arc;
use std::time::Duration;

use rune::{Env, Key, KeyEvent, Mods, Runtime};
use wb_core::history::HistoryStore;

use super::scenes::{self, ORG, SERVICE};
use super::{Load, PANE_ID, SAVED_PANE_ID};
use crate::features::cloud_auth::WriteAbility;
use crate::features::query::state::{FinishedRun, RunOutcome};
use crate::shell::TabId;
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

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

/// The saved-queries inventory, one query tab on `target` holding `sql`, the side pane closed
/// (WB-029's Schema opens by default), the Cloud credentials checked.
fn setup(target: &str, sql: &str) -> (AppState, TabId) {
    let mut s = AppState::default();
    let tab = scenes::tab_on(&mut s, "saved-queries.toml", target, sql, PANE_ID);
    let pane = &mut s.query.tab_mut(tab).side.pane;
    if pane.is_open() {
        pane.toggle();
    }
    s.completion.enabled = false;
    (s, tab)
}

/// Frames until WB-016's startup check of the credentials has landed.
fn checked(rt: &mut Runtime<AppState>) {
    until(rt, "the credentials check", |s| {
        s.cloud_auth.write_ability() != WriteAbility::Unknown
    });
}

fn key(rt: &mut Runtime<AppState>, key: Key, f: impl FnOnce(&mut Mods)) {
    let mut mods = Mods::default();
    f(&mut mods);
    rt.key(KeyEvent { key, mods });
    rt.frame(DT);
}

fn click(rt: &mut Runtime<AppState>, k: &str) {
    let (x, y) = rt.find(k).unwrap_or_else(|| panic!("no {k}"));
    rt.pointer_down(x, y);
    rt.frame(DT);
    rt.pointer_up(x, y);
    rt.frame(DT);
}

/// Frames (with real time passing, for the `Latest` worker) until `done`.
fn until(rt: &mut Runtime<AppState>, what: &str, done: impl Fn(&AppState) -> bool) {
    for _ in 0..400 {
        rt.frame(DT);
        if done(&rt.state) {
            rt.frame(DT);
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("never: {what}");
}

#[test]
fn cmd_y_opens_history_typing_filters_in_one_answer_and_return_opens_the_row() {
    let (mut s, first) = setup("default", "");
    s.history.entries = Arc::new(scenes::entries());
    s.history.load = Load::Ready;
    s.history.version += 1;
    let mut rt = runtime(s);
    assert!(rt.find("history/pane").is_none());
    key(&mut rt, Key::Command('y'), |m| m.cmd = true);
    assert_eq!(
        rt.state.query.tabs[&first].side.selected.as_deref(),
        Some(PANE_ID)
    );
    assert!(rt.find("history/pane").is_some(), "⌘Y shows the pane");
    until(&mut rt, "the first answer", |s| s.history.answers >= 1);
    let before = rt.state.history.answers;
    let all = rt.state.history.rows.len();
    // Every keystroke asks; only the newest answer lands, once.
    for c in "orders".chars() {
        key(&mut rt, Key::Text(c.to_string()), |_| {});
    }
    assert_eq!(rt.state.history.search.text, "orders");
    until(&mut rt, "the search answer", |s| {
        s.history.rows_for.as_ref().is_some_and(|k| k.q == "orders")
    });
    for _ in 0..10 {
        rt.frame(DT);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(rt.state.history.answers, before + 1, "one Latest answer");
    let rows = rt.state.history.rows.clone();
    assert!(
        !rows.is_empty() && rows.len() < all,
        "{} of {all}",
        rows.len()
    );
    for r in &rows {
        let e = rt
            .state
            .history
            .entry(r.id)
            .unwrap_or_else(|| panic!("row"));
        assert!(e.sql.to_lowercase().contains("orders"), "{}", e.sql);
        assert_eq!(e.target, scenes::local(), "This target only");
    }
    assert!(rt.find(&format!("history/row/{}", rows[0].id)).is_some());
    // Down picks the second row; Return opens it in a new tab with its target, database, SQL.
    key(&mut rt, Key::Down, |_| {});
    key(&mut rt, Key::Down, |_| {});
    let picked = rt.state.history.cursor.unwrap_or_else(|| panic!("cursor"));
    assert_eq!(picked, rows[1].id);
    let tabs_before = rt.state.shell.tabs.len();
    key(&mut rt, Key::Enter, |_| {});
    assert_eq!(rt.state.shell.tabs.len(), tabs_before + 1);
    let new = crate::features::query::active(&rt.state).unwrap_or_else(|| panic!("tab"));
    assert_ne!(new, first);
    let e = rt
        .state
        .history
        .entry(picked)
        .cloned()
        .unwrap_or_else(|| panic!("e"));
    let t = &rt.state.query.tabs[&new];
    assert_eq!(t.target.as_ref(), Some(&e.target));
    assert_eq!(t.database, e.database);
    assert_eq!(t.edit.text, e.sql);
}

fn finished(sql: &str) -> FinishedRun {
    FinishedRun {
        seq: 0,
        tab: TabId(1),
        target: scenes::local(),
        target_name: "default".into(),
        database: Some("analytics".into()),
        sql: sql.into(),
        kind: wb_query::split::StatementKind::Create,
        route: wb_query::transport::Route::Http,
        query_id: Some("q-1".into()),
        outcome: RunOutcome::Ok,
        error: None,
        result_rows: None,
        read_rows: Some(0),
        read_bytes: Some(0),
        written_rows: Some(0),
        elapsed: Duration::from_millis(12),
        file: None,
        started: scenes::now(),
    }
}

#[test]
fn recording_redacts_before_the_disk_and_caps_long_sql() {
    const SENTINEL: &str = "wb-history-sentinel-pw";
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let mut s = AppState::default();
    let store = Arc::new(HistoryStore::open(dir.path()));
    s.history.store = Some(store.clone());
    s.query.push_finished(finished(&format!(
        "CREATE USER u IDENTIFIED BY '{SENTINEL}'"
    )));
    let long = format!("SELECT '{}'", "x".repeat(70 * 1024));
    s.query.push_finished(finished(&long));
    assert!(super::record_new(&mut s));
    assert!(!super::record_new(&mut s), "each run once");
    store.flush();
    let path = store
        .path(&scenes::local())
        .unwrap_or_else(|| panic!("path"));
    let bytes = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{e}"));
    assert!(!bytes.contains(SENTINEL), "the password reached the disk");
    assert!(bytes.contains("CREATE USER u IDENTIFIED BY"));
    let back = store
        .load(&scenes::local())
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(back.len(), 2);
    assert_eq!(back[0].kind, "create");
    assert_eq!(back[0].query_id.as_deref(), Some("q-1"));
    assert_eq!(back[0].stats.elapsed_ms, Some(12));
    assert!(back[1].sql_truncated && back[1].sql.len() <= wb_core::history::SQL_CAP);
    assert_eq!(
        s.history.entries.len(),
        2,
        "the pane sees them without a reload"
    );
    // `[history] enabled = false` records nothing.
    let mut off = toml::Table::new();
    off.insert("enabled".into(), toml::Value::Boolean(false));
    s.store
        .settings
        .extra
        .insert("history".into(), toml::Value::Table(off));
    s.query.push_finished(finished("SELECT 1"));
    assert!(!super::record_new(&mut s));
    assert_eq!(store.load(&scenes::local()).map(|v| v.len()).ok(), Some(2));
}

#[test]
fn the_saved_list_follows_next_cursor() {
    let (mut s, tab) = setup("analytics", "");
    crate::features::query::side_pane::show(&mut s, tab, SAVED_PANE_ID);
    let mut rt = runtime(s);
    until(&mut rt, "the list", |s| {
        matches!(
            s.history.saved.lists.get(SERVICE),
            Some(super::saved::ListState::Ready { .. })
        )
    });
    let Some(super::saved::ListState::Ready { items, .. }) =
        rt.state.history.saved.lists.get(SERVICE)
    else {
        panic!("no list");
    };
    assert_eq!(items.len(), 4, "both pages");
    let calls = rt
        .state
        .services
        .fake()
        .map(|f| f.calls())
        .unwrap_or_default();
    let lists: Vec<_> = calls
        .iter()
        .filter(|c| c.args.get(1).map(String::as_str) == Some("saved-query"))
        .collect();
    assert_eq!(lists.len(), 2, "{lists:?}");
    assert!(
        lists[1]
            .args
            .windows(2)
            .any(|w| w == ["--cursor", "cursor-page-2"])
    );
    assert!(lists.iter().all(|c| c.rule.is_some()));
    for it in ["101", "104"] {
        let k = format!("history/saved/row/00000000-0000-4000-8000-000000000{it}");
        assert!(rt.find(&k).is_some(), "{k}");
    }
}

#[test]
fn a_repeated_next_cursor_fails_the_list() {
    let (mut s, tab) = setup("analytics", "");
    if let Some(f) = s.services.fake() {
        f.set_flag("loop-cursor");
    }
    crate::features::query::side_pane::show(&mut s, tab, SAVED_PANE_ID);
    let mut rt = runtime(s);
    until(&mut rt, "the list to fail", |s| {
        matches!(
            s.history.saved.lists.get(SERVICE),
            Some(super::saved::ListState::Failed(_))
        )
    });
    assert!(rt.state.history.saved.fetch.is_none(), "no read in flight");
    let lists = rt
        .state
        .services
        .fake()
        .map(|f| f.calls())
        .unwrap_or_default()
        .into_iter()
        .filter(|c| c.args.get(1).map(String::as_str) == Some("saved-query"))
        .count();
    assert_eq!(lists, 2, "the repeated cursor is not followed");
}

#[test]
fn save_to_cloud_runs_create_with_sql_on_stdin_only_and_every_param() {
    let sql = "SELECT count()\nFROM shop.orders\nWHERE created_at >= {since:DateTime}\n  AND status = {status:String}\n";
    let (mut s, tab) = setup("analytics", sql);
    crate::features::query::side_pane::show(&mut s, tab, SAVED_PANE_ID);
    let mut rt = runtime(s);
    checked(&mut rt);
    assert_eq!(rt.state.cloud_auth.write_ability(), WriteAbility::Yes);
    until(&mut rt, "the parameters", |s| {
        s.history
            .params
            .get(&tab)
            .is_some_and(|p| p.list.len() == 2)
    });
    // Fill both parameters through the bar.
    for (name, value) in [("since", "2026-11-01 00:00:00"), ("status", "paid")] {
        click(&mut rt, &format!("history/params/{name}"));
        if let Some(p) = rt.state.history.params.get_mut(&tab)
            && let Some(e) = p.values.get_mut(name)
        {
            e.replace_text(value);
        }
    }
    rt.frame(DT);
    click(&mut rt, "history/saved/save");
    assert!(rt.state.history.saved.dialog.is_some(), "the dialog opens");
    assert!(rt.find("history/saved/dialog/name").is_some());
    for c in "Order count".chars() {
        key(&mut rt, Key::Text(c.to_string()), |_| {});
    }
    rt.frame(DT);
    click(&mut rt, "history/saved/dialog/submit");
    until(&mut rt, "the create", |s| {
        s.history.saved.refs.contains_key(&tab)
    });
    let calls = rt
        .state
        .services
        .fake()
        .map(|f| f.calls())
        .unwrap_or_default();
    let create = calls
        .iter()
        .find(|c| c.args.get(2).map(String::as_str) == Some("create"))
        .unwrap_or_else(|| panic!("no create in {calls:?}"));
    let a = &create.args;
    assert!(
        a.iter()
            .all(|x| !x.contains("SELECT") && !x.contains("shop.orders")),
        "{a:?}"
    );
    assert!(a.windows(2).any(|w| w == ["--sql-file", "-"]));
    assert!(a.windows(2).any(|w| w == ["--name", "Order count"]));
    assert!(a.windows(2).any(|w| w == ["--database", "analytics"]));
    assert!(
        a.windows(2)
            .any(|w| w == ["--param", "since=2026-11-01 00:00:00"])
    );
    assert!(a.windows(2).any(|w| w == ["--param", "status=paid"]));
    assert!(a.windows(2).any(|w| w == ["--org-id", ORG]));
    assert_eq!(a[3], SERVICE);
    // The tab now holds the saved query: its title and the next save is an update.
    let r = &rt.state.history.saved.refs[&tab];
    assert_eq!(r.id, "00000000-0000-4000-8000-000000000105");
    assert_eq!(
        super::saved::title(&rt.state, tab).as_deref(),
        Some("★ Order count by status")
    );
    assert!(rt.state.history.saved.dialog.is_none());
}

#[test]
fn oauth_disables_saved_query_writes() {
    let (mut s, tab) = setup("analytics", "SELECT 1");
    if let Some(f) = s.services.fake() {
        f.set_flag("oauth");
    }
    crate::features::query::side_pane::show(&mut s, tab, SAVED_PANE_ID);
    let mut rt = runtime(s);
    checked(&mut rt);
    assert_eq!(
        super::saved::can_save(&rt.state).err(),
        Some(super::saved::READ_ONLY)
    );
    assert!(rt.find("history/saved/readonly").is_some());
    assert!(
        rt.find("history/saved/use-key").is_some(),
        "read-only offers the way to write"
    );
    click(&mut rt, "history/saved/save");
    assert!(rt.state.history.saved.dialog.is_none(), "disabled");
    let writes = rt
        .state
        .services
        .fake()
        .map(|f| f.calls())
        .unwrap_or_default()
        .into_iter()
        .filter(|c| c.args.get(2).is_some_and(|v| v == "create"))
        .count();
    assert_eq!(writes, 0);
}

#[test]
fn opening_a_saved_query_makes_a_starred_tab_with_its_parameters() {
    let (s, _tab) = setup("analytics", "");
    let mut rt = runtime(s);
    checked(&mut rt);
    let mut s = std::mem::take(&mut rt.state);
    super::saved::open(&mut s, ORG, SERVICE, "00000000-0000-4000-8000-000000000101");
    super::saved::poll(&mut s, 0.0);
    let tab = crate::features::query::active(&s).unwrap_or_else(|| panic!("tab"));
    assert_eq!(
        super::saved::title(&s, tab).as_deref(),
        Some("★ Order count")
    );
    let t = &s.query.tabs[&tab];
    assert_eq!(t.database.as_deref(), Some("shop"));
    assert!(t.edit.text.contains("{status:String}"));
    super::params::poll(&mut s);
    let v = super::params::values(&s, tab);
    assert_eq!(v.get("status").map(String::as_str), Some("paid"));
    assert_eq!(v.len(), 2);
}
