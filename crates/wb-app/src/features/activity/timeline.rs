//! The timeline (02-ux "Activity"): grouped by local day, newest first, each day one row of a
//! `virtual_rows` list (`activity/day/<yyyy-mm-dd>`) holding its sticky header and its events,
//! as Rune asks for sticky headers in virtual lists. Event rows are keyed by event id
//! (`activity/row/<id>`), so a live insert never moves the row at the top of the viewport:
//! virtual rows keep their first visible row, and the viewport is a `scroll_anchor`.
//!
//! Row: time, actor badge (an inferred one is an outline with "?" and the reason in a tooltip:
//! Rune has no dashed strokes at the pinned rev), target chip (not on a Service page, which is
//! one target's), one-line summary (prose from `wb_core::activity::summary`: a failure reads
//! "couldn't …: <reason>", so no raw code follows it), outcome glyph.
//! Children (DDL under a `local client` run) are indented under their parent.

use std::borrow::Cow;
use std::rc::Rc;

use rune::{El, GrowthSpec, ScrollSpec, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Spinner};
use wb_core::TargetId;
use wb_core::activity::{
    ActivityEvent, ActivityFilter, Actor, Confidence, EventId, HealthState, Outcome, day_title,
    local_day, local_hm,
};

use super::{key_part, now_ts, select, target_name};
use crate::feature::ViewCtx;
use crate::state::AppState;
use crate::theme::{StatusHue, Theme, status_dot};

/// Events one day lists at most (the rest are counted: narrow the filters to see them).
pub const DAY_CAP: usize = 500;
/// A row's height (the virtual list's estimate is per day).
pub const ROW_H: f32 = 30.0;

/// One day of the list.
#[derive(Clone, Debug, PartialEq)]
pub struct Day {
    /// `2026-11-06`.
    pub key: String,
    /// "Today · Friday 6 November".
    pub title: String,
    /// Top-level events, newest first.
    pub events: Vec<EventId>,
    /// Events past [`DAY_CAP`].
    pub more: usize,
}

/// The filter the tab applies: the chips plus the search field.
pub fn filter(s: &AppState, target: Option<&TargetId>) -> ActivityFilter {
    let mut f = s.activity.filter.clone();
    f.text = s.activity.search.text.clone();
    if let Some(t) = target {
        f.target = Some(t.clone());
    }
    f
}

/// The days for `f`.
pub fn days(s: &AppState, f: &ActivityFilter) -> Vec<Day> {
    let off = s.activity.offset_secs;
    let now = now_ts(s);
    let mut out: Vec<Day> = Vec::new();
    for e in s.activity.store.query(f) {
        let key = local_day(e.at, off);
        if out.last().is_none_or(|d| d.key != key) {
            out.push(Day {
                title: day_title(e.at, now, off),
                key,
                events: Vec::new(),
                more: 0,
            });
        }
        if let Some(d) = out.last_mut() {
            if d.events.len() < DAY_CAP {
                d.events.push(e.id.clone());
            } else {
                d.more += 1;
            }
        }
    }
    out
}

/// Re-derives the tab's days when the store, the filters, the offset or the day moved.
pub fn derive(s: &mut AppState) -> bool {
    let f = filter(s, None);
    let sig = (
        s.activity.store.revision(),
        f.clone(),
        s.activity.offset_secs,
        local_day(now_ts(s), s.activity.offset_secs),
    );
    if s.activity.derived.as_ref() == Some(&sig) {
        return false;
    }
    let days = days(s, &f);
    s.activity.derived = Some(sig);
    if days == s.activity.days {
        return false;
    }
    s.activity.days = days;
    true
}

/// The timeline, for every target (the tab) or one (the Service page).
pub fn view(s: &AppState, target: Option<&TargetId>, vcx: &mut ViewCtx<'_>) -> El {
    let th = *vcx.th;
    let k = th.kit;
    let mut page = col()
        .key("activity/view")
        .w_full()
        .h_full()
        .min_h(0.0)
        .padding(16.0)
        .gap(10.0);
    if target.is_none() {
        page = page.child(header(k));
    }
    page = page
        .child(super::filters::bar(s, target, vcx))
        .child(super::filters::sources(s, target, vcx));
    let days: Vec<Day> = match target {
        None => s.activity.days.clone(),
        Some(t) => days(s, &filter(s, Some(t))),
    };
    page.child(body(s, days, target.is_some(), th))
}

fn header(k: &Kit) -> El {
    row()
        .w_full()
        .center_y()
        .gap(8.0)
        .child(
            text("Activity")
                .font(k.ty.body_medium)
                .color(k.c.text_strong),
        )
        .child(
            text("What changed, and who did it")
                .font(k.ty.small)
                .color(k.c.text_muted),
        )
        .child(el().grow(1.0))
        .child(
            Button::new("Refresh")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .help("Read every source again now")
                .on_press(|s: &mut AppState| super::refresh(s))
                .build(k)
                .key("activity/refresh"),
        )
}

fn loading(s: &AppState) -> bool {
    s.activity
        .store
        .health()
        .iter()
        .any(|h| h.state == HealthState::Loading)
        || !s.activity.cloud_calls.is_empty()
}

fn body(s: &AppState, days: Vec<Day>, scoped: bool, th: Theme) -> El {
    let k = th.kit;
    if days.is_empty() {
        if s.activity.store.is_empty() && loading(s) {
            return col()
                .key("activity/loading")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .center()
                .gap(8.0)
                .child(Spinner::new().build(k))
                .child(
                    text("Reading activity…")
                        .font(k.ty.ui)
                        .color(k.c.text_muted),
                );
        }
        let filtered = !filter(s, None).is_empty() && !scoped || !s.activity.store.is_empty();
        if filtered {
            return crate::shell::empty_state(
                k,
                "activity/empty",
                "No matching activity",
                col().center().gap(8.0).child(crate::shell::empty_detail(
                    k,
                    "Change the filters or the search.",
                )),
            );
        }
        let days = s.activity.poller.days;
        let mut detail = col().center().gap(8.0).child(crate::shell::empty_detail(
            k,
            "Commands you, your agents and Cloud run, and schema changes on running servers, appear here.",
        ));
        if days < super::WIDE_DAYS {
            detail = detail.child(
                Button::new("Load 30 days")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut AppState| super::load_wide(s))
                    .build(k)
                    .key("activity/empty/load-30"),
            );
        }
        return crate::shell::empty_state(
            k,
            "activity/empty",
            &format!("Nothing changed in the last {days} days"),
            detail,
        );
    }
    let days = Rc::new(days);
    let keys = days.clone();
    let n = days.len();
    let version = (s.activity.store.revision(), s.activity.version, n);
    let list = col()
        .key("activity/list/days")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows_version(version)
        .virtual_rows(
            n,
            ROW_H * 6.0,
            move |_: &AppState, i| {
                Cow::Owned(format!(
                    "activity/day/{}",
                    keys.get(i).map_or("", |d| d.key.as_str())
                ))
            },
            move |s: &AppState, i| match days.get(i) {
                Some(d) => day_view(s, d, th, scoped),
                None => el(),
            },
        );
    col()
        .key("activity/list")
        .role("list")
        .label("Activity timeline")
        .w_full()
        .grow(1.0)
        // A Service page lays its tabs out at their content's height: give the list room there.
        .min_h(if scoped { 520.0 } else { 0.0 })
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_anchor()
        .scroll_edge_fade(16.0)
        .child(list)
}

fn day_view(s: &AppState, d: &Day, th: Theme, scoped: bool) -> El {
    let k = th.kit;
    let header = row()
        .key("header")
        .w_full()
        .h(28.0)
        .px(12.0)
        .center_y()
        .fill(k.c.layer_01)
        .sticky_top(0.0)
        .stuck_shadow(rune::Shadow {
            x: 0.0,
            y: 1.0,
            blur: 0.0,
            spread: 0.0,
            color: k.c.border_muted,
            inset: false,
        })
        .child(
            text(d.title.clone())
                .font(k.ty.small_medium)
                .color(k.c.text_muted),
        );
    let mut c = col()
        .key(format!("activity/day/{}", d.key))
        .role("group")
        .label(d.title.clone())
        .w_full()
        .pb(6.0)
        .child(header);
    for id in &d.events {
        let Some(e) = s.activity.store.get(id) else {
            continue;
        };
        c = c.child(event_row(s, e, 0, th, scoped));
        for child in s.activity.store.children(e) {
            c = c.child(event_row(s, child, 1, th, scoped));
        }
    }
    if d.more > 0 {
        c = c.child(
            text(format!(
                "{} more on this day: narrow the filters to see them",
                d.more
            ))
            .key("more")
            .font(k.ty.small)
            .color(k.c.text_faint)
            .px(12.0)
            .py(4.0),
        );
    }
    c
}

/// The outcome glyph: ✓ ok (green), ✕ failed (red), ◐ running, ○ cancelled, ? unknown.
pub fn outcome_hue(o: &Outcome) -> (StatusHue, &'static str) {
    match o {
        Outcome::Ok => (StatusHue::Running, "ok"),
        Outcome::Failed { .. } => (StatusHue::Failed, "failed"),
        Outcome::Running => (StatusHue::Transition, "running"),
        Outcome::Cancelled => (StatusHue::Stopped, "cancelled"),
        Outcome::Unknown => (StatusHue::Unknown, "unknown"),
    }
}

/// ✓ for a finished success (● means "running" in the status vocabulary), else the status glyph.
pub fn outcome_glyph(o: &Outcome, hue: StatusHue, th: Theme) -> El {
    match o {
        Outcome::Ok => text("✓")
            .key("outcome")
            .font(th.kit.ty.small_medium)
            .color(th.t.status(hue))
            .a11y_hidden(),
        _ => status_dot(th.t, hue, matches!(o, Outcome::Running)),
    }
}

/// The actor as the row and the inspector name it: an agent by its dock session as the sidebar
/// names it ("Claude Code · acme", FU-17), else by its profile ("Claude Code"); others by
/// their label ("You", "Cloud console · ana@…").
pub fn actor_text(s: &AppState, e: &ActivityEvent) -> String {
    let session = e.session.and_then(|id| {
        s.activity
            .store
            .context()
            .sessions
            .iter()
            .find(|x| x.session == id)
            .map(|x| super::session_text(s, x))
    });
    match (&e.actor, session) {
        (Actor::Agent { .. }, Some(l)) => l,
        (Actor::Agent { id, .. }, None) => super::agent_name(s, id),
        (Actor::Unknown { hint }, None) if !hint.is_empty() => {
            format!("{} · {hint}", e.actor.label())
        }
        _ => e.actor.label(),
    }
}

/// The actor badge: a tint when exact, an outline with "?" when inferred.
pub fn badge(s: &AppState, e: &ActivityEvent, th: Theme) -> El {
    let k = th.kit;
    let label = actor_text(s, e);
    let inferred = e.confidence == Confidence::Inferred;
    let mut b = row()
        .key("actor")
        .label(if inferred {
            format!("{label} (inferred)")
        } else {
            label.clone()
        })
        .h(20.0)
        .px(6.0)
        .gap(4.0)
        .center_y()
        .radius(4.0)
        .max_w(300.0)
        .child(
            text(label)
                .font(k.ty.small_medium)
                .color(k.c.text_base)
                .truncate()
                .shrink()
                .min_w(0.0)
                .a11y_hidden(),
        );
    if inferred {
        b = b
            .border(1.0, k.c.border_strong)
            .child(
                text("?")
                    .key("inferred")
                    .font(k.ty.small_medium)
                    .color(k.c.text_muted)
                    .a11y_hidden(),
            )
            .help(
                e.why
                    .clone()
                    .unwrap_or_else(|| "Inferred from timing, not recorded".to_owned()),
            );
    } else {
        b = b.fill(k.c.layer_03);
    }
    b
}

fn event_row(s: &AppState, e: &ActivityEvent, depth: u8, th: Theme, scoped: bool) -> El {
    let k = th.kit;
    let off = s.activity.offset_secs;
    let id = e.id.clone();
    let selected = s.activity.selected.as_deref() == Some(e.id.as_str());
    // A Service page is one target's: its chip would repeat on every row.
    let target = e
        .target
        .as_ref()
        .filter(|_| !scoped)
        .map(|t| target_name(s, t));
    let actor = actor_text(s, e);
    let (hue, word) = outcome_hue(&e.outcome);
    let time = local_hm(e.at, off);
    let label = [
        Some(time.clone()),
        Some(actor),
        target.clone(),
        Some(e.summary.clone()),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    let mut r = row()
        .key(format!("activity/row/{}", key_part(&e.id)))
        .role("listitem")
        .label(format!("{label} · {word}"))
        .w_full()
        .h(ROW_H)
        .pl(if depth == 0 { 12.0 } else { 64.0 })
        .pr(12.0)
        .gap(8.0)
        .center_y()
        .on_press(move |s: &mut AppState| select(s, Some(id.clone())));
    if selected {
        r = r.fill(k.c.layer_03);
    }
    if depth == 0 {
        r = r
            .child(
                text(time)
                    .font(k.ty.mono)
                    .color(k.c.text_faint)
                    .w(40.0)
                    .a11y_hidden(),
            )
            .child(badge(s, e, th));
        if let Some(t) = target {
            r = r.child(
                row()
                    .key("target")
                    .h(20.0)
                    .px(6.0)
                    .center_y()
                    .radius(4.0)
                    .border(1.0, k.c.border_muted)
                    .max_w(180.0)
                    .child(
                        text(t)
                            .font(k.ty.small)
                            .color(k.c.text_muted)
                            .truncate()
                            .a11y_hidden(),
                    ),
            );
        }
    } else {
        r = r.child(
            text("↳")
                .font(k.ty.mono)
                .color(k.c.text_faint)
                .a11y_hidden(),
        );
    }
    let summary = text(e.summary.clone())
        .key("summary")
        .font(k.ty.ui)
        .color(k.c.text_base)
        .truncate()
        .help_when_truncated(e.summary.clone())
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .a11y_hidden();
    r = r.child(summary);
    if !e.children.is_empty() {
        r = r.child(
            text(format!(
                "{} statement{}",
                e.children.len(),
                if e.children.len() == 1 { "" } else { "s" }
            ))
            .font(k.ty.small)
            .color(k.c.text_faint)
            .a11y_hidden(),
        );
    }
    r = r.child(outcome_glyph(&e.outcome, hue, th));
    k.interactive(r)
}
