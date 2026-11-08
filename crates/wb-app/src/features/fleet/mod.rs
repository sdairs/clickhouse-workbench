//! `fleet` (WB-023): the home view. One card per location (open projects, "all projects",
//! Cloud orgs, Remote groups) with a row per target ([`cards`], [`rows`]), an attention strip from exact
//! rules ([`attention`]), recent lifecycle activity ([`activity`]), filters ([`filters`]) and
//! empty states that teach the command behind each first step ([`empty`]).
//!
//! - It reads the inventory, the job runner, WB-016's auth state, WB-022's tags and the command
//!   log, and starts no chctl call of its own except "Refresh all", which asks WB-006's
//!   scheduler (and WB-021's probes) to refresh every source now.
//! - The Fleet is the main pane's home: with no tab open the shell shows it ([`home`]), so a
//!   fresh workspace opens on it. `fleet.open` (⇧⌘H) opens it as a tab (kind `fleet`,
//!   singleton).
//! - Filters persist in `workspace.json`'s `extra.fleet`; dismissals, expanded cards and the
//!   activity cache are session-only.
//!
//! Keys: `fleet/tab`, `fleet/filter/location`, `fleet/filter/env`, `fleet/search`,
//! `fleet/refresh-all`, `fleet/card/<card-id>` (`…/row/<target key>`, `…/empty`, `…/action`,
//! `…/more`, `…/loading`, `…/stale`), `fleet/attention` (`fleet/attention/<item-key>`,
//! `…/dismiss`, `…/action`, `fleet/attention/more`), `fleet/activity` (`fleet/activity/<i>`),
//! `fleet/empty`, `fleet/empty/filtered`. Card ids: `local-<project-id>`, `local-global`,
//! `cloud-<org-id>` (`cloud` while signed out or loading), `remote-<group>` (`remotes` with
//! none registered).

pub mod activity;
pub mod attention;
pub mod attention_view;
pub mod cards;
pub mod empty;
pub mod filters;
pub mod rows;
pub mod scenes;
pub mod summarize;

use std::collections::BTreeSet;
use std::time::{Duration, SystemTime};

use rune::{Cx, El, ScrollSpec, TextCase, TextEdit, Tx, col, row, text};
use wb_core::{RefreshKind, Scope, Status};

use crate::action::Action;
use crate::feature::{CloseVerdict, Feature, TabSpec, TabTitle, ViewCtx};
use crate::shell::TabId;
use crate::state::AppState;

pub use filters::Filters;

pub const FEATURE_ID: &str = "fleet";
/// The tab kind.
pub const KIND: &str = "fleet";

pub static FEATURE: Feature = Feature {
    id: FEATURE_ID,
    tabs: &[TabSpec {
        kind: KIND,
        singleton: true,
        title,
        view,
        save,
        restore,
        close,
    }],
    poll: Some(poll),
    ..Feature::NONE
};

/// `fleet.open` (⇧⌘H): the Fleet tab, opened or re-activated.
pub static OPEN: Action = Action {
    id: "fleet.open",
    title: "Open Fleet",
    section: "View",
    keywords: &["home", "dashboard", "overview", "status", "fleet"],
    shortcut: Some("shift+cmd+h"),
    run: |s, _| {
        open(s);
    },
    ..Action::BASE
};

/// `AppState::fleet`.
#[derive(Default)]
pub struct State {
    pub filters: Filters,
    /// The Search field (its text is `filters.search`).
    pub search: TextEdit,
    /// Which filter select is open: `location` or `env`.
    pub open_select: Option<&'static str>,
    /// Dismissed attention items, held until their condition clears.
    pub dismissed: attention::Dismissals,
    /// The strip shows every item, not the first five.
    pub attention_all: bool,
    /// Cards showing every row.
    pub expanded: BTreeSet<String>,
    /// The newest recent-activity lines, landed by `poll`.
    pub activity: Vec<activity::ActivityLine>,
    pub(crate) seen_log: Option<(u64, u64, Vec<u64>)>,
    /// App time of the last `poll`.
    pub now: f64,
    /// What the last poll saw: the attention items' keys and texts.
    seen_attention: Vec<(String, String)>,
}

/// Opens (or re-activates) the Fleet tab.
pub fn open(s: &mut AppState) -> TabId {
    let id = s.shell.tabs.open(KIND);
    s.shell.sync();
    id
}

/// The wall clock the Fleet reads: WB-021's (fixed in scenes), else now.
pub fn wall_now(s: &AppState) -> SystemTime {
    crate::features::remotes::now(s)
}

/// The 02-ux state word ("running", "awaking").
pub fn state_word(st: Status) -> &'static str {
    match st {
        Status::Running => "running",
        Status::Stopped => "stopped",
        Status::Starting => "starting",
        Status::Stopping => "stopping",
        Status::Idle => "idle",
        Status::Awaking => "awaking",
        Status::Provisioning => "provisioning",
        Status::Degraded => "degraded",
        Status::Failed => "failed",
        Status::Unknown => "unknown",
        Status::Unreachable => "unreachable",
    }
}

/// "Refresh all": every watched source now, and every remote probe.
pub fn refresh_all(s: &mut AppState) {
    for k in s.inventory.scheduler.kinds() {
        s.inventory.scheduler.refresh_now(&k);
    }
    let ids: Vec<_> = s.remotes.registry.iter().map(|r| r.id).collect();
    for id in ids {
        crate::features::remotes::retry(s, id);
    }
}

/// Refreshes the source behind `scope` now (an attention item's Retry).
pub fn refresh_scope(s: &mut AppState, scope: &Scope) {
    let kind = match scope {
        Scope::LocalProject { project, .. } => RefreshKind::LocalProject(project.clone()),
        Scope::LocalGlobal => RefreshKind::LocalGlobal,
        Scope::CloudOrg(org) if org.is_empty() => RefreshKind::CloudOrgs,
        Scope::CloudOrg(org) | Scope::CloudService { org, .. } => {
            RefreshKind::CloudServices { org: org.clone() }
        }
        Scope::CloudPostgresOrg(org) | Scope::CloudPostgres { org, .. } => {
            RefreshKind::CloudPostgres { org: org.clone() }
        }
        Scope::Remote(id) => {
            crate::features::remotes::retry(s, *id);
            return;
        }
    };
    s.inventory.scheduler.refresh_now(&kind);
}

/// A section heading in the pane-title style (02-ux: "ATTENTION").
pub fn heading(vcx: &ViewCtx<'_>, title: &str) -> El {
    let k = vcx.th.kit;
    text(title.to_owned())
        .role("heading")
        .text_case(TextCase::Uppercase)
        .font(k.ty.text_xsmall_medium)
        .color(k.c.text_muted)
        .px(4.0)
}

/// Lands recent activity, forgets dismissals whose condition cleared, and asks for a frame when
/// the strip's items changed (an age ticking over, a job ending). The strip's ages tick on a
/// 30 s wake while anything is shown.
fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    s.fleet.now = now;
    if !showing(s) {
        return false;
    }
    let mut changed = activity::land(s);
    let (items, keys) = attention::current(s);
    changed |= attention::prune(&mut s.fleet.dismissed, &keys);
    let seen: Vec<(String, String)> = items
        .iter()
        .map(|i| (i.key.clone(), i.text.clone()))
        .collect();
    if seen != s.fleet.seen_attention {
        s.fleet.seen_attention = seen;
        changed = true;
    }
    if !items.is_empty() {
        tx.wake_after(Duration::from_secs(30));
    }
    changed
}

/// Whether the Fleet is on screen: its tab is active, or no tab is open (the home).
pub fn showing(s: &AppState) -> bool {
    let tabs = &s.shell.tabs;
    match tabs.active().and_then(|id| tabs.get(id)) {
        Some(t) => t.kind == KIND,
        None => true,
    }
}

fn title(_: &AppState, _: TabId) -> TabTitle {
    TabTitle::new("Fleet")
}

fn save(_: &AppState, _: TabId) -> Option<serde_json::Value> {
    Some(serde_json::json!({}))
}

fn restore(_: &mut AppState, _: TabId, _: &serde_json::Value) -> bool {
    true
}

fn close(_: &mut AppState, _: TabId) -> CloseVerdict {
    CloseVerdict::Close
}

fn view(s: &AppState, _: TabId, cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) -> El {
    page(s, cx, vcx)
}

/// The main pane's home (the shell's empty-pane seam): the Fleet page.
pub fn home(s: &AppState, cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) -> El {
    page(s, cx, vcx)
}

/// Whether there is no target to filter or refresh: no project, no Cloud inventory, no remotes.
fn nothing_to_list(s: &AppState) -> bool {
    s.projects.projects.is_empty()
        && s.remotes.registry.iter().next().is_none()
        && s.inventory.store.is_empty()
}

/// Whether nothing is set up anywhere: [`nothing_to_list`] and Cloud signed out. A failed Cloud
/// check is not first run: the cards show the Local "No project open" card and the Cloud card
/// titled with the failure, so the failure stays visible (FU-11 item 4).
fn first_run(s: &AppState) -> bool {
    nothing_to_list(s) && s.cloud_auth.needs_sign_in()
}

/// The card width that fills `avail` with as many columns of at least [`cards::MIN_W`] as fit.
pub fn card_width(avail: f32) -> f32 {
    let avail = avail.max(cards::MIN_W);
    let cols = ((avail + cards::GAP) / (cards::MIN_W + cards::GAP))
        .floor()
        .max(1.0);
    ((avail - cards::GAP * (cols - 1.0)) / cols).floor()
}

fn grid(s: &AppState, cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) -> El {
    let f = &s.fleet.filters;
    let tags = &s.env_tags.tags;
    let mut all = cards::build(s);
    for c in &mut all {
        let place = c.place().to_owned();
        c.shown = c
            .all
            .iter()
            .copied()
            .filter(|t| f.matches(t, &place, tags))
            .collect();
    }
    let visible: Vec<&cards::Card<'_>> = all
        .iter()
        .filter(|c| f.shows_location(c.location()))
        .filter(|c| !f.narrows_rows() || !c.shown.is_empty())
        .collect();
    if visible.is_empty() {
        return empty::filtered_none(vcx);
    }
    let avail = cx.layout("fleet/cards").map_or(1100.0, |r| r[2]);
    let w = card_width(avail);
    let mut g = row()
        .key("fleet/cards")
        .w_full()
        .flex_wrap()
        .gap(cards::GAP)
        .items_start();
    for c in visible {
        g = g.child(cards::view(s, c, w, vcx));
    }
    g
}

/// The page: header and filters, the attention strip, the cards, recent activity.
pub fn page(s: &AppState, cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let clear = s.fleet.filters.is_clear();
    let nothing = first_run(s) && clear;
    let no_targets = nothing_to_list(s) && clear;
    let mut header = row()
        .key("fleet/header")
        .w_full()
        .gap(12.0)
        .center_y()
        .flex_wrap()
        .child(
            text("Fleet")
                .role("heading")
                .font(k.ty.body_medium)
                .color(k.c.text_strong),
        );
    // Nothing to filter or refresh: no filters and no "Refresh all" (FU-11).
    if !no_targets {
        header = header.child(filters::bar(s, vcx));
    }
    let mut body = col().w_full().padding(20.0).gap(20.0).child(header);
    if nothing {
        body = body.child(empty::first_run(vcx));
    } else {
        let (items, _) = attention::current(s);
        if let Some(strip) = attention::view(s, &items, vcx) {
            body = body.child(strip);
        }
        body = body.child(grid(s, cx, vcx));
        if let Some(a) = crate::features::activity::fleet_strip::view(s, cx, vcx)
            .or_else(|| activity::view(s, vcx))
        {
            body = body.child(a);
        }
    }
    col()
        .key("fleet/tab")
        .w_full()
        .h_full()
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(body)
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_fu17;
#[cfg(test)]
mod tests_runtime;
