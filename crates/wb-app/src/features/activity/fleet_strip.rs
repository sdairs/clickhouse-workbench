//! The Fleet's "Recent activity" strip, read from the same store as the timeline (WB-046
//! replaces WB-023's command-log fallback at its mount point): the newest
//! [`crate::features::fleet::activity::SHOWN`] events, failures included, "12:04 · Claude Code ·
//! acme · created analytics.events_hourly on default", keyed `fleet/activity/<i>` as before. A
//! summary that doesn't name its target gets " on <target>" (FU-17: every row names it the same
//! way); a failed row ends in ✕, an unknown one in the faint `?`.
//!
//! The card never runs past the main pane's bottom edge (FU-17): it lists the rows that fit
//! below the cards (at least [`MIN_ROWS`]), and "Show all" opens the timeline. A command-log
//! event opens its record in the Command log dock, as the fallback did; any other opens it in
//! the Activity tab.

use std::time::Duration;

use rune::{Cx, El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize};
use wb_core::activity::{ActivityEvent, ActivityFilter, Outcome, SourceRecord, local_hm};

use super::timeline::{actor_text, outcome_glyph, outcome_hue};
use super::{select, target_name};
use crate::feature::ViewCtx;
use crate::features::fleet::activity::SHOWN;
use crate::state::AppState;
use crate::theme::Theme;

/// The fewest rows the strip lists, however little room is left (the page scrolls past it).
pub const MIN_ROWS: usize = 3;
/// A row's height and the gap under it.
const ROW_H: f32 = 26.0;
const ROW_GAP: f32 = 1.0;
/// The Fleet page's bottom padding and the card's own padding and border.
const PAGE_PAD: f32 = 20.0;
const CARD_INSET: f32 = 4.0 * 2.0 + 1.0 * 2.0;

/// `("12:04", "You", "started test")`.
pub fn parts(s: &AppState, e: &ActivityEvent) -> (String, String, String) {
    let time = local_hm(e.at, s.activity.offset_secs);
    let mut summary = e.summary.clone();
    if let Some(t) = &e.target {
        let name = target_name(s, t);
        if !summary.split([' ', ':']).any(|w| w == name) {
            summary = format!("{summary} on {name}");
        }
    }
    (time, actor_text(s, e), summary)
}

/// A non-ok outcome's mark at a row's end: ✕ failed, `?` unknown, ◐ running, ○ cancelled.
pub fn outcome_mark(o: &Outcome, th: Theme) -> El {
    let (hue, word) = outcome_hue(o);
    row()
        .key("outcome")
        .role("image")
        .label(word)
        .size(14.0, 14.0)
        .center()
        .child(outcome_glyph(o, hue, th))
}

/// How many rows fit between the card's top and the main pane's bottom edge, from the last
/// frame's layout; [`SHOWN`] before the first.
pub fn rows_that_fit(cx: &Cx<AppState>) -> usize {
    let (Some(pane), Some(card)) = (cx.layout("fleet/tab"), cx.layout("fleet/activity-card"))
    else {
        return SHOWN;
    };
    let room = pane[1] + pane[3] - PAGE_PAD - card[1] - CARD_INSET + ROW_GAP;
    let fit = (room / (ROW_H + ROW_GAP)).floor().max(0.0) as usize;
    fit.clamp(MIN_ROWS, SHOWN)
}

/// "12:04 · You · started test".
pub fn line(s: &AppState, e: &ActivityEvent) -> String {
    let (time, who, summary) = parts(s, e);
    format!("{time} · {who} · {summary}")
}

/// The newest `n` top-level events.
pub fn recent(s: &AppState, n: usize) -> Vec<&ActivityEvent> {
    s.activity
        .store
        // Failures are what the strip is for: they show whatever the timeline's checkbox says.
        .query(&ActivityFilter {
            include_failed: true,
            ..ActivityFilter::default()
        })
        .into_iter()
        .take(n)
        .collect()
}

fn open_event(s: &mut AppState, id: String, record: Option<u64>, tx: &mut Tx) {
    match record {
        Some(r) => {
            crate::features::commandlog::open_dock(s);
            crate::features::commandlog::land(s);
            crate::features::commandlog::select(s, r);
        }
        None => {
            super::open(s);
            select(s, Some(id));
        }
    }
    tx.wake_after(Duration::ZERO);
}

/// The command log's own id for a command-log event (what the dock selects).
fn record_id(s: &AppState, e: &ActivityEvent) -> Option<u64> {
    let inv = e.sources.iter().find_map(|r| match r {
        SourceRecord::Command(c) => Some(c.invocation_id),
        _ => None,
    })?;
    s.commandlog
        .log
        .records()
        .iter()
        .rev()
        .find(|r| r.invocation_id == inv)
        .map(|r| r.id)
}

/// Whether the strip's lines changed since the last call (while the Fleet shows).
pub fn moved(s: &mut AppState) -> bool {
    if !crate::features::fleet::showing(s) {
        return false;
    }
    let lines: Vec<String> = recent(s, SHOWN).into_iter().map(|e| line(s, e)).collect();
    if lines == s.activity.strip {
        return false;
    }
    s.activity.strip = lines;
    true
}

/// The strip, or nothing when there is no activity yet.
pub fn view(s: &AppState, cx: &Cx<AppState>, vcx: &ViewCtx<'_>) -> Option<El> {
    let events = recent(s, rows_that_fit(cx));
    if events.is_empty() {
        return None;
    }
    let th = vcx.th;
    let k = th.kit;
    let mut list = col()
        .key("fleet/activity")
        .role("list")
        .label("Recent activity")
        .w_full()
        .gap(1.0);
    for (i, e) in events.iter().enumerate() {
        let l = line(s, e);
        let (time, who, summary) = parts(s, e);
        let mut r = row()
            .key(format!("fleet/activity/{i}"))
            .role("listitem")
            .label(l.clone())
            .w_full()
            .h(26.0)
            .px(8.0)
            .gap(6.0)
            .center_y()
            .radius(k.radius.md)
            .child(
                text(time)
                    .font(k.ty.mono)
                    .color(k.c.text_faint)
                    .a11y_hidden(),
            )
            .child(
                text(format!("· {who} ·"))
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .a11y_hidden(),
            )
            .child(
                text(summary.clone())
                    .font(k.ty.ui)
                    .color(k.c.text_base)
                    .truncate()
                    .help_when_truncated(summary)
                    .shrink()
                    .a11y_hidden(),
            );
        if e.outcome != Outcome::Ok {
            r = r.child(outcome_mark(&e.outcome, *th));
        }
        let (id, record) = (e.id.clone(), record_id(s, e));
        r = r.on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
            open_event(s, id.clone(), record, tx);
        });
        list = list.child(k.interactive(r));
    }
    let footer = Button::new("Show all")
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .help("Open the activity timeline")
        .on_press(|s: &mut AppState| {
            super::open(s);
        })
        .build(k)
        .key("fleet/activity/all");
    Some(
        col()
            .w_full()
            .gap(6.0)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .child(crate::features::fleet::heading(vcx, "Recent activity"))
                    .child(rune::el().grow(1.0))
                    .child(footer),
            )
            .child(
                col()
                    .key("fleet/activity-card")
                    .w_full()
                    .padding(4.0)
                    .radius(k.radius.md)
                    .fill(k.c.layer_01)
                    .border(1.0, k.c.border_muted)
                    .child(list),
            ),
    )
}
