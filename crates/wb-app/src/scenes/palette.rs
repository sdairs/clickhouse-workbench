//! The palette's scenes (WB-009): `palette-open-empty`, `palette-actions` ("tog"),
//! `palette-targets` (`@` over the `m0-demo` targets) and `palette-no-results`.

use crate::features::palette;
use crate::state::AppState;

/// The shell with three tabs behind it, as the palette usually opens, over the `m0-demo`
/// inventory (WB-006's `services::prime`).
fn behind(s: &mut AppState) {
    crate::scenes::shell::tabs(s);
    // A broken fixture shows in `services/status` and leaves the `@` rows empty.
    if let Err(e) = crate::services::prime(s, "m0-demo.toml", "/home/user/acme") {
        s.services.error = Some(format!("m0-demo: {e}"));
    }
}

/// ⌘K with nothing typed: a recent pick, then every enabled action by section.
pub fn open_empty(s: &mut AppState) {
    behind(s);
    s.palette.mru = vec!["actions:shell.toggle-dock".into()];
    palette::open(s);
}

/// "tog": the three toggles, best match first.
pub fn actions(s: &mut AppState) {
    behind(s);
    palette::open_with(s, "tog");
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
