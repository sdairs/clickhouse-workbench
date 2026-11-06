//! `rune::Runtime` tests of the dock's terminal tabs (WB-042): the cwd rule, links (⌘-click a
//! `.sql` path or a URL, a plain click reported to the app), find over 10 000 lines, the close
//! confirmation, the tab list through `workspace.json`, and focus-scoped ⌘T. Nothing here starts
//! a real shell or agent: sessions are replays (`dry_spawn`).

#![allow(
    clippy::expect_used,
    reason = "a test without its view has already failed"
)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rune::{Env, Key, KeyEvent, Mods, PhysicalInput, Runtime, TextEdit};
use wb_core::TargetId;
use wb_term::{BackendConfig, TermSize};

use super::close::Confirm;
use super::metrics;
use super::profiles::{CwdRule, ProfileId};
use super::session::{SessionState, cwd_rule, new_cwd};
use super::{SessionId, TermView, close, find, open_dock, scenes};
use crate::feature::Selection;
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
    settle(&mut rt);
    rt
}

fn settle(rt: &mut Runtime<AppState>) {
    for _ in 0..30 {
        rt.frame(DT);
    }
}

/// Frames until `done` holds (workers run in real time), at most 5 s.
fn until(rt: &mut Runtime<AppState>, what: &str, done: impl Fn(&AppState) -> bool) {
    let start = Instant::now();
    while !done(&rt.state) {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "timed out: {what}"
        );
        rt.frame(DT);
        std::thread::sleep(Duration::from_millis(5));
    }
    settle(rt);
}

/// A state with one replayed session showing `text` at `cols` × `rows`, dock open on it.
fn with_text(text: &str, cols: u16, rows: u16, cfg: BackendConfig) -> AppState {
    let mut s = AppState::default();
    s.terminal.dry_spawn = true;
    let mut v = TermView::replay(text.as_bytes(), TermSize::cells(cols, rows), cfg);
    v.focused = true;
    s.terminal.show_view(v);
    s.shell.dock.height = 420.0;
    open_dock(&mut s);
    s
}

/// The window point of a grid cell's centre.
fn at(rt: &Runtime<AppState>, col: u16, row: u16) -> (f32, f32) {
    let (cx, cy) = rt.find("terminal/grid").expect("terminal/grid");
    let v = rt.state.terminal.view().expect("a view");
    let m = metrics::current();
    let (gw, gh) = (
        v.snap.size.cols as f32 * m.cell_w,
        v.snap.size.rows as f32 * m.cell_h,
    );
    (
        cx - gw / 2.0 + (col as f32 + 0.5) * m.cell_w,
        cy - gh / 2.0 + (row as f32 + 0.5) * m.cell_h,
    )
}

fn click(rt: &mut Runtime<AppState>, (x, y): (f32, f32)) {
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(rt);
}

fn mods(rt: &mut Runtime<AppState>, f: impl FnOnce(&mut Mods)) {
    let mut m = Mods::default();
    f(&mut m);
    rt.physical_input(PhysicalInput::Modifiers(m));
    settle(rt);
}

fn key(rt: &mut Runtime<AppState>, key: Key, f: impl FnOnce(&mut Mods)) {
    let mut m = Mods::default();
    f(&mut m);
    rt.key(KeyEvent { key, mods: m });
    settle(rt);
}

fn sent(rt: &Runtime<AppState>) -> Vec<u8> {
    rt.state
        .terminal
        .view()
        .map(|v| v.sent().to_vec())
        .unwrap_or_default()
}

#[test]
fn new_sessions_start_in_the_selected_project_then_the_active_one_then_home() {
    let home = PathBuf::from("/h");
    let local = TargetId::LocalClickHouse {
        project: "/w/acme".into(),
        name: "default".into(),
    };
    let cloud = TargetId::CloudService {
        org: "o".into(),
        id: "s".into(),
    };
    let active = Some(Path::new("/w/other"));
    assert_eq!(
        cwd_rule(Some(&local), active, home.clone()),
        PathBuf::from("/w/acme")
    );
    assert_eq!(
        cwd_rule(Some(&cloud), active, home.clone()),
        PathBuf::from("/w/other")
    );
    assert_eq!(
        cwd_rule(None, active, home.clone()),
        PathBuf::from("/w/other")
    );
    assert_eq!(cwd_rule(None, None, home.clone()), home);

    // Over the m0-demo fake inventory: the selected local server's project wins.
    let mut s = AppState::default();
    crate::services::prime(&mut s, "m0-demo.toml", "/fixture/acme").expect("m0-demo");
    let local = s
        .inventory
        .store
        .iter()
        .find(|t| matches!(t.id, TargetId::LocalClickHouse { .. }))
        .map(|t| t.id.clone())
        .expect("a local server in m0-demo");
    s.shell.selection = Selection::Item {
        feature: "test",
        id: local.key(),
    };
    assert_eq!(
        new_cwd(&s, &CwdRule::Project),
        PathBuf::from("/fixture/acme")
    );
    // A selection the inventory doesn't have falls back to the active project.
    s.shell.selection = Selection::Item {
        feature: "test",
        id: TargetId::LocalClickHouse {
            project: "/elsewhere".into(),
            name: "gone".into(),
        }
        .key(),
    };
    assert_eq!(
        new_cwd(&s, &CwdRule::Project),
        PathBuf::from("/fixture/acme")
    );
    assert_eq!(
        new_cwd(&s, &CwdRule::Fixed("/srv".into())),
        PathBuf::from("/srv")
    );
}

#[test]
fn cmd_click_opens_sql_in_a_query_tab_and_urls_in_the_browser_plain_clicks_go_to_the_app() {
    let dir = tempfile::tempdir().expect("tempdir");
    let sql = dir.path().join("q.sql");
    std::fs::write(&sql, "SELECT 1\n").expect("write q.sql");
    let line0 = format!("ran {}:3 ok", sql.display());
    let text = format!("{line0}\r\nsee https://docs.example.com/x for more\r\n$ ");
    let mut rt = runtime(with_text(&text, 120, 6, BackendConfig::default()));

    // ⌘ held over the URL: hovered; ⌘-click: a URL request.
    mods(&mut rt, |m| m.cmd = true);
    let url = at(&rt, 6, 1);
    rt.pointer_move(url.0, url.1);
    settle(&mut rt);
    assert!(
        rt.find("terminal/link-hover").is_some(),
        "no hover over the URL"
    );
    click(&mut rt, url);
    assert_eq!(rt.take_url_requests(), ["https://docs.example.com/x"]);

    // ⌘-click on the .sql path: a query tab with that file.
    let p = at(&rt, 6, 0);
    click(&mut rt, p);
    let s = &rt.state;
    let tab = s.shell.tabs.active().expect("a query tab");
    assert_eq!(
        s.shell.tabs.get(tab).map(|t| t.kind),
        Some(crate::features::query::KIND)
    );
    let file = s
        .query
        .tabs
        .get(&tab)
        .and_then(|t| t.file.as_ref())
        .map(|f| f.path.clone());
    assert_eq!(file.as_deref(), Some(sql.as_path()));
    assert!(rt.take_url_requests().is_empty());

    // Without ⌘ and with mouse reporting on, the click is the application's.
    mods(&mut rt, |_| {});
    assert!(
        rt.find("terminal/link-hover").is_none(),
        "hover stayed after ⌘ went"
    );
    rt.state
        .terminal
        .view()
        .expect("a view")
        .feed(b"\x1b[?1000h\x1b[?1006h");
    settle(&mut rt);
    let before = sent(&rt).len();
    click(&mut rt, url);
    let typed = String::from_utf8_lossy(&sent(&rt)[before..]).into_owned();
    assert!(
        typed.starts_with("\x1b[<0;"),
        "not a mouse report: {typed:?}"
    );
    assert!(
        rt.take_url_requests().is_empty(),
        "a plain click opened the link"
    );
}

#[test]
fn a_file_link_other_than_sql_goes_to_the_system_opener() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("server.log");
    std::fs::write(&log, "x").expect("write");
    let text = format!("tail {}", log.display());
    let mut rt = runtime(with_text(&text, 120, 3, BackendConfig::default()));
    mods(&mut rt, |m| m.cmd = true);
    let p = at(&rt, 8, 0);
    click(&mut rt, p);
    assert_eq!(rt.state.terminal.system_opens, [log]);
}

fn ten_thousand_lines() -> String {
    let mut out = String::new();
    for n in 1..=10_000u32 {
        out.push_str(&format!("line {n:05} alpha"));
        if n % 10 == 0 {
            out.push_str(" Error");
        }
        if n % 25 == 0 {
            out.push_str(" error");
        }
        out.push_str("\r\n");
    }
    out
}

fn search(rt: &mut Runtime<AppState>, text: &str, case: bool, regex: bool) {
    rt.update(|s, _| {
        find::open(s);
        let f = &mut s.terminal.find;
        f.edit = TextEdit::new(text);
        f.case_sensitive = case;
        f.regex = regex;
        f.current = None;
        find::request(s);
    });
    until(rt, "a find answer", |s| !s.terminal.find.is_pending());
}

fn count(rt: &Runtime<AppState>) -> String {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("terminal/find/count"))
        .and_then(|e| e.label)
        .unwrap_or_default()
}

#[test]
fn find_counts_caps_and_scrolls_the_match_into_view() {
    let cfg = BackendConfig {
        scrollback: 10_000,
        ..BackendConfig::default()
    };
    let mut rt = runtime(with_text(&ten_thousand_lines(), 80, 20, cfg));
    search(&mut rt, "Error", true, false);
    assert_eq!(rt.state.terminal.find.matches.len(), 1_000);
    assert!(!rt.state.terminal.find.capped);
    assert!(count(&rt).ends_with("of 1000"), "{}", count(&rt));
    search(&mut rt, "error", true, false);
    assert_eq!(rt.state.terminal.find.matches.len(), 400);
    search(&mut rt, "error", false, false);
    assert!(rt.state.terminal.find.capped);
    assert_eq!(rt.state.terminal.find.matches.len(), 1_000);
    assert!(count(&rt).ends_with("of 1000+"), "{}", count(&rt));
    search(&mut rt, r"line 0*12\d alpha", false, true);
    assert_eq!(rt.state.terminal.find.matches.len(), 10, "120..=129");
    search(&mut rt, "a(", false, true);
    assert!(rt.state.terminal.find.matches.is_empty());
    assert!(rt.state.terminal.find.error.is_some());
    assert!(!count(&rt).is_empty(), "the regex error isn't shown");

    // ↩ in the field: the next match, scrolled into the middle of the view.
    search(&mut rt, "line 00042 ", true, false);
    assert_eq!(rt.state.terminal.find.matches.len(), 1);
    let (x, y) = rt.find("terminal/find/input").expect("the find field");
    click(&mut rt, (x, y));
    key(&mut rt, Key::Enter, |_| {});
    let v = rt.state.terminal.view().expect("a view");
    let m = rt.state.terminal.find.matches[0];
    let row = m.start.line + v.snap.display_offset as i64;
    assert!(
        (0..20).contains(&row),
        "match line {} not in view",
        m.start.line
    );
    assert!(v.snap.rows[row as usize].text().starts_with("line 00042"));
    assert!(rt.find("terminal/find/highlights").is_some());
    // Escape closes the bar.
    key(&mut rt, Key::Escape, |_| {});
    assert!(!rt.state.terminal.find.open);
    assert!(rt.find("terminal/find").is_none());
}

fn two_sessions(jobs: [Option<&str>; 2]) -> (AppState, [SessionId; 2]) {
    let mut s = AppState::default();
    s.terminal.dry_spawn = true;
    let mut ids = [SessionId::new(); 2];
    for (i, job) in jobs.iter().enumerate() {
        let v = TermView::replay(b"$ ", TermSize::cells(40, 4), BackendConfig::default());
        ids[i] = s.terminal.show_view(v);
        s.terminal.session_mut(ids[i]).expect("session").fake_job = job.map(str::to_owned);
    }
    open_dock(&mut s);
    (s, ids)
}

#[test]
fn closing_a_running_tab_asks_an_idle_one_closes_and_quit_lists_every_running_one() {
    let (s, [idle, busy]) = two_sessions([None, Some("sleep")]);
    let mut rt = runtime(s);
    // The busy tab is active: its close button asks.
    let close_key = format!("terminal/tab/{}/close", busy.key());
    let p = rt.find(&close_key).expect("the busy tab's close button");
    click(&mut rt, p);
    assert!(rt.find("terminal/close-dialog").is_some());
    assert!(matches!(&rt.state.terminal.confirm, Some(Confirm::Close(r)) if r.process == "sleep"));
    let p = rt.find("terminal/close-dialog/cancel").expect("Cancel");
    click(&mut rt, p);
    assert!(rt.state.terminal.confirm.is_none());
    assert_eq!(rt.state.terminal.sessions.len(), 2);
    // Terminate closes it.
    rt.update(|s, _| close::request_close(s, busy));
    settle(&mut rt);
    let p = rt
        .find("terminal/close-dialog/terminate")
        .expect("Terminate");
    click(&mut rt, p);
    assert!(rt.state.terminal.session(busy).is_none());
    assert_eq!(rt.state.terminal.active, Some(idle));
    // The idle shell closes at once.
    rt.update(|s, _| close::request_close(s, idle));
    settle(&mut rt);
    assert!(rt.state.terminal.confirm.is_none());
    assert!(rt.state.terminal.sessions.is_empty());
    assert!(rt.find("terminal/empty").is_some());

    // Quitting with two running sessions lists both in one dialog.
    let (s, ids) = two_sessions([Some("claude"), Some("sleep")]);
    let mut rt = runtime(s);
    rt.update(close::request_quit);
    settle(&mut rt);
    let Some(Confirm::Quit(list)) = &rt.state.terminal.confirm else {
        panic!("no quit confirmation");
    };
    assert_eq!(list.len(), 2);
    for id in ids {
        let k = format!("terminal/close-dialog/session/{}", id.key());
        assert!(rt.find(&k).is_some(), "{k} not listed");
    }
    // With nothing running, quit doesn't ask.
    let (s, _) = two_sessions([None, None]);
    let mut rt = runtime(s);
    rt.update(close::request_quit);
    settle(&mut rt);
    assert!(rt.state.terminal.confirm.is_none());
}

#[test]
fn the_tab_list_survives_a_restart_dormant_and_agents_wait_for_start() {
    use wb_core::persist::{FileKind, open_store_from};

    let dir = tempfile::tempdir().expect("tempdir");
    let home = dir.path().join("wb");
    std::fs::create_dir_all(&home).expect("mkdir");
    std::fs::write(
        home.join(FileKind::Settings.name()),
        "version = 1\n[[terminal.profiles]]\nid = \"claude-code\"\nname = \"Claude Code\"\n\
         program = \"claude\"\nkind = \"agent\"\n",
    )
    .expect("settings.toml");
    let project = dir.path().join("acme");
    std::fs::create_dir_all(&project).expect("mkdir acme");
    let at_home = || {
        let mut s = AppState::default();
        crate::persist::start(
            &mut s,
            open_store_from(Some(home.clone().into()), None, true),
        );
        s.terminal.dry_spawn = true;
        s
    };

    let mut s = at_home();
    assert!(
        s.terminal
            .profiles
            .get(&ProfileId::new("claude-code"))
            .is_some()
    );
    let shell = super::new_session(&mut s, ProfileId::new("login")).expect("a shell");
    let agent = super::new_session(&mut s, ProfileId::new("claude-code")).expect("an agent");
    for t in &mut s.terminal.sessions {
        t.cwd.clone_from(&project);
    }
    s.terminal.session_mut(shell).expect("shell").title.user = Some("build".into());
    s.terminal
        .view()
        .expect("the agent's replay")
        .feed(b"export TOKEN=not-for-disk\r\n");
    let mut rt = runtime(s);
    settle(&mut rt);
    rt.state.store.flush();
    drop(rt);
    let json = std::fs::read_to_string(home.join(FileKind::Workspace.name())).expect("saved");
    assert!(
        json.contains("claude-code") && json.contains("\"build\""),
        "{json}"
    );
    assert!(
        !json.contains("not-for-disk"),
        "scrollback reached workspace.json"
    );

    let mut s = at_home();
    assert_eq!(s.terminal.sessions.len(), 2);
    assert!(
        s.terminal
            .sessions
            .iter()
            .all(|t| t.state == SessionState::Dormant)
    );
    assert_eq!(s.terminal.sessions[0].title.user.as_deref(), Some("build"));
    assert_eq!(
        s.terminal.sessions[1].profile,
        ProfileId::new("claude-code")
    );
    // The agent was focused: shown, it stays dormant with Start.
    open_dock(&mut s);
    let agent_id = s.terminal.active.expect("an active tab");
    let mut rt = runtime(s);
    let t = rt.state.terminal.session(agent_id).expect("the agent");
    assert!(
        t.view.is_none() && t.state == SessionState::Dormant,
        "the agent started"
    );
    let start = format!("terminal/dormant/{}/start", agent_id.key());
    assert!(rt.find(&start).is_some(), "no {start}");
    // The shell starts as soon as its tab is shown; the agent on Start.
    let shell_id = rt.state.terminal.sessions[0].id;
    let p = rt
        .find(&format!("terminal/tab/{}", shell_id.key()))
        .expect("the shell tab");
    click(&mut rt, p);
    assert!(
        rt.state
            .terminal
            .session(shell_id)
            .is_some_and(|t| t.view.is_some())
    );
    rt.update(|s, _| super::dock::activate(s, agent_id));
    settle(&mut rt);
    let p = rt.find(&start).expect("Start");
    click(&mut rt, p);
    assert!(
        rt.state
            .terminal
            .session(agent_id)
            .is_some_and(|t| t.view.is_some())
    );
    let _ = agent;
}

#[test]
fn cmd_t_is_a_terminal_tab_in_a_terminal_and_a_query_tab_elsewhere() {
    let mut s = with_text("$ ", 40, 4, BackendConfig::default());
    s.terminal.sessions[0].cwd = PathBuf::from("/fixture/acme");
    let mut rt = runtime(s);
    let p = at(&rt, 1, 0);
    click(&mut rt, p);
    key(&mut rt, Key::Command('t'), |m| m.cmd = true);
    assert_eq!(rt.state.terminal.sessions.len(), 2, "⌘T in a terminal");
    assert_eq!(
        rt.state.shell.tabs.len(),
        0,
        "⌘T in a terminal opened a main tab"
    );
    assert!(sent(&rt).is_empty(), "⌘T reached the PTY");
    // ⌘⇧[ goes back to the first tab; ⌘W closes it (an idle replay: no question).
    let first = rt.state.terminal.sessions[0].id;
    let p = at(&rt, 1, 0);
    click(&mut rt, p);
    key(&mut rt, Key::Command('{'), |m| {
        m.cmd = true;
        m.shift = true;
    });
    assert_eq!(rt.state.terminal.active, Some(first));
    let p = at(&rt, 1, 0);
    click(&mut rt, p);
    key(&mut rt, Key::Command('w'), |m| m.cmd = true);
    assert!(rt.state.terminal.session(first).is_none());

    // In a query editor ⌘T is a query tab.
    rt.update(|s, _| {
        crate::features::query::new_tab(s);
    });
    settle(&mut rt);
    let before = (rt.state.terminal.sessions.len(), rt.state.shell.tabs.len());
    key(&mut rt, Key::Command('t'), |m| m.cmd = true);
    assert_eq!(rt.state.terminal.sessions.len(), before.0);
    assert_eq!(rt.state.shell.tabs.len(), before.1 + 1);
}

#[test]
fn tabs_show_activity_bell_and_exit_and_rename_by_double_click() {
    let mut s = AppState::default();
    scenes::dock_terminal_tabs(&mut s);
    let ids: Vec<SessionId> = s.terminal.sessions.iter().map(|t| t.id).collect();
    let mut rt = runtime(s);
    let label = |rt: &Runtime<AppState>, id: SessionId| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(&format!("terminal/tab/{}", id.key())))
            .and_then(|e| e.label)
            .unwrap_or_default()
    };
    assert!(
        label(&rt, ids[1]).ends_with("new output"),
        "{}",
        label(&rt, ids[1])
    );
    assert!(
        label(&rt, ids[2]).contains("exited ✕ 1"),
        "{}",
        label(&rt, ids[2])
    );
    let items = (super::FEATURE.dock.as_ref().expect("dock").items)(&rt.state);
    assert_eq!(items[0].badge.as_deref(), Some("●"));
    // A bell in a tab off screen shows once that tab is looked at.
    rt.state
        .terminal
        .session(ids[1])
        .and_then(|t| t.view.as_ref())
        .expect("zsh")
        .feed(b"\x07");
    for _ in 0..40 {
        rt.frame(DT);
    }
    assert!(rt.state.terminal.session(ids[1]).is_some_and(|t| t.bell));
    // Showing it clears the dot and the bell.
    let p = rt
        .find(&format!("terminal/tab/{}", ids[1].key()))
        .expect("zsh tab");
    click(&mut rt, p);
    assert!(
        rt.state
            .terminal
            .session(ids[1])
            .is_some_and(|t| !t.bell && !t.activity)
    );
    // Double-click renames; Return keeps the name, which wins over the automatic title.
    rt.pointer_down(p.0, p.1);
    rt.pointer_up(p.0, p.1);
    rt.pointer_down(p.0, p.1);
    rt.pointer_up(p.0, p.1);
    settle(&mut rt);
    let field = format!("terminal/tab/{}/rename", ids[1].key());
    assert!(rt.find(&field).is_some(), "no {field}");
    rt.update(|s, _| {
        if let Some((_, e)) = s.terminal.rename.as_mut() {
            *e = TextEdit::new("build");
        }
        super::tabs::finish_rename(s, true);
    });
    settle(&mut rt);
    assert!(label(&rt, ids[1]).starts_with("build"));
    // Dragging the first tab right by one tab moves it.
    super::dock::move_tab(&mut rt.state, 0, 1);
    assert_eq!(rt.state.terminal.sessions[1].id, ids[0]);
}
