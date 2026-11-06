//! The shell's scenes (WB-003), over the `demo` feature: `shell-empty`, `shell-tabs`,
//! `shell-collapsed`, `shell-dock` and `shell-inspector`.

use crate::feature::Selection;
use crate::features::demo;
use crate::state::AppState;
use crate::theme::TagHue;

/// Nothing registered shows: the sidebar, main pane, inspector and dock empty states.
pub fn empty(_: &mut AppState) {}

/// Three demo tabs, the second active and dirty, one tagged prod; the demo sidebar and dock.
pub fn tabs(s: &mut AppState) {
    s.demo.on = true;
    let _ = demo::open(s, "Fleet", false, None);
    let orders = demo::open(s, "orders.sql", true, None);
    let _ = demo::open(s, "events (table)", false, Some(TagHue::Prod));
    s.shell.tabs.activate(orders);
}

/// [`tabs`] with the sidebar and inspector closed.
pub fn collapsed(s: &mut AppState) {
    tabs(s);
    s.shell.sidebar.set_open(false);
    s.shell.inspector.set_open(false);
}

/// [`tabs`] with the dock open at 320 pt on the demo item.
pub fn dock(s: &mut AppState) {
    tabs(s);
    s.shell.dock.open = true;
    s.shell.dock.height = 320.0;
    s.shell.dock.active = Some("demo".into());
}

/// [`tabs`] with a demo row selected: the inspector shows it and its two commands.
pub fn inspector(s: &mut AppState) {
    tabs(s);
    s.shell.selection = Selection::Item {
        feature: "demo",
        id: "prod-eu".into(),
    };
}
