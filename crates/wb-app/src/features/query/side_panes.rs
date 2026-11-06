//! The Query tab's side panes (WB-025 owns this registration point).
//!
//! Registration point (design/06-swarm-playbook.md): append one `&<path>::<PANE>,` line per pane
//! to `SIDE_PANES`, sorted by id. Each pane is a `SidePaneSpec { id, title, view }` static in its
//! own feature (Schema, WB-029; History and Saved, WB-028), and that feature binds its own
//! shortcut (⌥⌘1, ⌘Y). With nothing registered the side pane and its toggle are absent.

use super::side_pane::SidePaneSpec;

#[rustfmt::skip]
pub static SIDE_PANES: &[&SidePaneSpec] = &[
    &crate::features::schema::PANE,
    &crate::features::history::PANE,
    &crate::features::history::SAVED_PANE,
];
