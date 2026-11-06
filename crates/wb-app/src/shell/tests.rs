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

    assert_eq!(width(&rt, "inspector-pane"), 300.0);
    press(&mut rt, inspector_key());
    assert_eq!(width(&rt, "inspector-pane"), 0.0);
    assert_eq!(rt.state.shell.generation, g0 + 3);
    press(&mut rt, inspector_key());
    assert_eq!(width(&rt, "inspector-pane"), 300.0);
    assert_eq!(rt.state.shell.generation, g0 + 4);

    // The dock starts closed: only its tab row shows.
    assert_eq!(height(&rt, "shell/dock/body"), 0.0);
    press(&mut rt, dock_key());
    let open = height(&rt, "shell/dock/body");
    assert_eq!(height(&rt, "shell/dock"), 240.0);
    assert!(open > 150.0, "the dock body is {open} pt");
    assert_eq!(rt.state.shell.generation, g0 + 5);
    press(&mut rt, dock_key());
    assert_eq!(height(&rt, "shell/dock/body"), 0.0);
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
