//! The Fleet's "Recent activity" strip, read from the same store as the timeline (WB-046
//! replaces WB-023's command-log fallback at its mount point): the newest
//! [`crate::features::fleet::activity::SHOWN`] events, "12:04 · Agent · claude-code (claude ·
//! acme) · CREATE TABLE …", keyed `fleet/activity/<i>` as before. A command-log event opens its
//! record in the Command log dock, as the fallback did; any other opens it in the Activity tab.

use std::time::Duration;

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize};
use wb_core::activity::{ActivityEvent, ActivityFilter, Outcome, SourceRecord, local_hm};

use super::timeline::actor_text;
use super::{select, target_name};
use crate::feature::ViewCtx;
use crate::features::fleet::activity::SHOWN;
use crate::state::AppState;
use crate::theme::{self, StatusHue};

/// `("12:04", "You", "started test")`.
pub fn parts(s: &AppState, e: &ActivityEvent) -> (String, String, String) {
    let time = local_hm(e.at, s.activity.offset_secs);
    let mut summary = e.summary.clone();
    if let Some(t) = &e.target
        && (e.sql().is_some() || e.children.len() == 1)
    {
        summary = format!("{summary} on {}", target_name(s, t));
    }
    (time, actor_text(s, e), summary)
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
        .query(&ActivityFilter::default())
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
pub fn view(s: &AppState, vcx: &ViewCtx<'_>) -> Option<El> {
    let events = recent(s, SHOWN);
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
        if let Outcome::Failed { code } = &e.outcome {
            r = r
                .child(theme::status_dot(th.t, StatusHue::Failed, false))
                .child(
                    text(code.clone().unwrap_or_else(|| "failed".to_owned()))
                        .key("exit")
                        .font(k.ty.small)
                        .color(k.c.text_faint),
                );
        }
        let (id, record) = (e.id.clone(), record_id(s, e));
        r = r.on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
            open_event(s, id.clone(), record, tx);
        });
        list = list.child(k.interactive(r));
    }
    let footer = Button::new("Activity")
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
                    .w_full()
                    .padding(4.0)
                    .radius(k.radius.md)
                    .fill(k.c.layer_01)
                    .border(1.0, k.c.border_muted)
                    .child(list),
            ),
    )
}
