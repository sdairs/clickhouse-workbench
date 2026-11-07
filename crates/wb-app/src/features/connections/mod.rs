//! `connections`: who connects to a ClickHouse target (WB-037, 02-ux "Connections"). Its own tab
//! kind (`"connections"`, one per target) and the Service page's Connections tab, both drawing
//! [`view::body`]:
//!
//! - **Live**: `system.processes` every 2 s over `HttpDirect`, every 10 s over `ChctlQueryApi`,
//!   only while the tab shows (and the window isn't hidden). The app's own queries are hidden
//!   unless "Show workbench queries" is on. ✕ kills after WB-022's confirm (typed name on
//!   prod; [`kill`]).
//! - **Last N hours**: the `query_log` aggregation on open, on a window change and on ⟳ (never on
//!   a timer), merged into client groups ([`rows`]) classified by [`classify`]; "query_log is off"
//!   when the probe finds no table. Groups pin as named consumers into wb-core's `ConsumerStore`
//!   (`consumers.toml`), listed first ([`pin`]).
//! - **Cloud side** for Cloud services: ClickPipes and Query API endpoints through chctl
//!   ([`cloud`], 60 s cache).
//! - An idle Cloud service is never queried (a query wakes it).
//!
//! Every query goes through the query feature's resolver (WB-024-b/c via FU-03), tagged
//! `/* chwb:connections */` ([`sql`]), on the Services runtime (or `State::exec`, for tests).
//!
//! Keys: `connections/view`, `connections/header`, `connections/live-status`,
//! `connections/show-workbench`, `connections/live` (table), `connections/live/row/<qid>`,
//! `connections/live/kill/<qid>`, `connections/live/cancelling/<qid>`, `connections/live/stuck/<qid>`,
//! `connections/live/empty`, `connections/live/error`, `connections/kill-error`,
//! `connections/history` (table), `connections/history/row/<group>`, `connections/pin/<group>`,
//! `connections/window`, `connections/refresh`, `connections/search`, `connections/history/empty`,
//! `connections/history/loading`, `connections/history/error`, `connections/no-query-log`,
//! `connections/pipes`, `connections/endpoints`, `connections/idle`, `connections/pin-dialog`
//! (`…/name`, `…/save`, `…/cancel`), `connections/unpin`; the kill confirm is WB-022's
//! `env_tags/confirm` dialog.

pub mod classify;
pub mod cloud;
pub mod fetch;
pub mod history_view;
pub mod kill;
pub mod panels;
pub mod pin;
pub mod rows;
pub mod scenes;
pub mod sql;
#[cfg(test)]
mod tests;
pub mod view;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use rune::{Cx, El, TextEdit, Tx};
use rune_kit::TableState;
use serde_json::{Value, json};
use wb_core::consumers::ConsumerStore;
use wb_core::{Engine, Status, TargetId, Visibility};
use wb_query::error::QueryError;
use wb_query::transport::{Caps, Route};

use crate::action::Action;
use crate::feature::{CloseVerdict, Feature, Selection, TabSpec, TabTitle, ViewCtx};
use crate::features::cloud_services::page::ServicePageTab;
use crate::shell::TabId;
use crate::state::AppState;
pub use fetch::{fetch_history, fetch_live};
use rows::{Group, Live, LiveRow};

/// The tab kind, the feature's id and key prefix, and the Service page tab's id.
pub const KIND: &str = "connections";
/// Live's refresh interval over `HttpDirect`, and over the Query API (a subprocess per call).
pub const LIVE_HTTP_EVERY: f64 = 2.0;
pub const LIVE_API_EVERY: f64 = 10.0;
/// How long a killed query shows "cancelling" before "still running".
pub const CANCEL_WAIT: f64 = 10.0;

pub static FEATURE: Feature = Feature {
    id: KIND,
    tabs: &[TabSpec {
        kind: KIND,
        singleton: false,
        title,
        view: tab_view,
        save,
        restore,
        close,
    }],
    inspector: Some(pin::inspector),
    overlays: Some(overlays),
    poll: Some(poll),
    ..Feature::NONE
};

/// The Service page's Connections tab (WB-017's `PAGE_TABS`).
pub static PAGE_TAB: ServicePageTab = ServicePageTab {
    id: KIND,
    title: "Connections",
    applies: |t| matches!(t, TargetId::CloudService { .. }),
    view: page_view,
    polls: false,
};

pub static OPEN: Action = Action {
    id: "connections.open",
    title: "Show connections",
    section: "Connections",
    keywords: &["who connects", "clients", "processes", "query_log", "kill"],
    enabled: |s| {
        connections_target(s)
            .map(|_| ())
            .ok_or("no ClickHouse target to show")
    },
    run: |s, _| {
        if let Some(t) = connections_target(s) {
            open(s, t);
        }
    },
    ..Action::BASE
};

/// The Last N hours window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Window {
    H1,
    H6,
    #[default]
    H24,
    D7,
}

impl Window {
    pub const ALL: [Window; 4] = [Window::H1, Window::H6, Window::H24, Window::D7];

    pub fn hours(self) -> u32 {
        match self {
            Window::H1 => 1,
            Window::H6 => 6,
            Window::H24 => 24,
            Window::D7 => 168,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Window::H1 => "1 h",
            Window::H6 => "6 h",
            Window::H24 => "24 h",
            Window::D7 => "7 d",
        }
    }

    pub fn from_label(l: &str) -> Option<Window> {
        Window::ALL.into_iter().find(|w| w.label() == l)
    }
}

/// An error as the tab shows it: the envelope's message and expandable details.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ErrorView {
    pub message: String,
    pub details: Option<String>,
}

impl ErrorView {
    pub fn plain(message: impl Into<String>) -> Self {
        ErrorView {
            message: message.into(),
            details: None,
        }
    }

    pub fn from_query(e: &QueryError) -> Self {
        match e {
            QueryError::Server(se) => {
                // One short line; the server's whole text behind Details (FU-12 2).
                let (short, details) = crate::widgets::error_envelope::split(&se.message);
                ErrorView {
                    message: format!(
                        "Code {}{}: {short}",
                        se.code,
                        se.name
                            .as_ref()
                            .map(|n| format!(" {n}"))
                            .unwrap_or_default(),
                    ),
                    details,
                }
            }
            QueryError::Chctl(c) => match c.envelope() {
                Some(env) => ErrorView {
                    message: env.message,
                    details: env.details,
                },
                None => ErrorView::plain(c.to_string()),
            },
            other => ErrorView::plain(other.to_string()),
        }
    }
}

/// What Last N hours found.
#[derive(Clone, Debug, PartialEq)]
pub enum History {
    /// The probe found no `system.query_log`.
    NoQueryLog,
    Groups {
        groups: Vec<Group>,
        capped: bool,
    },
}

/// A query the person killed, until it leaves `system.processes`.
#[derive(Clone, Debug, PartialEq)]
pub struct Cancel {
    pub since: f64,
    /// [`CANCEL_WAIT`] passed with the query still listed.
    pub stuck: bool,
}

/// One target's Connections data.
#[derive(Clone, Debug, Default)]
pub struct View {
    /// The transport the last query went through, and what it can do.
    pub route: Option<(Route, Caps)>,
    pub live: Option<Result<Vec<Live>, ErrorView>>,
    /// App time the last Live read was issued.
    pub live_issued: Option<f64>,
    pub live_busy: bool,
    /// Live reads landed (tests count them).
    pub live_landed: u64,
    pub history: Option<Result<History, ErrorView>>,
    /// The window the history holds (or is being read for).
    pub history_window: Option<Window>,
    pub history_busy: bool,
    pub cancelling: BTreeMap<String, Cancel>,
    pub kill_error: Option<ErrorView>,
    pub cloud: cloud::Side,
    /// Last N hours' error Details is open.
    pub details_open: bool,
    /// Live's error Details is open.
    pub live_details_open: bool,
}

/// What the workers hand back.
pub enum Msg {
    Live {
        target: TargetId,
        issued: f64,
        route: Option<(Route, Caps)>,
        result: Result<Vec<LiveRow>, ErrorView>,
    },
    History {
        target: TargetId,
        window: Window,
        route: Option<(Route, Caps)>,
        result: Result<History, ErrorView>,
    },
    Killed {
        target: TargetId,
        query_id: String,
        result: Result<(), ErrorView>,
    },
    Cloud {
        target: TargetId,
        fetched: cloud::Fetched,
    },
}

/// `AppState::connections`.
pub struct State {
    /// Own tabs, by the target they show.
    pub tabs: BTreeMap<TabId, TargetId>,
    pub views: BTreeMap<TargetId, View>,
    /// The target whose Connections show now (a tab or the Service page tab), else `None`.
    pub shown: Option<TargetId>,
    pub show_workbench: bool,
    pub window: Window,
    pub window_open: bool,
    pub search: TextEdit,
    pub live_table: TableState,
    pub history_table: TableState,
    /// The shown target's Live rows after the workbench filter, and its groups after search and
    /// pins (derived in `poll`, read by the tables).
    pub live_rows: Vec<Live>,
    pub groups: Vec<Group>,
    /// The selected group's key.
    pub selected: Option<String>,
    pub consumers: ConsumerStore,
    pub consumers_loaded: bool,
    pub pin: Option<pin::PinDialog>,
    /// Where queries run; `None` uses the Services runtime.
    pub exec: Option<tokio::runtime::Handle>,
    pub tx: Sender<Msg>,
    rx: Receiver<Msg>,
    pub now: f64,
    /// Something the derived lists read changed.
    pub dirty: bool,
    derived_sig: Option<(Option<TargetId>, String, bool, u64)>,
    /// A text edit for handlers racing a closed dialog.
    pub scratch: TextEdit,
}

impl Default for State {
    fn default() -> Self {
        let (tx, rx) = channel();
        State {
            tabs: BTreeMap::new(),
            views: BTreeMap::new(),
            shown: None,
            show_workbench: false,
            window: Window::default(),
            window_open: false,
            search: TextEdit::new(""),
            live_table: TableState::new().key("connections/live"),
            history_table: TableState::new().key("connections/history"),
            live_rows: Vec::new(),
            groups: Vec::new(),
            selected: None,
            consumers: ConsumerStore::new(),
            consumers_loaded: false,
            pin: None,
            exec: None,
            tx,
            rx,
            now: 0.0,
            dirty: true,
            derived_sig: None,
            scratch: TextEdit::new(""),
        }
    }
}

impl State {
    /// The shown target's view.
    pub fn view(&self) -> Option<&View> {
        self.shown.as_ref().and_then(|t| self.views.get(t))
    }
}

/// `/`-free key parts (query ids are UUIDs, but nothing guarantees it).
pub fn key_part(s: &str) -> String {
    s.replace('%', "%25").replace('/', "%2F")
}

pub fn is_cloud(t: &TargetId) -> bool {
    matches!(t, TargetId::CloudService { .. })
}

/// The target's display name, else its key.
pub fn target_name(s: &AppState, t: &TargetId) -> String {
    crate::features::lineage::target_name(s, t)
}

/// Whether `t` is an idle Cloud service (a query would wake it).
pub fn is_idle(s: &AppState, t: &TargetId) -> bool {
    is_cloud(t)
        && s.inventory
            .store
            .get(t)
            .is_some_and(|x| x.status == Status::Idle)
}

/// The Live interval for the shown route (before the first answer: 10 s on Cloud).
pub fn live_every(v: Option<&View>, t: &TargetId) -> f64 {
    match v.and_then(|v| v.route) {
        Some((Route::QueryApi, _)) => LIVE_API_EVERY,
        Some((Route::Http, _)) => LIVE_HTTP_EVERY,
        None if is_cloud(t) => LIVE_API_EVERY,
        None => LIVE_HTTP_EVERY,
    }
}

/// The palette's target: the active Connections or Lineage tab's, the active query tab's, the
/// toolbar's, else the first running ClickHouse.
pub fn connections_target(s: &AppState) -> Option<TargetId> {
    if let Some(id) = s.shell.tabs.active()
        && let Some(t) = s.connections.tabs.get(&id)
    {
        return Some(t.clone());
    }
    crate::features::lineage::lineage_target(s).filter(|t| {
        s.inventory
            .store
            .get(t)
            .is_some_and(|x| x.kind == Engine::ClickHouse)
    })
}

/// Opens or focuses `target`'s Connections tab.
pub fn open(s: &mut AppState, target: TargetId) -> TabId {
    if let Some((id, _)) = s
        .connections
        .tabs
        .iter()
        .find(|(id, t)| **t == target && s.shell.tabs.contains(**id))
    {
        let id = *id;
        s.shell.tabs.activate(id);
        return id;
    }
    let id = s.shell.tabs.open(KIND);
    s.connections.tabs.insert(id, target.clone());
    history_on_open(s, &target);
    s.connections.dirty = true;
    s.shell.sync();
    id
}

/// Last N hours runs on open: forget which window `target`'s groups answered, so the next
/// schedule asks query_log again. A fetch already in flight is the fresh answer and is kept.
fn history_on_open(s: &mut AppState, target: &TargetId) {
    let v = s.connections.views.entry(target.clone()).or_default();
    if !v.history_busy {
        v.history_window = None;
    }
}

/// The target whose Connections show: an active Connections tab, or the active Service page on
/// its Connections tab; nothing while the window is hidden.
pub fn visible_target(s: &AppState) -> Option<TargetId> {
    if s.inventory.scheduler.visibility() == Visibility::Hidden {
        return None;
    }
    let id = s.shell.tabs.active()?;
    let tab = s.shell.tabs.get(id)?;
    if tab.kind == KIND {
        return s.connections.tabs.get(&id).cloned();
    }
    if tab.kind == crate::features::cloud_services::page::KIND {
        let p = s.cloud_services.pages.get(&id)?;
        return (p.tab == KIND && !p.gone).then(|| p.target.clone());
    }
    None
}

fn title(s: &AppState, id: TabId) -> TabTitle {
    let Some(t) = s.connections.tabs.get(&id) else {
        return TabTitle::new("Connections");
    };
    let v = s.connections.views.get(t);
    TabTitle {
        text: format!("Connections: {}", target_name(s, t)),
        busy: v.is_some_and(|v| v.history_busy),
        tag: s
            .inventory
            .store
            .get(t)
            .and_then(|x| x.env.as_ref())
            .map(|e| {
                (
                    crate::features::env_tags::badge::hue(e),
                    e.label().to_owned(),
                )
            }),
        ..TabTitle::default()
    }
}

fn tab_view(s: &AppState, id: TabId, _cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) -> El {
    match s.connections.tabs.get(&id) {
        Some(t) => view::body(s, t, view::Host::Tab, vcx),
        None => rune::text("This tab has no target").font(vcx.th.kit.ty.ui),
    }
}

fn page_view(s: &AppState, tab: TabId, vcx: &mut ViewCtx<'_>) -> El {
    match s.cloud_services.pages.get(&tab) {
        Some(p) => view::body(s, &p.target, view::Host::ServicePage, vcx),
        None => rune::text("This tab has no service").font(vcx.th.kit.ty.ui),
    }
}

fn save(s: &AppState, id: TabId) -> Option<Value> {
    let t = s.connections.tabs.get(&id)?;
    Some(json!({ "target": t.key() }))
}

fn restore(s: &mut AppState, id: TabId, v: &Value) -> bool {
    let Some(t) = v
        .get("target")
        .and_then(Value::as_str)
        .and_then(TargetId::from_key)
    else {
        return false;
    };
    s.connections.tabs.insert(id, t);
    true
}

fn close(s: &mut AppState, id: TabId) -> CloseVerdict {
    s.connections.tabs.remove(&id);
    CloseVerdict::Close
}

fn overlays(s: &AppState, _cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    pin::overlay(s, vcx);
}

/// Where workers run: `exec` (tests), else the Services runtime.
fn handle(s: &AppState) -> Option<tokio::runtime::Handle> {
    s.connections
        .exec
        .clone()
        .or_else(|| s.services.runtime_handle())
}

/// ⟳: Last N hours again (and Live and the Cloud side at once).
pub fn refresh(s: &mut AppState, t: &TargetId) {
    if is_idle(s, t) {
        cloud::ensure(s, t, true);
        return;
    }
    fetch_history(s, t);
    if !s.connections.views.get(t).is_some_and(|v| v.live_busy) {
        fetch_live(s, t);
    }
    cloud::ensure(s, t, true);
}

/// The window changed: Last N hours again for the shown target.
pub fn set_window(s: &mut AppState, w: Window) {
    s.connections.window = w;
    s.connections.window_open = false;
}

fn land(s: &mut AppState, m: Msg) {
    match m {
        Msg::Live {
            target,
            issued,
            route,
            result,
        } => {
            let v = s.connections.views.entry(target).or_default();
            v.live_busy = false;
            v.live_landed += 1;
            if route.is_some() {
                v.route = route;
            }
            let result = result.map(rows::classify_live);
            if let Ok(rows) = &result {
                let ids: BTreeSet<&str> = rows.iter().map(|r| r.row.query_id.as_str()).collect();
                v.cancelling
                    .retain(|q, c| c.since > issued || ids.contains(q.as_str()));
            }
            v.live = Some(result);
        }
        Msg::History {
            target,
            window,
            route,
            result,
        } => {
            let v = s.connections.views.entry(target).or_default();
            if v.history_window == Some(window) {
                v.history_busy = false;
                v.history = Some(result);
            }
            if route.is_some() {
                v.route = route;
            }
        }
        Msg::Killed {
            target,
            query_id,
            result,
        } => kill::landed(s, &target, query_id, result),
        Msg::Cloud { target, fetched } => cloud::land(s, &target, fetched),
    }
    s.connections.dirty = true;
}

/// Loads `consumers.toml` from the app's store once.
fn load_consumers(s: &mut AppState) -> bool {
    if s.connections.consumers_loaded {
        return false;
    }
    s.connections.consumers_loaded = true;
    match ConsumerStore::load_from(s.store.store().as_ref()) {
        Ok(c) => s.connections.consumers = c,
        Err(e) => log::warn!("{e}"),
    }
    s.connections.dirty = true;
    true
}

/// Re-derives the tables' rows when what they read changed.
fn derive(s: &mut AppState) -> bool {
    let c = &s.connections;
    let sig = (
        c.shown.clone(),
        c.search.text.clone(),
        c.show_workbench,
        c.consumers.generation(),
    );
    if !c.dirty && c.derived_sig.as_ref() == Some(&sig) {
        return false;
    }
    let (live, groups) = match c.view() {
        None => (Vec::new(), Vec::new()),
        Some(v) => {
            let live: Vec<Live> = match &v.live {
                Some(Ok(rows)) => rows
                    .iter()
                    .filter(|r| {
                        c.show_workbench || r.class.class != classify::ClientKind::Workbench
                    })
                    .cloned()
                    .collect(),
                _ => Vec::new(),
            };
            let groups: Vec<Group> = match (&v.history, &c.shown) {
                (Some(Ok(History::Groups { groups, .. })), Some(t)) => {
                    rows::shown(groups, &c.search.text, &c.consumers, t)
                        .into_iter()
                        .cloned()
                        .collect()
                }
                _ => Vec::new(),
            };
            (live, groups)
        }
    };
    let c = &mut s.connections;
    c.live_rows = live;
    c.groups = groups;
    c.derived_sig = Some(sig);
    c.dirty = false;
    true
}

/// The `FEATURE` poll: land results, follow what shows, schedule Live, Last N hours and the
/// Cloud side for the shown target, expire cancels.
fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    s.connections.now = now;
    let mut changed = load_consumers(s);
    while let Ok(m) = s.connections.rx.try_recv() {
        land(s, m);
        changed = true;
    }
    let gone: Vec<TabId> = s
        .connections
        .tabs
        .keys()
        .copied()
        .filter(|id| !s.shell.tabs.contains(*id))
        .collect();
    for id in gone {
        s.connections.tabs.remove(&id);
        changed = true;
    }
    let shown = visible_target(s);
    if shown != s.connections.shown {
        if let Some(t) = &shown {
            history_on_open(s, t);
        }
        s.connections.shown = shown.clone();
        s.connections.selected = None;
        s.connections.dirty = true;
        changed = true;
    }
    if let Some(t) = shown {
        changed |= schedule(s, &t, now, tx);
    }
    changed | derive(s)
}

fn schedule(s: &mut AppState, t: &TargetId, now: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    s.connections.views.entry(t.clone()).or_default();
    // Cancels that ran out of time.
    if let Some(v) = s.connections.views.get_mut(t) {
        for c in v.cancelling.values_mut() {
            if !c.stuck && now - c.since >= CANCEL_WAIT {
                c.stuck = true;
                changed = true;
            }
        }
        if let Some(next) = v
            .cancelling
            .values()
            .filter(|c| !c.stuck)
            .map(|c| c.since + CANCEL_WAIT)
            .reduce(f64::min)
        {
            tx.wake_after(Duration::from_secs_f64((next - now).max(0.0)));
        }
    }
    if is_cloud(t) {
        cloud::ensure(s, t, false);
    }
    let clickhouse = s
        .inventory
        .store
        .get(t)
        .is_some_and(|x| x.kind == Engine::ClickHouse);
    if is_idle(s, t) || !clickhouse {
        return changed;
    }
    if handle(s).is_none() {
        return changed;
    }
    let every = live_every(s.connections.views.get(t), t);
    let window = s.connections.window;
    let Some(v) = s.connections.views.get(t) else {
        return changed;
    };
    let due = v.live_issued.is_none_or(|i| now - i >= every);
    let history_due = !v.history_busy && v.history_window != Some(window);
    let next_live = v.live_issued.map_or(0.0, |i| i + every - now).max(0.0);
    let live_busy = v.live_busy;
    if !live_busy && due {
        fetch_live(s, t);
        changed = true;
        tx.wake_after(Duration::from_secs_f64(every));
    } else if !live_busy {
        tx.wake_after(Duration::from_secs_f64(next_live));
    }
    if history_due {
        fetch_history(s, t);
        changed = true;
    }
    changed
}

/// The inspector selection id of the Live row running `query_id` (group keys are hex, so the
/// prefix can't collide).
pub const LIVE_SEL: &str = "live:";

/// Selects group `key` (the inspector follows).
pub fn select_group(s: &mut AppState, key: Option<String>) {
    s.connections.selected = key.clone();
    s.connections.live_table.clear_selection();
    s.shell.selection = match key {
        Some(id) => Selection::Item { feature: KIND, id },
        None => Selection::None,
    };
}

/// Selects the Live row running `query_id`: the inspector shows its full query, query id,
/// replica and read rows/bytes.
pub fn select_live(s: &mut AppState, query_id: &str) {
    s.connections.selected = None;
    s.connections.history_table.clear_selection();
    s.shell.selection = Selection::Item {
        feature: KIND,
        id: format!("{LIVE_SEL}{query_id}"),
    };
}
