//! The Service page (`TabSpec { kind: "service" }`): one tab per Cloud service, its header
//! (name, env badge, status pill, the actions other features register, refresh), the page tabs
//! from [`PAGE_TABS`], and its own `cloud service get` poll while the Overview is visible.
//!
//! - [`HEADER_ACTIONS`] lists WB-009 action ids shown in the header when their `enabled` passes
//!   (append-only; WB-019 adds Start/Stop/Wake/Scale).
//! - [`PAGE_TABS`] is the page-tab registry (append-only): this issue registers Overview; WB-020,
//!   WB-029, WB-035, WB-037, WB-039 and WB-046 add theirs.
//! - Polling: `service get` every 5 s in a transitional state, else every 30 s, while the page's
//!   Overview is the active tab. Each answer goes through `map::cloud_service_get` with
//!   `Scope::CloudService { org, id }`. `resource_not_found` (or a `terminated` state) removes
//!   the target and the page says "This service no longer exists". A running job on the same
//!   target suppresses the page's own poll (WB-010 applies its `get` results to the inventory).
//! - Like WB-006's lanes, the poll stops while the window is hidden or Cloud refresh is paused
//!   (exit 4), and runs at once when either ends. A failed `get` doubles the interval per
//!   consecutive failure, up to the Cadence's Cloud backoff cap; a good one resets it.

use std::time::Duration;

use rune::{Cx, El, ScrollSpec, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, ControlSize, SegmentedControl};
use serde_json::Value;
use wb_chctl::models::cloud_services::Service;
use wb_chctl::{ChctlError, Invocation, Output};
use wb_core::{Scope, Target, TargetId, Update, map};

use crate::feature::{CloseVerdict, TabTitle, ViewCtx};
use crate::features::cloud_auth::status::{Backend, Call};
use crate::features::env_tags::badge;
use crate::shell::TabId;
use crate::state::AppState;
use crate::theme;

use super::{overview, rows};

pub const KIND: &str = "service";
/// The poll interval while a service is transitional, and otherwise.
pub const FAST_POLL: f64 = 5.0;
pub const SLOW_POLL: f64 = 30.0;
/// chctl's code for a service that doesn't exist.
pub const NOT_FOUND: &str = "resource_not_found";

/// Actions shown in the header for the page's target (WB-009 ids; append-only).
pub static HEADER_ACTIONS: &[&str] = &["cloud.start", "cloud.wake", "cloud.stop", "cloud.scale"];

/// One tab inside the Service page.
pub struct ServicePageTab {
    pub id: &'static str,
    pub title: &'static str,
    /// Whether the tab applies to this target (ClickHouse services, Postgres, …).
    pub applies: fn(&TargetId) -> bool,
    pub view: fn(&AppState, TabId, &mut ViewCtx<'_>) -> El,
    /// Whether the page polls `service get` while this tab is showing.
    pub polls: bool,
}

/// The page-tab registry (append-only).
pub static PAGE_TABS: &[&ServicePageTab] = &[
    &overview::TAB,
    &crate::features::cloud_postgres::page::TAB,
    &crate::features::connections::PAGE_TAB,
    &crate::features::activity::PAGE_TAB,
];

/// One open Service page.
pub struct Page {
    pub target: TargetId,
    /// The page tab showing (a [`ServicePageTab::id`]).
    pub tab: &'static str,
    /// The last good `service get`, decoded and raw.
    pub service: Option<Service>,
    pub raw: Option<Value>,
    /// The name to show once the target has gone.
    pub name: String,
    pub gone: bool,
    /// The last failed poll: `(code, message)`.
    pub error: Option<(String, String)>,
    pub last_poll: Option<f64>,
    pub last_ok: Option<f64>,
    pub call: Option<Call>,
    pub raw_open: bool,
    /// Consecutive failed polls (not `resource_not_found`), for the backoff.
    pub failures: u32,
    /// The poll was held (hidden window, Cloud paused); it runs at once when released.
    pub held: bool,
}

impl Page {
    pub fn new(target: TargetId) -> Self {
        Self {
            target,
            tab: PAGE_TABS.first().map_or("overview", |t| t.id),
            service: None,
            raw: None,
            name: String::new(),
            gone: false,
            error: None,
            last_poll: None,
            last_ok: None,
            call: None,
            raw_open: false,
            failures: 0,
            held: false,
        }
    }

    /// The Cloud `state` the page knows best: its own last `get`, else the inventory's.
    pub fn state<'a>(&'a self, t: Option<&'a Target>) -> Option<&'a str> {
        self.service
            .as_ref()
            .map(|s| s.state.as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| t.and_then(|t| t.facts.cloud_state.as_deref()))
    }
}

/// How long until the next `service get` for a service in `state`.
pub fn poll_interval(state: Option<&str>) -> f64 {
    match state {
        Some(st) if rows::TRANSITIONAL.contains(&st) => FAST_POLL,
        _ => SLOW_POLL,
    }
}

/// `base` doubled per consecutive failure, capped at `cap` (never below `base`).
pub fn backoff_interval(base: f64, failures: u32, cap: f64) -> f64 {
    let doubled = base * 2f64.powi(i32::try_from(failures.min(16)).unwrap_or(16));
    doubled.min(cap.max(base))
}

/// The page's next poll interval: [`poll_interval`] with its failure backoff.
fn page_interval(s: &AppState, p: &Page) -> f64 {
    backoff_interval(
        poll_interval(p.state(s.inventory.store.get(&p.target))),
        p.failures,
        s.inventory.scheduler.cadence().cloud_backoff_cap,
    )
}

/// `cloud service get <id> --org-id <org> --json`.
pub fn get_args(org: &str, id: &str) -> Vec<String> {
    ["cloud", "service", "get", id, "--org-id", org, "--json"]
        .map(str::to_owned)
        .to_vec()
}

/// The `get` command as the page shows it.
pub fn get_command(org: &str, id: &str) -> String {
    format!("clickhousectl {}", get_args(org, id).join(" "))
}

/// Opens `id`'s Service page, or re-focuses it.
pub fn open(s: &mut AppState, id: &TargetId) -> TabId {
    if let Some((tab, _)) = s
        .cloud_services
        .pages
        .iter()
        .find(|(tab, p)| &p.target == id && s.shell.tabs.contains(**tab))
    {
        let tab = *tab;
        s.shell.tabs.activate(tab);
        return tab;
    }
    let tab = s.shell.tabs.open_as(KIND, false);
    let mut page = Page::new(id.clone());
    page.name = s
        .inventory
        .store
        .get(id)
        .map(|t| t.display_name.clone())
        .unwrap_or_default();
    s.cloud_services.pages.insert(tab, page);
    s.cloud_services.changed();
    tab
}

pub fn title(s: &AppState, tab: TabId) -> TabTitle {
    let Some(p) = s.cloud_services.pages.get(&tab) else {
        return TabTitle::new("Service");
    };
    let t = s.inventory.store.get(&p.target);
    let name = t
        .map(|t| t.display_name.clone())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| p.name.clone());
    TabTitle {
        tag: t
            .and_then(|t| t.env.as_ref())
            .map(|e| (badge::hue(e), e.label().to_owned())),
        busy: !p.gone && poll_interval(p.state(t)) == FAST_POLL,
        ..TabTitle::new(if name.is_empty() { "Service" } else { &name })
    }
}

pub fn save(s: &AppState, tab: TabId) -> Option<Value> {
    let p = s.cloud_services.pages.get(&tab)?;
    Some(serde_json::json!({ "target": p.target.key(), "tab": p.tab }))
}

pub fn restore(s: &mut AppState, tab: TabId, v: &Value) -> bool {
    let Some(id) = v["target"].as_str().and_then(TargetId::from_key) else {
        return false;
    };
    if !matches!(
        id,
        TargetId::CloudService { .. } | TargetId::CloudPostgres { .. }
    ) {
        return false;
    }
    let mut page = Page::new(id);
    if let Some(t) = PAGE_TABS.iter().find(|t| Some(t.id) == v["tab"].as_str()) {
        page.tab = t.id;
    }
    s.cloud_services.pages.insert(tab, page);
    true
}

pub fn close(s: &mut AppState, tab: TabId) -> CloseVerdict {
    s.cloud_services.pages.remove(&tab);
    CloseVerdict::Close
}

/// How the page runs `service get`: inline on the fake (headless, scenes, tests), else on the
/// worker runtime through WB-016's `aware_chctl()`, so an exit 4 reaches the auth feature.
fn backend(s: &AppState) -> Option<Backend> {
    let sv = &s.services;
    if let (Some(rt), Some(chctl)) = (
        sv.runtime_handle(),
        crate::features::cloud_auth::aware_chctl(s),
    ) {
        return Some(Backend::Tokio {
            rt,
            chctl,
            bin: None,
            wake: crate::services::wake(sv),
            sink: crate::services::sink(s),
        });
    }
    sv.fake().map(|f| Backend::Inline(f.clone()))
}

/// Whether a running job acts on `key` (it polls the service itself).
fn job_polls(s: &AppState, key: &str) -> bool {
    s.jobs
        .runner
        .jobs()
        .any(|j| !j.state.is_finished() && j.spec.target.as_deref() == Some(key))
}

/// Issues and lands the visible page's `service get`. True when the page or store changed.
pub fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    // Pages whose tab closed without asking (a confirmed close) are dropped.
    let open: Vec<TabId> = s.cloud_services.pages.keys().copied().collect();
    for tab in open {
        if !s.shell.tabs.contains(tab) {
            s.cloud_services.pages.remove(&tab);
        }
    }
    let mut changed = land(s, now);
    let Some(tab) = s.shell.tabs.active() else {
        return changed;
    };
    let Some(p) = s.cloud_services.pages.get(&tab) else {
        return changed;
    };
    let polls = PAGE_TABS.iter().any(|t| t.id == p.tab && t.polls);
    let TargetId::CloudService { org, id } = p.target.clone() else {
        return changed;
    };
    if !polls || p.gone || p.call.is_some() || job_polls(s, &p.target.key()) {
        return changed;
    }
    let sched = &s.inventory.scheduler;
    // Hidden, unfocused past a minute (FU-21) or paused by an exit 4.
    if sched.background_paused() || sched.cloud_paused() {
        // No wake: the visibility change or `resume_cloud` brings the next poll.
        if let Some(p) = s.cloud_services.pages.get_mut(&tab) {
            p.held = true;
        }
        return changed;
    }
    if p.held
        && let Some(p) = s.cloud_services.pages.get_mut(&tab)
    {
        p.held = false;
        p.last_poll = None;
    }
    let Some(p) = s.cloud_services.pages.get(&tab) else {
        return changed;
    };
    let interval = page_interval(s, p);
    let due = p.last_poll.map_or(now, |t| t + interval);
    if due > now {
        tx.wake_after(Duration::from_secs_f64(due - now));
        return changed;
    }
    let Some(b) = backend(s) else {
        return changed;
    };
    let inline = matches!(b, Backend::Inline(_));
    let mut inv = Invocation::new(get_args(&org, &id))
        .label("Refresh service")
        .target(p.target.key());
    if let Some(d) = crate::features::cloud_auth::cloud_cwd(s) {
        inv = inv.cwd(d);
    }
    let call = b.run(inv);
    if let Some(p) = s.cloud_services.pages.get_mut(&tab) {
        p.call = Some(call);
        p.last_poll = Some(now);
    }
    if inline {
        changed |= land(s, now);
        // The next poll's wake.
        if let Some(p) = s.cloud_services.pages.get(&tab)
            && !p.gone
        {
            let interval = page_interval(s, p);
            tx.wake_after(Duration::from_secs_f64(interval));
        }
    }
    changed
}

/// Lands every page's finished `get`.
fn land(s: &mut AppState, now: f64) -> bool {
    let mut done: Vec<(TabId, TargetId, Result<Output, ChctlError>)> = Vec::new();
    for (tab, p) in s.cloud_services.pages.iter_mut() {
        if let Some(call) = p.call.as_mut()
            && let Some(r) = call.take()
        {
            p.call = None;
            done.push((*tab, p.target.clone(), r));
        }
    }
    let inline = s.services.runtime_handle().is_none();
    let changed = !done.is_empty();
    for (tab, target, r) in done {
        let TargetId::CloudService { org, id } = &target else {
            continue;
        };
        let scope = Scope::CloudService {
            org: org.clone(),
            id: id.clone(),
        };
        let outcome = r.and_then(|out| {
            let svc: Service = wb_chctl::decode(&out.stdout)?;
            let raw = serde_json::from_str::<Value>(&out.stdout).ok();
            Ok((svc, raw))
        });
        let mut gone = false;
        let mut error = None;
        let mut got = None;
        match outcome {
            Ok((svc, raw)) => {
                let targets: Vec<Target> =
                    map::cloud_service_get(org, &svc, now).into_iter().collect();
                gone = targets.is_empty();
                s.inventory.store.apply(Update {
                    scope,
                    targets,
                    at: now,
                });
                got = Some((svc, raw));
            }
            Err(e) if e.code() == Some(NOT_FOUND) => {
                gone = true;
                s.inventory.store.apply(Update {
                    scope,
                    targets: Vec::new(),
                    at: now,
                });
            }
            Err(e) => {
                if inline && let ChctlError::AuthRequired { message, .. } = &e {
                    crate::features::cloud_auth::on_auth_required(s, false, message.clone());
                }
                error = Some((wb_core::inventory::error_code(&e), e.to_string()));
            }
        }
        if let Some(p) = s.cloud_services.pages.get_mut(&tab) {
            if let Some((svc, raw)) = got {
                if !svc.name.is_empty() {
                    p.name.clone_from(&svc.name);
                }
                p.service = Some(svc);
                p.raw = raw;
                p.last_ok = Some(now);
                p.error = None;
                p.failures = 0;
            } else {
                if error.is_some() {
                    p.failures = p.failures.saturating_add(1);
                }
                p.error = error;
            }
            p.gone |= gone;
        }
    }
    if changed {
        s.cloud_services.changed();
    }
    changed
}

/// Polls again now (the header's refresh).
pub fn refresh(s: &mut AppState, tab: TabId, tx: &mut Tx) {
    if let Some(p) = s.cloud_services.pages.get_mut(&tab) {
        p.last_poll = None;
        s.cloud_services.changed();
    }
    tx.wake_after(Duration::ZERO);
}

/// The page key: `cloud_services/page/<target key>`.
pub fn page_key(id: &TargetId) -> String {
    format!("cloud_services/page/{}", id.key())
}

pub fn view(s: &AppState, tab: TabId, _cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let Some(p) = s.cloud_services.pages.get(&tab) else {
        return text("This tab has no service")
            .font(k.ty.ui)
            .color(k.c.text_muted);
    };
    let target = s.inventory.store.get(&p.target);
    let mut body = col()
        .w_full()
        .padding(20.0)
        .gap(16.0)
        .child(header(s, tab, p, target, vcx));
    if p.gone {
        body = body.child(gone(tab, vcx));
    } else {
        let tabs: Vec<&&ServicePageTab> = PAGE_TABS
            .iter()
            .filter(|t| (t.applies)(&p.target))
            .collect();
        if tabs.len() > 1 {
            let labels: Vec<&str> = tabs.iter().map(|t| t.title).collect();
            let ids: Vec<&'static str> = tabs.iter().map(|t| t.id).collect();
            let sel = ids.iter().position(|i| *i == p.tab);
            body = body.child(
                SegmentedControl::new(&labels, sel)
                    .label("Service page")
                    .fit()
                    .on_pick(move |s: &mut AppState, i: usize, tx: &mut Tx| {
                        if let (Some(p), Some(id)) =
                            (s.cloud_services.pages.get_mut(&tab), ids.get(i))
                        {
                            p.tab = id;
                            p.last_poll = None;
                            s.cloud_services.changed();
                        }
                        tx.wake_after(Duration::ZERO);
                    })
                    .build(k)
                    .key("cloud_services/page/tabs"),
            );
        }
        if let Some(t) = tabs.iter().find(|t| t.id == p.tab).or(tabs.first()) {
            body = body.child((t.view)(s, tab, vcx));
        }
    }
    col()
        .key(page_key(&p.target))
        .w_full()
        .h_full()
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(body)
}

/// The status pill: the dot and the raw Cloud state.
pub fn pill(vcx: &ViewCtx<'_>, t: Option<&Target>, state: Option<&str>) -> El {
    let k = vcx.th.kit;
    let (hue, pulse) = t.map_or((theme::StatusHue::Unknown, false), rows::status_hue);
    let word = state.unwrap_or("unknown").to_owned();
    row()
        .key("cloud_services/page/pill")
        .role("status")
        .label(word.clone())
        .h(22.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(11.0)
        .fill(k.c.layer_02)
        .border(1.0, k.c.border_muted)
        .child(theme::status_dot(vcx.th.t, hue, pulse))
        .child(
            text(word)
                .font(k.ty.small_medium)
                .color(k.c.text_base)
                .a11y_hidden(),
        )
}

fn header(s: &AppState, tab: TabId, p: &Page, t: Option<&Target>, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let name = t
        .map(|t| t.display_name.clone())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| p.name.clone());
    let mut h = row()
        .key("cloud_services/page/header")
        .w_full()
        .gap(10.0)
        .center_y()
        .child(
            text(name)
                .role("heading")
                .font(k.ty.body_medium)
                .color(k.c.text_strong),
        );
    if let Some(b) = badge::env_badge(t.and_then(|t| t.env.as_ref()), vcx.th) {
        h = h.child(b.key("cloud_services/page/env"));
    }
    if !p.gone {
        h = h.child(pill(vcx, t, p.state(t)));
    }
    h = h.child(spacer());
    if !p.gone {
        for id in HEADER_ACTIONS {
            let Some(a) = crate::action::find(id) else {
                continue;
            };
            if (a.enabled)(s).is_err() {
                continue;
            }
            let run = a.run;
            h = h.child(
                Button::new(a.title)
                    .control_size(ControlSize::Small)
                    .on_press_tx(move |s: &mut AppState, tx| run(s, tx))
                    .build(k)
                    .key(format!("cloud_services/page/action/{}", a.id)),
            );
        }
        h = h.child(
            Button::new("Refresh")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .help("Run the get command now")
                .on_press_tx(move |s: &mut AppState, tx| refresh(s, tab, tx))
                .build(k)
                .key("cloud_services/page/refresh"),
        );
    }
    h
}

fn gone(tab: TabId, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    col()
        .key("cloud_services/page/gone")
        .role("alert")
        .label("This service no longer exists")
        .w_full()
        .padding(16.0)
        .gap(10.0)
        .radius(8.0)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(
            text("This service no longer exists")
                .font(k.ty.ui_medium)
                .color(k.c.text_strong),
        )
        .child(
            text("ClickHouse Cloud no longer knows it: it was deleted, here or elsewhere.")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap(),
        )
        .child(
            row().child(
                Button::new("Close")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut AppState| {
                        s.shell.tabs.close(tab);
                        s.cloud_services.pages.remove(&tab);
                        s.cloud_services.changed();
                    })
                    .build(k)
                    .key("cloud_services/page/gone/close"),
            ),
        )
}
