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

use std::path::Path;
use std::time::Duration;

use rune::{Cx, El, ScrollSpec, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, ControlSize, SegmentedControl};
use serde_json::Value;
use wb_bridge::StagedItem;
use wb_chctl::models::cloud_services::Service;
use wb_chctl::{ChctlError, Invocation, Output};
use wb_core::{Location, Scope, Target, TargetId, Update, map};
use wb_lineage::NodeKind;

use crate::feature::{CloseVerdict, TabTitle, ViewCtx};
use crate::features::cloud_auth::status::{Backend, Call};
use crate::features::env_tags::badge;
use crate::features::jobs::{ToastKind, ToastSpec};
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

/// The Service page's Lineage section tab (UX v2: tables, views, materialized views, and
/// direct launch into the interactive lineage graph).
pub static LINEAGE_TAB: ServicePageTab = ServicePageTab {
    id: "lineage",
    title: "Lineage",
    applies: |id| matches!(id, TargetId::CloudService { .. }),
    view: lineage_view,
    polls: false,
};

/// The page-tab registry (append-only).
pub static PAGE_TABS: &[&ServicePageTab] = &[
    &overview::TAB,
    &LINEAGE_TAB,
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
        let mut actions = row().key("cloud_services/page/actions").gap(6.0).center_y();
        for id in HEADER_ACTIONS {
            let Some(a) = crate::action::find(id) else {
                continue;
            };
            if (a.enabled)(s).is_err() {
                continue;
            }
            let run = a.run;
            actions = actions.child(
                Button::new(a.title)
                    .control_size(ControlSize::Small)
                    .on_press_tx(move |s: &mut AppState, tx| run(s, tx))
                    .build(k)
                    .key(format!("cloud_services/page/action/{}", a.id)),
            );
        }
        if matches!(p.target, TargetId::CloudService { .. }) {
            let target_id = p.target.clone();
            actions = actions.child(
                Button::new("Query")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .help("Open a SQL query tab for this service")
                    .on_press(move |s: &mut AppState| {
                        open_query_tab(s, target_id.clone());
                    })
                    .build(k)
                    .key("cloud_services/page/action/query"),
            );
        }
        actions = actions.child(
            Button::new("Send to agent")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .help("Stage this service's status and endpoints for an agent session")
                .on_press(move |s: &mut AppState| send_service_to_agent(s, tab))
                .build(k)
                .key("cloud_services/page/action/send-to-agent"),
        );
        actions = actions.child(
            Button::new("Refresh")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .help("Run the get command now")
                .on_press_tx(move |s: &mut AppState, tx| refresh(s, tab, tx))
                .build(k)
                .key("cloud_services/page/refresh"),
        );
        h = h.child(actions);
    }
    h
}

/// Opens a new UX v2 full-width SQL query tab targeting `target`.
pub fn open_query_tab(s: &mut AppState, target: TargetId) -> TabId {
    s.query.active_target = Some(target.clone());
    let id = crate::features::query::new_full_width_tab(s);
    let t = s.query.tab_mut(id);
    t.target = Some(target);
    s.shell.sync();
    id
}

/// Builds a secret-redacted [`StagedItem`] capturing the service page's state for troubleshooting
/// in a terminal agent session.
pub fn build_service_staged_item(s: &AppState, tab: TabId) -> Option<StagedItem> {
    let p = s.cloud_services.pages.get(&tab)?;
    let t = s.inventory.store.get(&p.target);
    let name = t
        .map(|t| t.display_name.clone())
        .filter(|n| !n.is_empty())
        .or_else(|| (!p.name.is_empty()).then(|| p.name.clone()))
        .unwrap_or_else(|| p.target.key());
    let cmd = match &p.target {
        TargetId::CloudService { org, id } => get_command(org, id),
        other => other.key(),
    };
    if let Some((code, message)) = &p.error {
        return Some(StagedItem::QueryError {
            target: name,
            database: None,
            sql: cmd,
            error_code: None,
            error_message: format!("{code}: {message}"),
        });
    }
    let mut sample_rows: Vec<Vec<String>> = Vec::new();
    sample_rows.push(vec!["target_id".into(), p.target.key()]);
    if let Some(st) = p.state(t) {
        sample_rows.push(vec!["state".into(), st.to_owned()]);
    }
    if let Some(ver) = p
        .service
        .as_ref()
        .and_then(|svc| svc.clickhouse_version.clone())
        .or_else(|| t.and_then(|t| t.version.clone()))
    {
        sample_rows.push(vec!["version".into(), ver]);
    }
    if let Some(Location::Cloud { provider, region }) = t.map(|t| &t.location) {
        sample_rows.push(vec!["location".into(), format!("{provider} · {region}")]);
    } else if let Some(svc) = &p.service {
        sample_rows.push(vec![
            "location".into(),
            format!("{} · {}", svc.provider, svc.region),
        ]);
    }
    if let Some(svc) = &p.service {
        let scaling = overview::scaling_lines(svc).join("; ");
        if !scaling.is_empty() {
            sample_rows.push(vec!["scaling".into(), scaling]);
        }
        sample_rows.push(vec!["idle".into(), overview::idle_line(svc)]);
        if !svc.endpoints.is_empty() {
            let eps = svc
                .endpoints
                .iter()
                .map(|e| format!("{} {}:{}", e.protocol, e.host, e.port))
                .collect::<Vec<_>>()
                .join(", ");
            sample_rows.push(vec!["endpoints".into(), eps]);
        }
        let open_all = svc
            .ip_access_list
            .iter()
            .any(|e| e.source == overview::OPEN_TO_ALL);
        sample_rows.push(vec![
            "ip_access_entries".into(),
            if open_all {
                format!("{} (includes 0.0.0.0/0)", svc.ip_access_list.len())
            } else {
                svc.ip_access_list.len().to_string()
            },
        ]);
    }
    Some(StagedItem::QueryResult {
        target: name,
        database: None,
        sql: cmd,
        row_count: sample_rows.len() as u64,
        columns: vec![
            ("field".into(), "String".into()),
            ("value".into(), "String".into()),
        ],
        sample_rows,
    })
}

fn send_service_to_agent(s: &mut AppState, tab: TabId) {
    let Some(item) = build_service_staged_item(s, tab) else {
        return;
    };
    let Some(project_dir) = s.projects.active_path().map(Path::to_path_buf) else {
        s.agents.toast_seq += 1;
        s.toasts.push(ToastSpec {
            key: format!("service-send-agent-{}", s.agents.toast_seq),
            title: "Open a project first".into(),
            body: Some("Open a project folder before sending a service to an agent.".into()),
            kind: ToastKind::Info,
            action: None,
        });
        return;
    };
    if let Err(e) = crate::features::agents::send_to_agent(s, &project_dir, item) {
        s.agents.toast_seq += 1;
        s.toasts.push(ToastSpec {
            key: format!("service-send-agent-{}", s.agents.toast_seq),
            title: "Could not send service to agent".into(),
            body: Some(e),
            kind: ToastKind::Failure,
            action: None,
        });
    }
}

fn lineage_kind_label(kind: NodeKind) -> &'static str {
    match kind {
        NodeKind::Table | NodeKind::NullTable => "Table",
        NodeKind::MaterializedView | NodeKind::RefreshableView => "MV",
        NodeKind::View => "View",
        NodeKind::ClickPipe => "ClickPipe",
        NodeKind::Dictionary => "Dictionary",
        NodeKind::Distributed => "Distributed",
        NodeKind::Buffer => "Buffer",
        NodeKind::Merge => "Merge",
        NodeKind::StreamSource | NodeKind::QueueSource => "Source",
        NodeKind::ExternalTable | NodeKind::ExternalDatabase => "External",
        NodeKind::Endpoint => "Endpoint",
        NodeKind::TableFunction => "Function",
        NodeKind::Missing => "Missing",
    }
}

fn opens_as_table(kind: NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Table
            | NodeKind::NullTable
            | NodeKind::MaterializedView
            | NodeKind::RefreshableView
            | NodeKind::View
            | NodeKind::Distributed
            | NodeKind::Buffer
            | NodeKind::Merge
            | NodeKind::ExternalTable
    )
}

/// Service page Lineage section (`cloud_services/page/lineage`): lists cached tables, views,
/// materialized views, and ClickPipes (clicking a table opens it) and opens the full interactive
/// Lineage canvas for this service.
fn lineage_view(s: &AppState, tab: TabId, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let Some(p) = s.cloud_services.pages.get(&tab) else {
        return col();
    };
    let target = p.target.clone();
    let open_target = target.clone();
    let cached = s.lineage.data(&p.target);
    let summary = match cached {
        Some(data) => format!(
            "{} objects · {} edges",
            data.graph.nodes.len(),
            data.graph.edges.len()
        ),
        None => "Tables, views, materialized views, and ClickPipes".to_owned(),
    };
    let top = row()
        .w_full()
        .gap(10.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .shrink()
                .gap(2.0)
                .child(
                    text("Lineage")
                        .role("heading")
                        .font(k.ty.ui_medium)
                        .color(k.c.text_strong),
                )
                .child(text(summary).font(k.ty.small).color(k.c.text_muted)),
        )
        .child(
            Button::new("Open lineage graph")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut AppState| {
                    crate::features::lineage::open_at(s, open_target.clone(), None, None);
                })
                .build(k)
                .key("cloud_services/page/lineage/open"),
        );
    let mut section = col()
        .key("cloud_services/page/lineage")
        .w_full()
        .gap(12.0)
        .child(top);
    match cached {
        Some(data) if !data.graph.nodes.is_empty() => {
            let mut nodes: Vec<_> = data.graph.nodes.iter().collect();
            nodes.sort_by(|a, b| {
                a.database
                    .cmp(&b.database)
                    .then_with(|| a.name.cmp(&b.name))
            });
            let mut list = col()
                .key("cloud_services/page/lineage/list")
                .w_full()
                .gap(4.0);
            for (idx, node) in nodes.into_iter().take(100).enumerate() {
                let kind_label = lineage_kind_label(node.kind);
                let display = match &node.database {
                    Some(db) if !db.is_empty() => format!("{db}.{}", node.name),
                    _ => node.label.clone(),
                };
                let target_click = target.clone();
                let db_click = node.database.clone();
                let name_click = node.name.clone();
                let id_click = node.id.clone();
                let is_table = opens_as_table(node.kind);
                let row_el = k.interactive(
                    row()
                        .key(format!("cloud_services/page/lineage/node/{idx}"))
                        .role("button")
                        .label(format!("{kind_label} {display}"))
                        .w_full()
                        .min_h(30.0)
                        .px(10.0)
                        .gap(8.0)
                        .center_y()
                        .radius(6.0)
                        .fill(k.c.layer_01)
                        .border(1.0, k.c.border_weak)
                        .child(
                            text(kind_label)
                                .font(k.ty.small_medium)
                                .color(k.c.text_muted)
                                .w(72.0)
                                .a11y_hidden(),
                        )
                        .child(
                            text(display)
                                .font(k.ty.mono)
                                .color(k.c.text_strong)
                                .truncate()
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0)
                                .a11y_hidden(),
                        )
                        .on_press(move |s: &mut AppState| {
                            if is_table
                                && let Some(db) = db_click.as_deref()
                                && !db.is_empty()
                            {
                                crate::features::table::open(
                                    s,
                                    target_click.clone(),
                                    db,
                                    &name_click,
                                );
                            } else {
                                crate::features::lineage::open_at(
                                    s,
                                    target_click.clone(),
                                    db_click.clone(),
                                    Some(id_click.clone()),
                                );
                            }
                        }),
                );
                list = list.child(row_el);
            }
            section = section.child(list);
        }
        _ => {
            section = section.child(
                col()
                    .key("cloud_services/page/lineage/empty")
                    .w_full()
                    .padding(14.0)
                    .gap(6.0)
                    .radius(8.0)
                    .fill(k.c.layer_01)
                    .border(1.0, k.c.border_weak)
                    .child(
                        text("Lineage graph not loaded for this service yet.")
                            .font(k.ty.ui_medium)
                            .color(k.c.text_strong),
                    )
                    .child(
                        text(
                            "Open the interactive lineage graph to inspect tables, views, \
                             materialized views, and ClickPipes.",
                        )
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .wrap(),
                    ),
            );
        }
    }
    section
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

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use rune::{Env, Runtime};

    use super::*;
    use crate::features::cloud_services::scenes::{self, PROD_EU};

    const DT: f64 = 1.0 / 60.0;

    fn runtime_on(apply: fn(&mut AppState)) -> Runtime<AppState> {
        let mut s = AppState::default();
        apply(&mut s);
        let env = Env {
            system_dark: true,
            scale: 1.0,
        };
        let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
        rt.on_key = Some(crate::shell::on_key);
        rt.poll = Some(crate::shell::poll);
        rt.frame(0.0);
        rt.frame(DT);
        rt
    }

    fn click_key(rt: &mut Runtime<AppState>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(DT);
        rt.frame(DT);
    }

    fn click_tab(rt: &mut Runtime<AppState>, label: &str) {
        let seg = format!("{}/segment", rune::path_segment("cloud_services/page/tabs"));
        let rect = rt
            .elements()
            .into_iter()
            .find(|e| {
                e.path.contains(&seg) && e.role == "radio" && e.label.as_deref() == Some(label)
            })
            .unwrap_or_else(|| panic!("no service tab {label}"))
            .rect;
        let (x, y) = (rect[0] + rect[2] / 2.0, rect[1] + rect[3] / 2.0);
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(DT);
        rt.frame(DT);
    }

    #[test]
    fn header_exposes_unified_action_bar_and_query_opens_full_width_tab() {
        let mut rt = runtime_on(scenes::overview_running);
        assert!(rt.find("cloud_services/page/header").is_some());
        assert!(rt.find("cloud_services/page/actions").is_some());
        assert!(rt.find("cloud_services/page/action/query").is_some());
        assert!(
            rt.find("cloud_services/page/action/send-to-agent")
                .is_some()
        );
        assert!(rt.find("cloud_services/page/refresh").is_some());

        click_key(&mut rt, "cloud_services/page/action/query");
        let qid = crate::features::query::active(&rt.state).expect("active query tab");
        let tab = &rt.state.query.tabs[&qid];
        assert_eq!(tab.target, Some(scenes::service(PROD_EU)));
        assert!(!tab.side.pane.is_open(), "UX v2 query tab opens full-width");
    }

    #[test]
    fn section_tabs_switch_between_overview_lineage_connections_and_activity() {
        let mut rt = runtime_on(scenes::overview_running);
        let tab_id = rt.state.shell.tabs.active().expect("service tab");

        let seg = format!("{}/segment", rune::path_segment("cloud_services/page/tabs"));
        let labels: Vec<String> = rt
            .elements()
            .into_iter()
            .filter(|e| e.path.contains(&seg) && e.role == "radio")
            .filter_map(|e| e.label)
            .collect();
        assert_eq!(labels, ["Overview", "Lineage", "Connections", "Activity"]);

        click_tab(&mut rt, "Lineage");
        assert_eq!(rt.state.cloud_services.pages[&tab_id].tab, "lineage");
        assert!(rt.find("cloud_services/page/lineage").is_some());
        assert!(rt.find("cloud_services/page/lineage/open").is_some());

        click_tab(&mut rt, "Connections");
        assert_eq!(rt.state.cloud_services.pages[&tab_id].tab, "connections");

        click_tab(&mut rt, "Activity");
        assert_eq!(rt.state.cloud_services.pages[&tab_id].tab, "activity");

        click_tab(&mut rt, "Lineage");
        click_key(&mut rt, "cloud_services/page/lineage/open");
        let lineage_tab = crate::features::lineage::active(&rt.state).expect("lineage tab");
        assert_eq!(
            rt.state.lineage.tabs[&lineage_tab].target,
            scenes::service(PROD_EU)
        );
    }

    #[test]
    fn send_to_agent_stages_service_troubleshooting_and_toasts_without_project() {
        let mut rt = runtime_on(scenes::overview_running);
        let tab_id = rt.state.shell.tabs.active().expect("service tab");

        let item = build_service_staged_item(&rt.state, tab_id).expect("staged service item");
        let md = wb_bridge::staged_context::render_markdown(&item);
        assert!(md.contains("prod-eu"), "{md}");
        assert!(md.contains("running"), "{md}");
        assert!(md.contains("cloud service get"), "{md}");

        // With an error on the page, stages a QueryError troubleshooting item.
        if let Some(p) = rt.state.cloud_services.pages.get_mut(&tab_id) {
            p.error = Some(("rate_limited".into(), "too many requests".into()));
        }
        let err_item = build_service_staged_item(&rt.state, tab_id).expect("error staged item");
        assert!(matches!(err_item, StagedItem::QueryError { .. }));

        // Without an open project folder, sending toasts cleanly instead of failing silently.
        let mut bare = AppState::default();
        let bare_tab = open(&mut bare, &scenes::service(PROD_EU));
        assert_eq!(bare.toasts.len(), 0);
        send_service_to_agent(&mut bare, bare_tab);
        assert_eq!(bare.toasts.len(), 1);
    }
}
