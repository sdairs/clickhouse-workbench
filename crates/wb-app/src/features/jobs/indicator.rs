//! The toolbar's jobs indicator (trailing, `jobs/indicator`): "⟳ N jobs" while any job runs,
//! hidden otherwise; a click opens the dock on Jobs.

use rune::{El, row, text};

use super::{cycle_icon, open_dock};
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
    let label = label(n);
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
        .child(cycle_icon(th).a11y_hidden())
        .child(
            text(label)
                .font(k.ty.small_medium)
                .color(k.c.text_base)
                .a11y_hidden(),
        );
    Some(k.interactive(e))
}
