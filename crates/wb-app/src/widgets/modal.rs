//! The one modal dialog frame (FU-12 9): every dialog builds a `rune_kit::Dialog` and mounts it
//! with [`Modal::mount`] (`use crate::widgets::modal::Modal as _;`, then `.mount(k, vcx.layer)`
//! where `.build(k, vcx.layer)` was), so all of them
//!
//! - dim the window behind them with [`scrim`] (the kit's 30 % black scrim barely shows on the
//!   brand's near-black page), and block it: the panel is Rune's modal (focus trapped, the
//!   background inert), and the scrim takes the presses;
//! - hang from a fixed top edge ([`TOP`]) instead of being centred, so a field error that grows
//!   the panel moves only its bottom edge.

use rune::{Color, El};
use rune_kit::{Dialog, Kit};

/// The scrim behind every dialog.
pub fn scrim() -> Color {
    Color::BLACK.alpha(0.6)
}
/// The panel's top edge: near the window top, so the tallest dialog (Cloud Postgres create with an
/// error) still fits an 800 pt window.
pub const TOP: f32 = 32.0;

/// Mounts `d` into `layer` with the shared scrim and placement. A closed dialog mounts nothing.
pub fn build(d: Dialog, k: &Kit, layer: &mut Vec<El>) {
    let mut mine = Vec::new();
    d.build(k, &mut mine);
    // rune-kit pushes the scrim, then the full-window layer that holds the panel.
    let n = mine.len();
    for (i, e) in mine.into_iter().enumerate() {
        layer.push(match (n, i) {
            (2, 0) => e.fill(scrim()),
            (2, 1) => e.items_start().pt(TOP),
            _ => e,
        });
    }
}

/// `Dialog::mount`: [`build`] as a method, so a dialog's builder chain ends the same way.
pub trait Modal {
    fn mount(self, k: &Kit, layer: &mut Vec<El>);
}

impl Modal for Dialog {
    fn mount(self, k: &Kit, layer: &mut Vec<El>) {
        build(self, k, layer);
    }
}
