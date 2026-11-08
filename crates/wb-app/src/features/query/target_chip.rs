//! The editor's header (WB-025): the per-tab target chip (a `Combobox` over the inventory's
//! ClickHouse targets), the database `Select`, the route chip, and Run / Run all, or the fix that
//! replaces them when the target can't take queries.

use rune::{El, Tx, row, text};
use rune_kit::{
    Button, ButtonVariant, Combobox, ComboboxOption, ControlSize, Select, SelectAppearance,
};
use wb_core::{Engine, Status, TargetId};
use wb_query::transport::Route;

use super::conn::fetch_databases;
use super::editor::route_label;
use super::run::readiness;
use super::state::{DbList, Fix, Readiness, RunMode};
use crate::feature::ViewCtx;
use crate::features::env_tags::badge;
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::shell::TabId;
use crate::state::AppState;
use crate::theme;

/// The status word of the 02-ux vocabulary.
pub fn status_word(st: Status) -> &'static str {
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

/// The status dot's hue (02-ux status vocabulary).
fn status_hue(st: Status) -> (theme::StatusHue, bool) {
    use theme::StatusHue as H;
    match st {
        Status::Running => (H::Running, false),
        Status::Idle => (H::Transition, false),
        Status::Starting | Status::Stopping | Status::Awaking | Status::Provisioning => {
            (H::Transition, true)
        }
        Status::Stopped => (H::Stopped, false),
        Status::Failed | Status::Unreachable | Status::Degraded => (H::Failed, false),
        Status::Unknown => (H::Unknown, false),
    }
}

/// The header row.
pub fn header(s: &AppState, id: TabId, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let Some(tab) = s.query.tabs.get(&id) else {
        return row();
    };
    let mut bar = row()
        .key("query/header")
        .w_full()
        .h(40.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .child(target_combo(s, id, vcx));
    if tab.target.is_some() {
        bar = bar.child(database_select(s, id, vcx));
    }
    let ready = readiness(s, id);
    if let Readiness::Ready { route, wakes } = ready {
        bar = bar.child(route_chip(route, wakes, vcx));
    }
    bar = bar.child(rune::el().grow(1.0));
    bar.child(actions(s, id, &ready, vcx)).fill(k.c.page)
}

fn target_combo(s: &AppState, id: TabId, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let th = vcx.th;
    let current = s.query.tabs.get(&id).and_then(|t| t.target.clone());
    let mut options: Vec<ComboboxOption> = picker_targets(s, current.as_ref())
        .iter()
        .map(|t| {
            let mut o = ComboboxOption::new(t.id.key(), t.display_name.clone());
            let env = t.env.as_ref().map(|e| e.label().to_owned());
            o.detail = match env {
                Some(e) => format!("{e} · {}", status_word(t.status)),
                None => status_word(t.status).to_owned(),
            };
            o
        })
        .collect();
    if let Some(note) = org_note(s) {
        options.push(note);
    }
    let chosen = current.as_ref().and_then(|c| s.inventory.store.get(c));
    let mut trigger = row()
        .key("query/target-chip")
        .h(28.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(k.radius.md)
        .fill(k.c.layer_02)
        .border(1.0, k.c.border_muted);
    match chosen {
        Some(t) => {
            let (hue, pulse) = status_hue(t.status);
            trigger = trigger.child(theme::status_dot(th.t, hue, pulse)).child(
                text(t.display_name.clone())
                    .key("query/target-name")
                    .font(k.ty.small_medium)
                    .color(k.c.text_strong),
            );
            if let Some(b) = badge::env_badge(t.env.as_ref(), th) {
                trigger = trigger.child(b);
            }
            if let Some(org) = other_org(s, &t.id) {
                // A tab on another organization's service keeps working and says whose it is;
                // once its org has gone unrefreshed for 5 minutes, that its status may be old.
                let stale = s.inventory.unpolled_stale(t, s.cloud_services.now);
                let note = if stale {
                    format!("· {org} · not refreshed")
                } else {
                    format!("· {org}")
                };
                trigger = trigger.child(
                    text(note)
                        .key("query/target-org")
                        .font(k.ty.small)
                        .color(k.c.text_muted),
                );
            }
        }
        None => {
            let label = match &current {
                Some(_) => "Target not found",
                None => "Choose a target",
            };
            trigger = trigger.child(
                text(label)
                    .key("query/target-name")
                    .font(k.ty.small_medium)
                    .color(k.c.text_muted),
            );
        }
    }
    trigger = trigger.child(text("▾").font(k.ty.small).color(k.c.text_faint));
    let current_key = current.as_ref().map(TargetId::key);
    Combobox::new(
        "query/target",
        &s.query.target_combo,
        &options,
        |s: &mut AppState| &mut s.query.target_combo,
    )
    .label("Target")
    .current(current_key.as_deref())
    .search_placeholder("Search targets")
    .empty_message("No ClickHouse targets")
    .trigger(trigger)
    .on_choose(move |s: &mut AppState, key: &str, _tx: &mut Tx| {
        if let Some(t) = TargetId::from_key(key) {
            set_target(s, id, t);
        }
        s.query.target_combo.close();
    })
    .build(k, vcx.layer)
}

/// What the target picker lists: ClickHouse targets, the active organization's Cloud services
/// only (FU-21, D-18), plus the tab's own target whatever its organization; by name.
pub fn picker_targets<'a>(s: &'a AppState, current: Option<&TargetId>) -> Vec<&'a wb_core::Target> {
    let mut targets: Vec<_> = s
        .inventory
        .store
        .iter()
        .filter(|t| t.kind == Engine::ClickHouse)
        .filter(|t| s.inventory.in_active_scope(t) || current == Some(&t.id))
        .collect();
    targets.sort_by(|a, b| a.display_name.cmp(&b.display_name));
    targets
}

/// The picker's id for the org note (disabled: it only says where the list comes from).
pub const ORG_NOTE_ID: &str = "query/org-note";

/// "Org: <name> · change in the sidebar", the last (disabled) option while an org is active.
pub fn org_note(s: &AppState) -> Option<ComboboxOption> {
    let name = s.inventory.active_org_entry()?.name.clone();
    let mut o = ComboboxOption::new(ORG_NOTE_ID, format!("Org: {name}"));
    o.detail = "change in the sidebar".to_owned();
    o.disabled = true;
    Some(o)
}

/// The org name of a Cloud target outside the active organization.
pub fn other_org(s: &AppState, t: &TargetId) -> Option<String> {
    let (TargetId::CloudService { org, .. } | TargetId::CloudPostgres { org, .. }) = t else {
        return None;
    };
    if s.inventory.active_org() == Some(org.as_str()) {
        return None;
    }
    Some(
        s.inventory
            .orgs
            .iter()
            .find(|o| &o.id == org)
            .map_or_else(|| org.clone(), |o| o.name.clone()),
    )
}

/// Points the tab at `target`: ends its session and takes the target's last database.
pub fn set_target(s: &mut AppState, id: TabId, target: TargetId) {
    let db = s.query.last_db.get(&target).cloned();
    s.query.active_target = Some(target.clone());
    let t = s.query.tab_mut(id);
    if t.target.as_ref() == Some(&target) {
        return;
    }
    super::cancel::request(s, id);
    let t = s.query.tab_mut(id);
    t.target = Some(target);
    t.database = db;
    t.session = wb_query::session::Session::new();
    t.route = None;
    s.shell.generation += 1;
}

fn database_select(s: &AppState, id: TabId, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let tab = &s.query.tabs[&id];
    let current = tab.database.clone();
    let mut options: Vec<String> = match tab.target.as_ref().and_then(|t| s.query.databases.get(t))
    {
        Some(DbList::Ready(v)) => v.clone(),
        _ => Vec::new(),
    };
    if let Some(c) = &current
        && !options.contains(c)
    {
        options.insert(0, c.clone());
    }
    if options.is_empty() {
        options.push("default".to_owned());
    }
    Select::new("query/database", &options)
        .label("Database")
        .appearance(SelectAppearance::Inline)
        .current(Some(current.as_deref().unwrap_or("default")))
        .width(160.0)
        .open(s.query.db_open)
        .on_toggle(move |s: &mut AppState| {
            s.query.db_open ^= true;
            if s.query.db_open
                && let Some(t) = s.query.tabs.get(&id).and_then(|t| t.target.clone())
            {
                fetch_databases(s, &t);
            }
        })
        .on_close(|s: &mut AppState| s.query.db_open = false)
        .on_choose(move |s: &mut AppState, db: &str, _tx: &mut Tx| {
            s.query.db_open = false;
            let t = s.query.tab_mut(id);
            t.database = Some(db.to_owned());
            if let Some(target) = t.target.clone() {
                s.query.last_db.insert(target, db.to_owned());
            }
            s.shell.generation += 1;
        })
        .build(k, vcx.layer)
}

fn route_chip(route: Route, wakes: bool, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let label = route_label(route);
    let help = match (route, wakes) {
        (Route::QueryApi, _) => {
            "Via the Cloud Query API (no password for this service): no live progress, no \
             settings, and cancel may not stop the statement."
        }
        (Route::Http, true) => "Over HTTP. The service is idle: the first query wakes it.",
        (Route::Http, false) => "Over the ClickHouse HTTP interface.",
    };
    // Neutral for both routes: the route is a fact, not a status (amber is a transition);
    // the tooltip carries the Query API's limits.
    let (fg, bg) = (k.c.text_muted, k.c.layer_02);
    row()
        .key("query/route")
        .role("status")
        .label(label)
        .help(help)
        .h(20.0)
        .px(6.0)
        .center_y()
        .radius(4.0)
        .fill(bg)
        .child(text(label).font(k.ty.small_medium).color(fg).a11y_hidden())
}

/// The fix for a target that is not ready, if any.
pub fn fix_for(st: Status) -> Option<Fix> {
    match st {
        Status::Stopped | Status::Stopping => Some(Fix::StartServer),
        Status::Idle => Some(Fix::Wake),
        Status::Unknown | Status::Unreachable | Status::Failed | Status::Degraded => {
            Some(Fix::Refresh)
        }
        Status::Starting | Status::Awaking | Status::Provisioning | Status::Running => None,
    }
}

fn actions(s: &AppState, id: TabId, ready: &Readiness, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let running = s.query.tabs.get(&id).is_some_and(|t| t.running());
    // FU-07: the Query API can't send `{name:Type}` parameters.
    let blocked = super::run::params_need_direct(s, id);
    // On the guessed Query API route Run stays enabled (FU-07) and says what it needs (FU-16 8).
    let guessed = !blocked && params_on_guessed_api(s, id);
    let small = |b: Button| {
        let b = b.control_size(ControlSize::Small);
        if blocked {
            b.help(crate::features::history::params::NEEDS_DIRECT)
        } else if guessed {
            b.help(crate::features::history::params::NEEDS_DIRECT_GUESS)
        } else {
            b
        }
    };
    match ready {
        Readiness::Ready { .. } => row()
            .gap(6.0)
            .child(
                small(Button::new("▸ Run"))
                    .variant(ButtonVariant::Submit)
                    .shortcut("⌘↩")
                    .disabled(running || blocked)
                    .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                        super::run::start(s, id, RunMode::Current, tx);
                    })
                    .build(k)
                    .key("query/run"),
            )
            .child(
                small(Button::new("▸▸ Run all"))
                    .variant(ButtonVariant::Outline)
                    .shortcut("⇧⌘↩")
                    .disabled(running || blocked)
                    .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                        super::run::start(s, id, RunMode::All, tx);
                    })
                    .build(k)
                    .key("query/run-all"),
            ),
        Readiness::NotReady(st) => {
            let word = status_word(*st);
            let note = text(format!("Target is {word}"))
                .key("query/not-ready")
                .font(k.ty.small)
                .color(k.c.text_muted);
            let mut r = row().gap(8.0).center_y().child(note);
            match fix_for(*st) {
                Some(fix) => {
                    r = r.child(
                        small(Button::new(fix.label()))
                            .variant(ButtonVariant::Contrast)
                            .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                                run_fix(s, id, fix, tx)
                            })
                            .build(k)
                            .key("query/fix"),
                    )
                }
                None => {
                    r = r.child(
                        small(Button::new(format!("{}…", capitalised(word))))
                            .disabled(true)
                            .build(k)
                            .key("query/fix"),
                    )
                }
            }
            r
        }
        Readiness::Unsupported => text("Queries aren't supported on this target yet")
            .key("query/not-ready")
            .font(k.ty.small)
            .color(k.c.text_muted),
        Readiness::Missing => text("This target is no longer in the inventory")
            .key("query/not-ready")
            .font(k.ty.small)
            .color(k.c.text_muted),
        Readiness::NoTarget => text("Choose a target to run queries")
            .key("query/not-ready")
            .font(k.ty.small)
            .color(k.c.text_muted),
    }
}

fn capitalised(w: &str) -> String {
    let mut c = w.chars();
    c.next()
        .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
        .unwrap_or_default()
}

fn run_fix(s: &mut AppState, id: TabId, fix: Fix, tx: &mut Tx) {
    let Some(target) = s.query.tabs.get(&id).and_then(|t| t.target.clone()) else {
        return;
    };
    if let Some(hook) = s.query.on_fix {
        hook(s, &target, fix, tx);
        return;
    }
    let name = s
        .inventory
        .store
        .get(&target)
        .map_or_else(|| "the target".to_owned(), |t| t.display_name.clone());
    s.toasts.push(ToastSpec {
        key: "query-fix".into(),
        title: format!("{}: {name}", fix.label().trim_end_matches('…')),
        body: Some(format!(
            "Do this from {name}'s actions in the sidebar or the inspector; the query tab picks it up \
             when the inventory refreshes."
        )),
        kind: ToastKind::Info,
        action: None,
    });
}

/// Whether `tab` has `{name:Type}` parameters on the inventory's guessed Query API route, before
/// a resolve: Run stays enabled (a saved password resolves to HTTP, FU-07), but says why it may
/// fail, so the bar's note and the buttons agree (FU-16 item 8).
pub fn params_on_guessed_api(s: &AppState, tab: TabId) -> bool {
    let guessed = s.query.tabs.get(&tab).is_some_and(|t| t.route.is_none())
        && matches!(
            super::run::readiness(s, tab),
            Readiness::Ready {
                route: Route::QueryApi,
                ..
            }
        );
    guessed
        && s.history
            .params
            .get(&tab)
            .is_some_and(|p| !p.list.is_empty())
}
