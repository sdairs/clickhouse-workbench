//! The shell's keys as palette actions (WB-009 moved them here from WB-003's `keys.rs`, with
//! the same behaviour): ⇧⌘B sidebar, ⌥⌘I inspector, ⌃\` dock, ⌘1…⌘8 tab by index, ⌘9 last
//! tab, ⌃Tab / ⌃⇧Tab next / previous, ⌘W close the active tab. A disabled action's key passes
//! on, so ⌘W with no tabs is still the window's.

use rune::Tx;

use super::tabs::request_close;
use crate::action::Action;
use crate::state::AppState;

pub static TOGGLE_SIDEBAR: Action = Action {
    id: "shell.toggle-sidebar",
    title: "Toggle sidebar",
    section: "View",
    keywords: &["inventory", "hide", "show", "pane"],
    shortcut: Some("shift+cmd+b"),
    run: |s, _| s.shell.sidebar.toggle(),
    ..Action::BASE
};

pub static TOGGLE_INSPECTOR: Action = Action {
    id: "shell.toggle-inspector",
    title: "Toggle inspector",
    section: "View",
    keywords: &["details", "hide", "show", "pane"],
    shortcut: Some("alt+cmd+i"),
    run: |s, _| s.shell.inspector.toggle(),
    ..Action::BASE
};

pub static TOGGLE_DOCK: Action = Action {
    id: "shell.toggle-dock",
    title: "Toggle dock",
    section: "View",
    keywords: &["terminal", "log", "bottom", "panel"],
    shortcut: Some("ctrl+`"),
    run: |s, _| {
        if s.shell.dock.open {
            s.shell.dock.open = false;
        } else {
            if s.shell.dock.active.is_none() {
                s.shell.dock.active = Some(crate::features::terminal::DOCK_ID.to_owned());
            }
            s.shell.dock.open = true;
        }
    },
    ..Action::BASE
};

fn has_tabs(s: &AppState) -> Result<(), &'static str> {
    if s.shell.tabs.is_empty() {
        Err("no tab is open")
    } else {
        Ok(())
    }
}

pub static CLOSE_TAB: Action = Action {
    id: "shell.close-tab",
    title: "Close tab",
    section: "Tabs",
    shortcut: Some("cmd+w"),
    enabled: has_tabs,
    run: |s, _| {
        if let Some(id) = s.shell.tabs.active() {
            request_close(s, id);
        }
    },
    ..Action::BASE
};

fn step(s: &mut AppState, by: isize) {
    if let Some(id) = s.shell.tabs.step(by) {
        s.shell.tabs.activate(id);
    }
}

pub static NEXT_TAB: Action = Action {
    id: "shell.next-tab",
    title: "Next tab",
    section: "Tabs",
    shortcut: Some("ctrl+tab"),
    enabled: has_tabs,
    run: |s, _| step(s, 1),
    ..Action::BASE
};

pub static PREV_TAB: Action = Action {
    id: "shell.prev-tab",
    title: "Previous tab",
    section: "Tabs",
    shortcut: Some("shift+ctrl+tab"),
    enabled: has_tabs,
    run: |s, _| step(s, -1),
    ..Action::BASE
};

/// Tab `N` (1-based); 9 is always the last tab, as in browsers.
fn tab_id(s: &AppState, n: usize) -> Option<super::TabId> {
    if n == 9 {
        s.shell.tabs.last()
    } else {
        s.shell.tabs.nth(n - 1)
    }
}

fn has_tab<const N: usize>(s: &AppState) -> Result<(), &'static str> {
    match tab_id(s, N) {
        Some(_) => Ok(()),
        None if N == 9 => Err("no tab is open"),
        None => Err("there aren't that many tabs"),
    }
}

fn go_to_tab<const N: usize>(s: &mut AppState, _: &mut Tx) {
    if let Some(id) = tab_id(s, N) {
        s.shell.tabs.activate(id);
    }
}

macro_rules! tab_action {
    ($name:ident, $n:literal, $title:literal) => {
        pub static $name: Action = Action {
            id: concat!("shell.tab-", $n),
            title: $title,
            section: "Tabs",
            keywords: &["switch", "go"],
            shortcut: Some(concat!("cmd+", $n)),
            enabled: has_tab::<$n>,
            run: go_to_tab::<$n>,
            ..Action::BASE
        };
    };
}

tab_action!(TAB_1, 1, "Go to tab 1");
tab_action!(TAB_2, 2, "Go to tab 2");
tab_action!(TAB_3, 3, "Go to tab 3");
tab_action!(TAB_4, 4, "Go to tab 4");
tab_action!(TAB_5, 5, "Go to tab 5");
tab_action!(TAB_6, 6, "Go to tab 6");
tab_action!(TAB_7, 7, "Go to tab 7");
tab_action!(TAB_8, 8, "Go to tab 8");
tab_action!(TAB_9, 9, "Go to last tab");
