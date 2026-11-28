//! `rune::Runtime` tests of the shell: pane toggles, the dock grip, closing, tab keys, and a
//! bare feature changing nothing.

use rune::{Cx, El, Env, Key, KeyEvent, Mods, Runtime};

use super::keys::on_key_with;
use super::{on_key, poll, poll_with, view_with};
use crate::feature::Feature;
use crate::features::demo;
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

fn runtime(s: AppState) -> Runtime<AppState> {
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(on_key);
    rt.poll = Some(poll);
    rt.frame(0.0);
    rt
}

fn settle(rt: &mut Runtime<AppState>) {
    for _ in 0..90 {
        rt.frame(DT);
    }
}

fn chord(key: Key, f: impl FnOnce(&mut Mods)) -> KeyEvent {
    let mut mods = Mods::default();
    f(&mut mods);
    KeyEvent { key, mods }
}

fn press(rt: &mut Runtime<AppState>, ev: KeyEvent) {
    rt.key(ev);
    settle(rt);
}

fn width(rt: &Runtime<AppState>, key: &str) -> f32 {
    rt.presented(key).unwrap_or_else(|| panic!("no {key}")).0[2]
}

fn height(rt: &Runtime<AppState>, key: &str) -> f32 {
    rt.presented(key).unwrap_or_else(|| panic!("no {key}")).0[3]
}

fn sidebar_key() -> KeyEvent {
    chord(Key::Command('b'), |m| (m.cmd, m.shift) = (true, true))
}
fn inspector_key() -> KeyEvent {
    chord(Key::Command('i'), |m| (m.cmd, m.alt) = (true, true))
}
fn dock_key() -> KeyEvent {
    chord(Key::Text("`".into()), |m| m.ctrl = true)
}
fn cmd(c: char) -> KeyEvent {
    chord(Key::Command(c), |m| m.cmd = true)
}

fn tabs_scene() -> AppState {
    let mut s = AppState::default();
    crate::scenes::shell::tabs(&mut s);
    s
}

/// Runs `on_key` once through the runtime and says whether it took the key.
fn taken(rt: &mut Runtime<AppState>, ev: KeyEvent) -> bool {
    let mut taken = false;
    rt.update(|s, tx| taken = on_key(s, &ev, tx));
    settle(rt);
    taken
}

fn click(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(rt);
}

fn label(rt: &Runtime<AppState>, key: &str) -> Option<String> {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
        .and_then(|e| e.label.or(e.text))
}

#[test]
fn the_three_pane_keys_collapse_and_restore_their_panes() {
    let mut rt = runtime(AppState::default());
    settle(&mut rt);
    let g0 = rt.state.shell.generation;

    assert_eq!(width(&rt, "sidebar-pane"), 260.0);
    press(&mut rt, sidebar_key());
    assert_eq!(width(&rt, "sidebar-pane"), 0.0);
    assert_eq!(rt.state.shell.generation, g0 + 1);
    press(&mut rt, sidebar_key());
    assert_eq!(width(&rt, "sidebar-pane"), 260.0);
    assert_eq!(rt.state.shell.generation, g0 + 2);

    // UX v2: no permanent SplitView inspector column; detail panel starts closed and opens as a
    // 320 pt right-edge overlay on demand.
    assert!(rt.find("inspector-pane").is_none());
    assert!(!rt.state.shell.inspector.is_open());
    assert!(rt.find("shell/inspector").is_none());
    press(&mut rt, inspector_key());
    assert!(rt.state.shell.inspector.is_open());
    assert_eq!(width(&rt, "shell/inspector"), 320.0);
    assert!(rt.find("shell/inspector/empty").is_some());
    assert_eq!(rt.state.shell.generation, g0 + 3);
    press(&mut rt, inspector_key());
    assert!(!rt.state.shell.inspector.is_open());
    assert!(rt.find("shell/inspector").is_none());
    assert_eq!(rt.state.shell.generation, g0 + 4);

    // UX v2: the bottom panel starts closed at 0 pt (the 26 pt status bar replaces the old tab
    // strip); ⌃` opens Terminal and closes back to 0 pt.
    assert_eq!(height(&rt, "shell/status-bar"), 26.0);
    assert_eq!(height(&rt, "shell/dock"), 0.0);
    assert!(rt.find("shell/dock/body").is_none());
    press(&mut rt, dock_key());
    let open = height(&rt, "shell/dock/body");
    assert_eq!(rt.state.shell.dock.active.as_deref(), Some("terminal"));
    assert_eq!(height(&rt, "shell/dock"), 240.0);
    assert!(open > 150.0, "the dock body is {open} pt");
    assert_eq!(rt.state.shell.generation, g0 + 5);
    press(&mut rt, dock_key());
    assert_eq!(height(&rt, "shell/dock"), 0.0);
    assert!(rt.find("shell/dock/body").is_none());
    assert_eq!(rt.state.shell.generation, g0 + 6);
}

#[test]
fn dragging_the_dock_grip_resizes_it_and_clamps() {
    let mut s = AppState::default();
    s.shell.dock.open = true;
    let mut rt = runtime(s);
    settle(&mut rt);
    let g0 = rt.state.shell.generation;
    let drag = |rt: &mut Runtime<AppState>, dy: f32| {
        let (x, y) = rt
            .find("shell/dock/grip")
            .unwrap_or_else(|| panic!("no grip"));
        rt.pointer_down(x, y);
        rt.frame(DT);
        rt.pointer_move(x, y + dy / 2.0);
        rt.frame(DT);
        rt.pointer_move(x, y + dy);
        rt.frame(DT);
        rt.pointer_up(x, y + dy);
        settle(rt);
    };
    drag(&mut rt, -100.0);
    assert_eq!(rt.state.shell.dock.height, 340.0);
    assert_eq!(height(&rt, "shell/dock"), 340.0);
    assert!(rt.state.shell.generation > g0);
    drag(&mut rt, 400.0);
    assert_eq!(rt.state.shell.dock.height, 120.0, "clamped at 120 pt");
    drag(&mut rt, -2000.0);
    assert_eq!(
        rt.state.shell.dock.height, 560.0,
        "70 % of an 800 pt window"
    );
}

#[test]
fn cmd_w_on_a_dirty_tab_asks_first_and_without_tabs_passes() {
    let mut rt = runtime(AppState::default());
    assert!(!taken(&mut rt, cmd('w')), "no tabs: ⌘W is the window's");

    let mut s = AppState::default();
    s.demo.on = true;
    let clean = demo::open(&mut s, "clean", false, None);
    let dirty = demo::open(&mut s, "dirty", true, None);
    let mut rt = runtime(s);
    assert!(taken(&mut rt, cmd('w')));
    assert!(
        rt.find("shell/close-confirm").is_some(),
        "no confirm dialog"
    );
    assert!(rt.state.shell.tabs.contains(dirty));

    // A second ⌘W while asking is consumed: the dialog stays and the window keeps the tab.
    assert!(taken(&mut rt, cmd('w')), "⌘W fell through to window close");
    assert!(
        rt.find("shell/close-confirm").is_some(),
        "confirm dismissed"
    );
    assert!(rt.state.shell.confirm.is_some());
    assert!(rt.state.shell.tabs.contains(dirty));

    // Cancel keeps it; Close tab closes it and goes back to the other tab.
    let (x, y) = rt
        .find("shell/close-confirm/cancel")
        .unwrap_or_else(|| panic!("no cancel"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(&mut rt);
    assert!(rt.state.shell.confirm.is_none());
    assert!(rt.state.shell.tabs.contains(dirty));
    assert!(taken(&mut rt, cmd('w')));
    let (x, y) = rt
        .find("shell/close-confirm/close")
        .unwrap_or_else(|| panic!("no close"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(&mut rt);
    assert!(!rt.state.shell.tabs.contains(dirty));
    assert_eq!(rt.state.shell.tabs.active(), Some(clean));
    assert!(rt.find("shell/close-confirm").is_none());

    // A clean tab closes without asking.
    assert!(taken(&mut rt, cmd('w')));
    assert!(rt.state.shell.tabs.is_empty());
    assert!(rt.find("shell/main/empty").is_some());
}

#[test]
fn index_and_cycle_keys_move_between_tabs() {
    let mut rt = runtime(tabs_scene());
    let ids: Vec<_> = rt.state.shell.tabs.iter().map(|t| t.id).collect();
    press(&mut rt, cmd('1'));
    assert_eq!(rt.state.shell.tabs.active(), Some(ids[0]));
    press(&mut rt, cmd('9'));
    assert_eq!(rt.state.shell.tabs.active(), Some(ids[2]));
    press(&mut rt, chord(Key::Tab, |m| m.ctrl = true));
    assert_eq!(rt.state.shell.tabs.active(), Some(ids[0]), "wraps");
    press(
        &mut rt,
        chord(Key::Tab, |m| (m.ctrl, m.shift) = (true, true)),
    );
    assert_eq!(rt.state.shell.tabs.active(), Some(ids[2]));
    assert!(!taken(&mut rt, cmd('8')), "no eighth tab");
}

#[test]
fn clicking_a_tab_activates_it_and_dragging_reorders() {
    let mut rt = runtime(tabs_scene());
    settle(&mut rt);
    let ids: Vec<_> = rt.state.shell.tabs.iter().map(|t| t.id).collect();
    let key = |i: usize| format!("shell/tab/{}", ids[i].key());
    let (x, y) = rt.find(&key(0)).unwrap_or_else(|| panic!("no tab"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(&mut rt);
    assert_eq!(rt.state.shell.tabs.active(), Some(ids[0]));
    assert!(rt.find(&format!("{}/close", key(0))).is_some());

    // Drag the first tab past the second's centre.
    let w = width(&rt, &key(0));
    let (x, y) = rt.find(&key(0)).unwrap_or_else(|| panic!("no tab"));
    rt.pointer_down(x, y);
    rt.frame(DT);
    rt.pointer_move(x + w * 0.5, y);
    rt.frame(DT);
    rt.pointer_move(x + w, y);
    rt.frame(DT);
    rt.pointer_up(x + w, y);
    settle(&mut rt);
    let order: Vec<_> = rt.state.shell.tabs.iter().map(|t| t.id).collect();
    assert_eq!(order, [ids[1], ids[0], ids[2]]);
    assert!(rt.state.shell.tab_drag.is_none());
}

#[test]
fn copying_an_inspector_command_writes_the_clipboard() {
    let mut s = AppState::default();
    crate::scenes::shell::inspector(&mut s);
    let mut rt = runtime(s);
    settle(&mut rt);
    let (x, y) = rt
        .find("shell/inspector/command/1")
        .unwrap_or_else(|| panic!("no copy button"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(DT);
    let copied = rt
        .copy_request
        .as_ref()
        .map(|c| c.content().text().to_owned());
    assert!(
        copied
            .as_deref()
            .is_some_and(|c| c.contains("clickhousectl cloud service get --name prod-eu --json")),
        "copied {copied:?}"
    );
}

static BARE: Feature = Feature {
    id: "bare",
    ..Feature::NONE
};

fn demo_only(s: &AppState, cx: &mut Cx<AppState>) -> El {
    view_with(s, cx, &[&demo::FEATURE])
}

fn demo_and_bare(s: &AppState, cx: &mut Cx<AppState>) -> El {
    view_with(s, cx, &[&demo::FEATURE, &BARE])
}

#[test]
fn a_bare_feature_changes_nothing() {
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let layout = |view: fn(&AppState, &mut Cx<AppState>) -> El| {
        let mut rt = Runtime::new(tabs_scene(), view, (1280.0, 800.0), env);
        rt.frame(0.0);
        rt.elements()
            .into_iter()
            .map(|e| (e.path, e.rect.map(|v| v.to_bits())))
            .collect::<Vec<_>>()
    };
    assert_eq!(layout(demo_only), layout(demo_and_bare));

    let mut rt = Runtime::new(tabs_scene(), demo_and_bare, (1280.0, 800.0), env);
    rt.frame(0.0);
    let mut out = (true, true);
    rt.update(|s, tx| {
        out.0 = poll_with(s, 0.0, tx, &[&demo::FEATURE, &BARE]);
        out.1 = on_key_with(s, &chord(Key::Text("x".into()), |_| {}), tx, &[&BARE]);
    });
    assert_eq!(
        out,
        (false, false),
        "a bare feature polls and takes keys like none"
    );
}

#[test]
fn an_inspector_taller_than_its_pane_scrolls() {
    // The command log's failed record fills more than the inspector above a 340 pt dock.
    let mut s = AppState::default();
    crate::features::commandlog::scenes::populated(&mut s);
    let mut rt = runtime(s);
    settle(&mut rt);
    let view = height(&rt, "shell/inspector/scroll");
    let body = height(&rt, "shell/inspector/body");
    assert!(body > view, "body {body} fits the {view} pt viewport");
    let title_y = |rt: &Runtime<AppState>| {
        rt.presented("shell/inspector/title")
            .unwrap_or_else(|| panic!("no title"))
            .0[1]
    };
    let before = title_y(&rt);
    let (x, y) = rt
        .find("shell/inspector/title")
        .unwrap_or_else(|| panic!("no title"));
    rt.wheel(x, y, -200.0);
    settle(&mut rt);
    assert!(title_y(&rt) < before, "the inspector did not scroll");
}

#[test]
fn status_bar_shows_command_count_and_toggles_commandlog() {
    let mut rt = runtime(AppState::default());
    settle(&mut rt);
    assert_eq!(height(&rt, "shell/status-bar"), 26.0);
    assert!(rt.find("live/indicator").is_some());
    assert_eq!(
        label(&rt, "shell/status-bar/commands").as_deref(),
        Some("0 commands")
    );

    let record = |id: u64| {
        let inv = wb_chctl::Invocation::new(["local", "clickhouse", "list", "--json"]);
        wb_chctl::CommandRecord {
            outcome: wb_chctl::Outcome::Ok,
            duration_ms: Some(5),
            ..wb_chctl::CommandRecord::for_invocation(
                id,
                uuid::Uuid::new_v4(),
                &inv,
                "app:workbench",
            )
        }
    };
    crate::services::sink(&rt.state).record(&record(1));
    rt.invalidate();
    settle(&mut rt);
    assert_eq!(
        label(&rt, "shell/status-bar/commands").as_deref(),
        Some("1 command")
    );

    crate::services::sink(&rt.state).record(&record(2));
    rt.invalidate();
    settle(&mut rt);
    assert_eq!(
        label(&rt, "shell/status-bar/commands").as_deref(),
        Some("2 commands")
    );

    click(&mut rt, "shell/status-bar/commands");
    assert!(rt.state.shell.dock.open);
    assert_eq!(rt.state.shell.dock.active.as_deref(), Some("commandlog"));
    assert_eq!(height(&rt, "shell/dock"), 240.0);

    click(&mut rt, "shell/status-bar/commands");
    assert!(!rt.state.shell.dock.open);
    assert_eq!(height(&rt, "shell/dock"), 0.0);
}

#[test]
fn status_bar_shows_jobs_running_and_failed_and_toggles_jobs() {
    let mut rt = runtime(AppState::default());
    settle(&mut rt);
    assert_eq!(label(&rt, "shell/status-bar/jobs").as_deref(), Some("Jobs"));

    rt.update(|s, _| {
        s.jobs.runner.start(crate::features::jobs::demo_spec(None));
    });
    settle(&mut rt);
    assert_eq!(
        label(&rt, "shell/status-bar/jobs").as_deref(),
        Some("1 running")
    );

    click(&mut rt, "shell/status-bar/jobs");
    assert!(rt.state.shell.dock.open);
    assert_eq!(rt.state.shell.dock.active.as_deref(), Some("jobs"));

    click(&mut rt, "shell/status-bar/jobs");
    assert!(!rt.state.shell.dock.open);

    let mut failed_state = AppState::default();
    crate::scenes::jobs::finished(&mut failed_state);
    failed_state.shell.dock.open = false;
    let mut rt_failed = runtime(failed_state);
    settle(&mut rt_failed);
    assert_eq!(
        label(&rt_failed, "shell/status-bar/jobs").as_deref(),
        Some("1 failed")
    );
}

#[test]
fn status_bar_terminal_toggles_panel_and_shows_activity_dot() {
    let mut rt = runtime(AppState::default());
    settle(&mut rt);
    assert!(rt.find("shell/status-bar/terminal").is_some());
    assert!(rt.find("shell/status-bar/terminal/dot").is_none());
    assert_eq!(height(&rt, "shell/dock"), 0.0);

    click(&mut rt, "shell/status-bar/terminal");
    assert!(rt.state.shell.dock.open);
    assert_eq!(rt.state.shell.dock.active.as_deref(), Some("terminal"));
    assert_eq!(height(&rt, "shell/dock"), 240.0);

    click(&mut rt, "shell/status-bar/terminal");
    assert!(!rt.state.shell.dock.open);
    assert_eq!(height(&rt, "shell/dock"), 0.0);

    rt.update(|s, _| {
        let mut sess = crate::features::terminal::TerminalSession::new(
            s.terminal.profiles.default_id(),
            std::path::PathBuf::from("/tmp"),
        );
        sess.bell = true;
        s.terminal.sessions.push(sess);
    });
    settle(&mut rt);
    assert!(
        rt.find("shell/status-bar/terminal/dot").is_some(),
        "activity dot should appear for hidden terminal with bell"
    );
}

#[test]
fn right_edge_detail_overlay_opens_and_closes_on_button_and_escape() {
    let mut rt = runtime(tabs_scene());
    settle(&mut rt);
    assert!(!rt.state.shell.inspector.is_open());
    assert!(rt.find("shell/inspector").is_none());

    // Opening via toolbar button pins a 320 pt overlay on the right edge without shrinking main.
    let main_w_closed = width(&rt, "shell/main");
    click(&mut rt, "shell/inspector-toggle");
    assert!(rt.state.shell.inspector.is_open());
    let ins_rect = rt
        .presented("shell/inspector")
        .unwrap_or_else(|| panic!("no shell/inspector"))
        .0;
    assert_eq!(ins_rect[2], 320.0);
    assert!((ins_rect[0] + ins_rect[2] - 1280.0).abs() < 0.5);
    assert_eq!(width(&rt, "shell/main"), main_w_closed);

    // Close button dismisses the overlay.
    click(&mut rt, "shell/inspector/close");
    assert!(!rt.state.shell.inspector.is_open());
    assert!(rt.find("shell/inspector").is_none());

    // Escape dismisses the overlay when no modal or focused terminal owns it.
    press(&mut rt, inspector_key());
    assert!(rt.state.shell.inspector.is_open());
    assert!(taken(&mut rt, chord(Key::Escape, |_| {})));
    assert!(!rt.state.shell.inspector.is_open());
    assert!(rt.find("shell/inspector").is_none());

    // Escape is NOT consumed by the detail overlay when a focused terminal owns it.
    press(&mut rt, inspector_key());
    assert!(rt.state.shell.inspector.is_open());
    rt.update(|s, _| {
        let mut v = crate::features::terminal::TermView::replay(
            b"$ ",
            wb_term::TermSize::cells(40, 4),
            wb_term::BackendConfig::default(),
        );
        v.focused = true;
        s.terminal.show_view(v);
        crate::features::terminal::open_dock(s);
    });
    settle(&mut rt);
    assert!(
        !taken(&mut rt, chord(Key::Escape, |_| {})),
        "focused terminal must receive Escape"
    );
    assert!(rt.state.shell.inspector.is_open());
}
