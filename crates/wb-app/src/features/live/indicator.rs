//! Compact live-refresh status badge (`live/indicator`) for the sidebar footer or status bar
//! (WB-047).
//!
//! Summarizes the aggregate [`WatchMode`] across all watched paths:
//! - `"Live"` with a green status dot when OS event notifications are active (and none fell back
//!   to polling),
//! - `"Polling"` with a muted dot when any path fell back to polling or no watched path is
//!   available yet,
//! - `"Off"` with a muted dot when live refresh is disabled.
//!
//! The `.help(...)` tooltip lists every configured [`WatchStatus`] with its mode and reason.

use rune::{El, row, text};
use wb_core::live::{WatchMode, WatchStatus};
use wb_core::projects::abbreviate_home;

use crate::feature::ViewCtx;
use crate::state::AppState;
use crate::theme::{StatusHue, status_dot};

/// Compact label summarizing live-refresh status across `statuses`.
pub fn summary_label(enabled: bool, statuses: &[WatchStatus]) -> &'static str {
    if !enabled {
        return "Off";
    }
    if statuses
        .iter()
        .any(|st| matches!(st.mode, WatchMode::Polling(_)))
    {
        return "Polling";
    }
    if statuses
        .iter()
        .any(|st| matches!(st.mode, WatchMode::Events))
    {
        return "Live";
    }
    "Polling"
}

/// Status dot hue matching [`summary_label`].
pub fn summary_hue(enabled: bool, statuses: &[WatchStatus]) -> StatusHue {
    if summary_label(enabled, statuses) == "Live" {
        StatusHue::Running
    } else {
        StatusHue::Stopped
    }
}

/// Multi-line `.help(...)` tooltip listing each [`WatchStatus`].
pub fn tooltip(enabled: bool, statuses: &[WatchStatus]) -> String {
    if !enabled {
        return "Live refresh is off (using polling)".to_owned();
    }
    if statuses.is_empty() {
        return "Live refresh: polling (no watched paths)".to_owned();
    }
    let mut lines = Vec::with_capacity(statuses.len());
    for st in statuses {
        let path = abbreviate_home(&st.path);
        let mode = match &st.mode {
            WatchMode::Events => "live events".to_owned(),
            WatchMode::Polling(reason) => format!("polling ({reason})"),
            WatchMode::NotAvailable => "not available".to_owned(),
        };
        lines.push(format!("{path}: {mode}"));
    }
    lines.join("\n")
}

/// Renders the compact `live/indicator` badge ready for the sidebar footer or status bar.
#[allow(
    dead_code,
    reason = "ready to be placed in the sidebar footer or status bar"
)]
pub fn view(s: &AppState, vcx: &mut ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let label = summary_label(s.live.enabled, &s.live.statuses);
    let hue = summary_hue(s.live.enabled, &s.live.statuses);
    let help = tooltip(s.live.enabled, &s.live.statuses);

    row()
        .key("live/indicator")
        .role("status")
        .label(format!("Live refresh: {label}"))
        .help(help)
        .h(22.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(k.radius.md)
        .child(status_dot(th.t, hue, false).a11y_hidden())
        .child(
            text(label)
                .font(k.ty.small_medium)
                .color(k.c.text_muted)
                .a11y_hidden(),
        )
}
