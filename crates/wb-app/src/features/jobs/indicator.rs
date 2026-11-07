//! The toolbar's jobs indicator (trailing, `jobs/indicator`): the shared transition glyph (◐)
//! and "N jobs in progress" while any job runs, hidden otherwise (the Fleet's attention row says
//! the same, FU-11); a click opens the dock on Jobs.

use rune::{El, row, text};

use super::open_dock;
use crate::feature::ViewCtx;
use crate::state::AppState;

/// "1 job", "3 jobs".
pub fn label(n: usize) -> String {
    format!("{n} job{}", if n == 1 { "" } else { "s" })
}

pub fn build(s: &AppState, vcx: &mut ViewCtx<'_>) -> Option<El> {
    let n = s.jobs.runner.running();
    if n == 0 {
        return None;
    }
    let th = vcx.th;
    let k = th.kit;
    let label = format!("{} in progress", label(n));
    let e = row()
        .key("jobs/indicator")
        .role("button")
        .label(label.clone())
        .description("Open the Jobs tab")
        .h(24.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(k.radius.md)
        .focusable(true)
        .focus_ring(2.0, 0.0, k.c.border_focus)
        .on_press(|s: &mut AppState| open_dock(s))
        .child(
            crate::theme::status_dot(th.t, crate::theme::StatusHue::Transition, false)
                .a11y_hidden(),
        )
        .child(
            text(label)
                .font(k.ty.small_medium)
                .color(k.c.text_muted)
                .a11y_hidden(),
        );
    Some(k.interactive(e))
}
