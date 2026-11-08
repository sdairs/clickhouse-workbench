//! The filter bar (actor chips with one sub-chip per agent session, target picker, kind chips,
//! "Include failed", search) and the source health strip (each source's state: ok, not
//! available, error with its code, last fetched). Rows of chips wrap (`flex_wrap`).

use rune::{El, Tx, col, el, row, text};
use rune_kit::{Checkbox, Kit, Select, TextInput};
use wb_core::TargetId;
use wb_core::activity::{
    ActivityKind, ActorClass, HealthState, SessionId, SourceHealth, SourceKind, local_hm,
};

use super::key_part;
use crate::feature::ViewCtx;
use crate::state::AppState;
use crate::theme::{StatusHue, status_dot};

/// The target picker's "every target" option.
pub const ALL_TARGETS: &str = "All targets";

/// One toggle chip: a checkbox role, filled when on.
fn chip(
    k: &Kit,
    key: String,
    label: &str,
    on: bool,
    press: impl Fn(&mut AppState) + 'static,
) -> El {
    let mut c = row()
        .key(key)
        .role("checkbox")
        .label(label.to_owned())
        .checked(on)
        .h(24.0)
        .px(8.0)
        .center_y()
        .radius(k.radius.sm)
        .border(
            1.0,
            if on {
                k.c.border_strong
            } else {
                k.c.border_muted
            },
        )
        .on_press(press)
        .child(
            text(label.to_owned())
                .font(k.ty.small_medium)
                .color(if on { k.c.text_strong } else { k.c.text_muted })
                .a11y_hidden(),
        );
    if on {
        c = c.fill(k.c.layer_03);
    }
    k.interactive(c)
}

fn group_label(k: &Kit, t: &str) -> El {
    text(t.to_owned()).font(k.ty.small).color(k.c.text_faint)
}

/// Toggles actor class `a`.
pub fn toggle_actor(s: &mut AppState, a: ActorClass) {
    let set = &mut s.activity.filter.actors;
    if !set.remove(&a) {
        set.insert(a);
    }
    s.activity.version += 1;
}

pub fn toggle_kind(s: &mut AppState, k: ActivityKind) {
    let set = &mut s.activity.filter.kinds;
    if !set.remove(&k) {
        set.insert(k);
    }
    s.activity.version += 1;
}

pub fn toggle_session(s: &mut AppState, id: SessionId) {
    let set = &mut s.activity.filter.sessions;
    if !set.remove(&id) {
        set.insert(id);
    }
    s.activity.version += 1;
}

pub fn set_target(s: &mut AppState, t: Option<TargetId>) {
    s.activity.filter.target = t;
    s.activity.target_open = false;
    s.activity.version += 1;
}

/// The picker's options: "All targets", then every ClickHouse target the inventory or the
/// timeline knows, as "name · where".
pub fn target_options(s: &AppState) -> Vec<(String, Option<TargetId>)> {
    let mut v: Vec<(String, Option<TargetId>)> = vec![(ALL_TARGETS.to_owned(), None)];
    let mut seen = std::collections::BTreeSet::new();
    let mut push = |label: String, t: TargetId, v: &mut Vec<(String, Option<TargetId>)>| {
        if seen.insert(t.key()) {
            v.push((label, Some(t)));
        }
    };
    for t in s.inventory.store.iter() {
        let place = match &t.id {
            TargetId::LocalClickHouse { .. } | TargetId::LocalPostgres { .. } => "local",
            TargetId::CloudService { .. } | TargetId::CloudPostgres { .. } => "Cloud",
            TargetId::Remote { .. } => "remote",
        };
        push(
            format!("{} · {place}", t.display_name),
            t.id.clone(),
            &mut v,
        );
    }
    for e in s.activity.store.events() {
        if let Some(t) = &e.target
            && !seen_key(&v, t)
        {
            push(super::target_name(s, t), t.clone(), &mut v);
        }
    }
    v
}

fn seen_key(v: &[(String, Option<TargetId>)], t: &TargetId) -> bool {
    v.iter().any(|(_, x)| x.as_ref() == Some(t))
}

/// The filter bar. On a Service page (`target`), there is no target picker.
pub fn bar(s: &AppState, target: Option<&TargetId>, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let f = &s.activity.filter;
    let mut actors = row()
        .key("activity/filter/actors")
        .w_full()
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .child(group_label(k, "Actor"));
    for a in ActorClass::ALL {
        actors = actors.child(chip(
            k,
            format!("activity/filter/actor/{}", a.key()),
            a.label(),
            f.actors.contains(&a),
            move |s: &mut AppState| toggle_actor(s, a),
        ));
    }
    // One sub-chip per known agent session.
    let sessions: Vec<_> = s
        .activity
        .store
        .context()
        .sessions
        .iter()
        .filter(|x| !x.actor.is_empty())
        .cloned()
        .collect();
    if !sessions.is_empty() {
        // The label and its chips wrap as one group (FU-17), never "Session" alone at a line's
        // end.
        let mut group = row()
            .key("activity/filter/sessions")
            .gap(6.0)
            .center_y()
            .flex_wrap()
            .child(group_label(k, "Session"));
        for x in sessions {
            let id = x.session;
            group = group.child(chip(
                k,
                format!("activity/filter/session/{id}"),
                &super::session_text(s, &x),
                f.sessions.contains(&id),
                move |s: &mut AppState| toggle_session(s, id),
            ));
        }
        actors = actors.child(group);
    }
    let mut kinds = row()
        .key("activity/filter/kinds")
        .w_full()
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .child(group_label(k, "Kind"));
    for kind in ActivityKind::ALL {
        kinds = kinds.child(chip(
            k,
            format!("activity/filter/kind/{}", kind.key()),
            kind.label(),
            f.kinds.contains(&kind),
            move |s: &mut AppState| toggle_kind(s, kind),
        ));
    }
    kinds = kinds.child(
        Checkbox::new(f.include_failed)
            .label("Include failed")
            .on_toggle(|s: &mut AppState| {
                let on = !s.activity.filter.include_failed;
                super::set_include_failed(s, on);
            })
            .build(k)
            .key("activity/filter/failed"),
    );
    let mut tools = row().w_full().gap(8.0).center_y().flex_wrap();
    if target.is_none() {
        let options = target_options(s);
        let labels: Vec<String> = options.iter().map(|(l, _)| l.clone()).collect();
        let current = options
            .iter()
            .find(|(_, t)| t.as_ref() == f.target.as_ref())
            .map_or(ALL_TARGETS.to_owned(), |(l, _)| l.clone());
        tools = tools.child(
            Select::new("activity/filter/target", &labels)
                .label("Target")
                .current(Some(&current))
                .open(s.activity.target_open)
                .width(220.0)
                .on_toggle(|s: &mut AppState| s.activity.target_open = !s.activity.target_open)
                .on_close(|s: &mut AppState| s.activity.target_open = false)
                .on_choose(move |s: &mut AppState, v: &str, _: &mut Tx| {
                    let t = target_options(s)
                        .into_iter()
                        .find(|(l, _)| l == v)
                        .and_then(|(_, t)| t);
                    set_target(s, t);
                })
                .build(k, vcx.layer),
        );
    }
    let mut search = TextInput::new(&s.activity.search)
        .placeholder("Search summaries and SQL")
        .label("Search activity")
        .leading_icon(k.glyph.search);
    if !s.activity.search.text.is_empty() {
        search = search.clear_button();
    }
    tools = tools.child(
        search
            .width(Some(320.0))
            .on_edit(|s: &mut AppState| &mut s.activity.search)
            .build(k)
            .key("activity/search"),
    );
    col()
        .key("activity/filters")
        .w_full()
        .gap(6.0)
        .child(actors)
        .child(kinds)
        .child(tools)
}

/// What one source's chip says: its hue, the main text and a faint second part.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChipText {
    pub hue: StatusHue,
    /// "Command log", "DDL history unavailable on prod-eu: no access to system.query_log".
    pub main: String,
    /// "ok · 12:04", "retrying in 5 min", "paused until you sign in again".
    pub state: String,
}

/// The chip for one source (FU-17): an ok source is its label and "ok · 12:04"; a failed one
/// says why in WB-046's words ("DDL history unavailable on prod-eu: no access to
/// system.query_log"; Cloud names the permission the key needs), with the retry or paused
/// state as the faint second part. Codes stay in the tooltip.
pub fn state_text(h: &SourceHealth, offset: i32) -> ChipText {
    let at = h.last_fetched.map(|t| local_hm(t, offset));
    let chip = |hue, main: String, state: String| ChipText { hue, main, state };
    match &h.state {
        HealthState::Ok => chip(
            StatusHue::Running,
            h.label.clone(),
            match at {
                Some(t) => format!("ok · {t}"),
                None => "ok".to_owned(),
            },
        ),
        HealthState::Loading => chip(StatusHue::Transition, h.label.clone(), "reading…".into()),
        HealthState::NotAvailable(why) => chip(StatusHue::Unknown, h.label.clone(), why.clone()),
        HealthState::Skipped(why) => chip(StatusHue::Stopped, h.label.clone(), why.clone()),
        HealthState::Error { message, held, .. } => {
            let main = if h.kind == SourceKind::Cloud && *held {
                format!(
                    "Cloud activity unavailable: the key needs {}",
                    wb_core::activity::sources::cloud::PERMISSION
                )
            } else if message.trim().is_empty() {
                format!("{} unavailable", h.label)
            } else {
                message.lines().next().unwrap_or_default().to_owned()
            };
            let state = if *held {
                "paused until you sign in again"
            } else {
                "retrying in 5 min"
            };
            chip(StatusHue::Failed, main, state.to_owned())
        }
    }
}

/// Which sources a view shows: all (the tab), or the command log, the journal, the org's
/// Cloud activity and the target's DDL (a Service page).
fn relevant(h: &SourceHealth, target: Option<&TargetId>) -> bool {
    let Some(t) = target else {
        return true;
    };
    match t {
        TargetId::CloudService { org, .. } | TargetId::CloudPostgres { org, .. }
            if h.name.starts_with("cloud-") =>
        {
            h.name == wb_core::activity::sources::cloud::name(org)
        }
        _ if h.name.starts_with("ddl-") => h.name == wb_core::activity::sources::query_log::name(t),
        _ => !h.name.starts_with("cloud-"),
    }
}

/// The source health strip.
pub fn sources(s: &AppState, target: Option<&TargetId>, vcx: &mut ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let mut strip = row()
        .key("activity/sources")
        .role("list")
        .label("Sources")
        .w_full()
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .child(group_label(k, "Sources"));
    let mut all = s.activity.store.health();
    // The command log first, then the journal, Cloud, DDL.
    all.sort_by_key(|h| (h.kind, h.label.clone()));
    for h in all.into_iter().filter(|h| relevant(h, target)) {
        let ChipText { hue, main, state } = state_text(&h, s.activity.offset_secs);
        let mut c = row()
            .key(format!("activity/source/{}", key_part(&h.name)))
            .role("listitem")
            .label(format!("{main} · {state}"))
            .h(24.0)
            .px(8.0)
            .gap(6.0)
            .center_y()
            .radius(k.radius.sm)
            .fill(k.c.layer_01)
            .border(1.0, k.c.border_muted)
            .max_w(640.0)
            .child(status_dot(th.t, hue, hue == StatusHue::Transition))
            .child(
                text(main.clone())
                    .font(k.ty.small_medium)
                    .color(k.c.text_base)
                    .truncate()
                    .help_when_truncated(main)
                    .shrink()
                    .min_w(0.0)
                    .a11y_hidden(),
            )
            .child(
                text(state)
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .a11y_hidden(),
            );
        if let HealthState::Error { code, message, .. } = &h.state {
            c = c.help(format!("{message} ({code})"));
        }
        strip = strip.child(c);
    }
    strip.child(el().grow(1.0))
}
