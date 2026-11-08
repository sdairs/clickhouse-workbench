//! The palette's scenes (WB-009): `palette-open-empty`, `palette-actions` ("tog"),
//! `palette-targets` (`@` over the `m0-demo` targets) and `palette-no-results`.

use crate::features::palette;
use crate::state::AppState;

/// The shell with three tabs behind it, as the palette usually opens, over the `m0-demo`
/// inventory (WB-006's `services::prime`).
fn behind(s: &mut AppState) {
    crate::scenes::shell::tabs(s);
    // A broken fixture shows in `services/status` and leaves the `@` rows empty.
    if let Err(e) = crate::services::prime(s, "m0-demo.toml", "/fixture/acme") {
        s.services.error = Some(format!("m0-demo: {e}"));
    }
}

/// ⌘K with nothing typed: a recent pick, then every enabled action by section.
pub fn open_empty(s: &mut AppState) {
    behind(s);
    s.palette.mru = vec!["actions:shell.toggle-dock".into()];
    palette::open(s);
}

/// "tog": the three toggles, best match first. `orders.sql` is a real query tab here, so the
/// query toggles are available, as they are in the app (FU-16 item 9).
pub fn actions(s: &mut AppState) {
    behind(s);
    let id = orders_query_tab(s);
    s.shell.tabs.activate(id);
    palette::open_with(s, "tog");
}

/// Replaces the shell scene's demo `orders.sql` placeholder with a query tab on that file, in
/// the strip (it opens last).
fn orders_query_tab(s: &mut AppState) -> crate::shell::TabId {
    let demo = s
        .demo
        .tabs
        .iter()
        .find(|(_, t)| t.title == "orders.sql")
        .map(|(id, _)| *id);
    let id = crate::features::query::new_tab(s);
    // No schema pane: the palette is what the scene shows.
    let t = s.query.tab_mut(id);
    if t.side.pane.is_open() {
        t.side.pane.toggle();
    }
    s.query.tab_mut(id).file = Some(crate::features::query::state::FileRef {
        path: std::path::PathBuf::from("/fixture/acme/queries/orders.sql"),
        mtime: std::time::SystemTime::UNIX_EPOCH,
    });
    if let Some(d) = demo {
        s.shell.tabs.close(d);
        s.demo.tabs.remove(&d);
    }
    id
}

/// `@`: every target of the `m0-demo` scenario, local and Cloud.
pub fn targets(s: &mut AppState) {
    behind(s);
    palette::open_with(s, "@");
}

/// A query nothing matches.
pub fn no_results(s: &mut AppState) {
    behind(s);
    palette::open_with(s, "zzq");
}
