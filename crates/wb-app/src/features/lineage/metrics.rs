//! Lineage metrics (WB-038): the `M` toggle on a Lineage tab that labels edges with rows/s over a
//! window (5 min / 15 min / 1 h), marks errors, and shows refresh cadence on refreshable MVs. This
//! module owns the state, the polling and the SQL; `metrics_view.rs` draws it; the numbers come from
//! the pure `wb_lineage::overlay`.
//!
//! **When it runs.** Off by default per tab; the toggle and window persist with the tab (WB-007).
//! While on and the tab is in front of a visible window: one probe per target per session (which
//! `system` tables exist, and `log_query_views`), then the metric reads every 15 s (5 s for the
//! 5 min window). Nothing runs while the tab is hidden, and an idle Cloud service is never queried
//! (the legend says "idle"). Reads go through the query feature's resolver (WB-024), read-only,
//! tagged `/* chwb:lineage-metrics */` and, where settings reach the server, with
//! `log_comment = 'chwb:lineage-metrics'`. On Cloud every `system.<table>` is read through
//! `clusterAllReplicas('default', …)`.
//!
//! **Absence.** The probe decides which bases exist; a missing one is a legend chip and its edges
//! show `—`. A read failing at runtime (permissions, `UNKNOWN_TABLE`) marks that basis unavailable
//! for the session and records it in the command log, never a toast per poll.
//!
//! Keys: `lineage/metrics` (toggle), `lineage/metrics/window`, `lineage/metrics/legend` (chips
//! `lineage/metrics/legend/<basis>`), `lineage/metrics/labels`, `lineage/edge-label/<EdgeId>`,
//! `inspector/lineage/edge`. Action: `lineage.metrics.toggle`; `M` on the tab (feature `on_key`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rune::Tx;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use wb_chctl::{CommandRecord, CommandSink, Invocation, Outcome};
use wb_core::{Target, TargetId};
use wb_lineage::overlay::{
    DictionaryMetricRow, KafkaConsumerRow, PartLogRow, QueueFileRow, RefreshMetricRow, ViewLogRow,
    attribute_inner,
};
use wb_lineage::{Availability, EdgeId, MetricRows, Overlay, overlay};
use wb_query::error::QueryError;
use wb_query::transport::{Caps, QueryRequest, QueryTransport, collect};

use super::{KIND as LINEAGE, relight};
use crate::action::Action;
use crate::feature::{Feature, Selection};
use crate::shell::TabId;
use crate::state::AppState;

/// The feature id and the query tag (`/* chwb:lineage-metrics */`).
pub const KIND: &str = "lineage-metrics";
pub const TAG: &str = "lineage-metrics";
pub const LOG_COMMENT: &str = "chwb:lineage-metrics";
/// Rows each metric read keeps.
pub const MAX_ROWS: usize = 20_000;

pub static FEATURE: Feature = Feature {
    id: KIND,
    inspector: Some(super::metrics_view::inspector),
    poll: Some(poll),
    on_key: Some(on_key),
    ..Feature::NONE
};

/// `M` on a Lineage tab (a plain key: the action registry keeps chords for modified keys, so
/// it is taken here, after anything focused had its turn, like the tab's `/`).
fn on_key(s: &mut AppState, ev: &rune::KeyEvent, _tx: &mut Tx) -> bool {
    let m = ev.mods;
    if m.cmd || m.ctrl || m.alt {
        return false;
    }
    let rune::Key::Text(t) = &ev.key else {
        return false;
    };
    if !t.eq_ignore_ascii_case("m") {
        return false;
    }
    match super::active(s) {
        Some(id) => {
            toggle(s, id);
            true
        }
        None => false,
    }
}

pub static TOGGLE: Action = Action {
    id: "lineage.metrics.toggle",
    title: "Toggle lineage metrics (M)",
    section: "Lineage",
    keywords: &[
        "throughput",
        "rows per second",
        "errors",
        "overlay",
        "edges",
    ],
    enabled: |s| {
        super::active(s)
            .map(|_| ())
            .ok_or("no lineage tab is active")
    },
    run: |s, _| {
        if let Some(id) = super::active(s) {
            toggle(s, id);
        }
    },
    ..Action::BASE
};

/// The metrics window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Window {
    M5,
    #[default]
    M15,
    H1,
}

impl Window {
    pub const ALL: [Window; 3] = [Window::M5, Window::M15, Window::H1];

    pub fn label(self) -> &'static str {
        match self {
            Window::M5 => "5 min",
            Window::M15 => "15 min",
            Window::H1 => "1 h",
        }
    }

    pub fn minutes(self) -> u32 {
        match self {
            Window::M5 => 5,
            Window::M15 => 15,
            Window::H1 => 60,
        }
    }

    /// Seconds between reads: 5 s for the 5 min window, else 15 s.
    pub fn every(self) -> f64 {
        if self == Window::M5 { 5.0 } else { 15.0 }
    }

    pub fn from_label(l: &str) -> Option<Window> {
        Window::ALL.into_iter().find(|w| w.label() == l)
    }
}

/// One Lineage tab's metrics settings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TabMetrics {
    pub on: bool,
    pub window: Window,
    pub window_open: bool,
    /// The edge whose label chip was pressed (the inspector shows it).
    pub edge: Option<EdgeId>,
    /// Its exception's details are expanded in the inspector.
    pub exception_open: bool,
    /// The query behind its numbers is expanded in the inspector.
    pub query_open: bool,
}

/// A read that failed at runtime: its basis is off for the session.
#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub basis: &'static str,
    pub sql: String,
    pub code: Option<String>,
    pub message: String,
}

/// One target's samples and what they say.
#[derive(Default)]
pub struct TargetMetrics {
    /// The probe's answer; `None` until it ran.
    pub probed: Option<Availability>,
    /// Bases whose reads failed this session, with the failure.
    pub failed: BTreeMap<&'static str, Failure>,
    pub latest: Option<Arc<MetricRows>>,
    pub previous: Option<Arc<MetricRows>>,
    /// The window `latest` was read over.
    pub window: Option<Window>,
    pub overlay: Option<Arc<Overlay>>,
    /// (lineage generation, sample seq) the overlay was computed for.
    overlay_for: (u64, u64),
    seq: u64,
    pub busy: bool,
    pub issued: Option<f64>,
    /// The whole read failed (no transport, the probe failed): the legend says why.
    pub error: Option<String>,
}

pub enum Msg {
    Sample {
        target: TargetId,
        window: Window,
        probed: Option<Availability>,
        result: Result<MetricRows, String>,
        failures: Vec<Failure>,
    },
}

/// `AppState::lineage_metrics`.
pub struct State {
    pub tabs: BTreeMap<TabId, TabMetrics>,
    pub targets: BTreeMap<TargetId, TargetMetrics>,
    pub tx: Sender<Msg>,
    rx: Receiver<Msg>,
    /// Tests run reads on their own runtime.
    pub exec: Option<tokio::runtime::Handle>,
    pub now: f64,
}

impl Default for State {
    fn default() -> Self {
        let (tx, rx) = channel();
        State {
            tabs: BTreeMap::new(),
            targets: BTreeMap::new(),
            tx,
            rx,
            exec: None,
            now: 0.0,
        }
    }
}

impl State {
    pub fn tab(&self, id: TabId) -> Option<&TabMetrics> {
        self.tabs.get(&id)
    }
}

/// Whether tab `id` has metrics on.
pub fn is_on(s: &AppState, id: TabId) -> bool {
    s.lineage_metrics.tabs.get(&id).is_some_and(|t| t.on)
}

/// The overlay tab `id` draws, when metrics are on and a sample landed.
pub fn shown_overlay(s: &AppState, id: TabId) -> Option<Arc<Overlay>> {
    if !is_on(s, id) {
        return None;
    }
    let t = &s.lineage.tabs.get(&id)?.target;
    s.lineage_metrics.targets.get(t)?.overlay.clone()
}

/// `M`: metrics on or off for tab `id`.
pub fn toggle(s: &mut AppState, id: TabId) {
    let t = s.lineage_metrics.tabs.entry(id).or_default();
    t.on = !t.on;
    t.window_open = false;
    let on = t.on;
    // The legend row takes height: refit the whole graph on the next layout so no node, chip or
    // lane header is cut, unless the person moved the camera (FU-10).
    if let Some(tab) = s.lineage.tabs.get_mut(&id) {
        tab.fit_whole = on;
        if !tab.moved {
            tab.fit_pending = true;
        }
    }
    let t = s.lineage_metrics.tabs.entry(id).or_default();
    if !t.on {
        t.edge = None;
        if let Some(tab) = s.lineage.tabs.get_mut(&id)
            && tab.selected.is_none()
            && tab.selected_edge.is_some()
        {
            tab.selected_edge = None;
            relight(tab);
            s.shell.selection = Selection::None;
        }
    }
    s.shell.generation += 1;
}

/// Choose the window: read again at once.
pub fn set_window(s: &mut AppState, id: TabId, w: Window) {
    let t = s.lineage_metrics.tabs.entry(id).or_default();
    t.window = w;
    t.window_open = false;
    if let Some(target) = s.lineage.tabs.get(&id).map(|t| t.target.clone())
        && let Some(tm) = s.lineage_metrics.targets.get_mut(&target)
    {
        tm.issued = None;
    }
}

/// A label chip's press: light the edge and show it in the inspector.
pub fn select_edge(s: &mut AppState, id: TabId, edge: EdgeId) {
    let Some(tab) = s.lineage.tabs.get_mut(&id) else {
        return;
    };
    tab.selected = None;
    tab.selected_edge = Some(edge.clone());
    relight(tab);
    s.lineage_metrics.tabs.entry(id).or_default().edge = Some(edge);
    s.shell.selection = Selection::Item {
        feature: LINEAGE,
        id: id.key(),
    };
}

/// The tab's metrics for the workspace snapshot (WB-007), inside the Lineage tab's own.
pub fn saved(s: &AppState, id: TabId) -> Value {
    match s.lineage_metrics.tabs.get(&id) {
        Some(t) => json!({ "on": t.on, "window": t.window.label() }),
        None => Value::Null,
    }
}

pub fn restore(s: &mut AppState, id: TabId, v: &Value) {
    let Some(m) = v.get("metrics").filter(|m| m.is_object()) else {
        return;
    };
    let t = TabMetrics {
        on: m.get("on").and_then(Value::as_bool).unwrap_or(false),
        window: m
            .get("window")
            .and_then(Value::as_str)
            .and_then(Window::from_label)
            .unwrap_or_default(),
        ..TabMetrics::default()
    };
    s.lineage_metrics.tabs.insert(id, t);
}

/// The tab metrics read for right now: a Lineage tab in front, metrics on, the window visible.
pub fn visible(s: &AppState) -> Option<(TabId, TargetId)> {
    // Hidden, or unfocused past a minute (FU-21): background reads stop.
    if s.inventory.scheduler.background_paused() {
        return None;
    }
    let id = super::active(s)?;
    if !is_on(s, id) {
        return None;
    }
    Some((id, s.lineage.tabs.get(&id)?.target.clone()))
}

/// An idle Cloud service: never queried (a read would wake it).
pub fn is_idle(s: &AppState, t: &TargetId) -> bool {
    crate::features::connections::is_idle(s, t)
}

fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    s.lineage_metrics.now = now;
    let mut changed = false;
    while let Ok(m) = s.lineage_metrics.rx.try_recv() {
        land(s, m);
        changed = true;
    }
    let gone: Vec<TabId> = s
        .lineage_metrics
        .tabs
        .keys()
        .copied()
        .filter(|id| !s.shell.tabs.contains(*id))
        .collect();
    for id in gone {
        s.lineage_metrics.tabs.remove(&id);
    }
    let Some((id, target)) = visible(s) else {
        return changed;
    };
    changed |= refresh_overlay(s, &target);
    if is_idle(s, &target) {
        return changed;
    }
    let window = s
        .lineage_metrics
        .tabs
        .get(&id)
        .map(|t| t.window)
        .unwrap_or_default();
    let every = window.every();
    let tm = s.lineage_metrics.targets.entry(target.clone()).or_default();
    if tm.busy {
        return changed;
    }
    let due = tm.issued.is_none_or(|i| now - i >= every);
    if due {
        if fetch(s, &target, window) {
            tx.wake_after(Duration::from_secs_f64(every));
            changed = true;
        }
    } else if let Some(i) = tm.issued {
        tx.wake_after(Duration::from_secs_f64((i + every - now).max(0.0)));
    }
    changed
}

/// Recompute the target's overlay when its sample or its lineage graph moved.
pub fn refresh_overlay(s: &mut AppState, target: &TargetId) -> bool {
    let Some(data) = s.lineage.data(target).cloned() else {
        return false;
    };
    let Some(tm) = s.lineage_metrics.targets.get_mut(target) else {
        return false;
    };
    let Some(latest) = tm.latest.clone() else {
        return false;
    };
    let key = (data.generation, tm.seq);
    if tm.overlay.is_some() && tm.overlay_for == key {
        return false;
    }
    let mut now = (*latest).clone();
    attribute_inner(&mut now, &data.inputs.tables);
    let previous = tm.previous.as_deref().map(|p| {
        let mut p = p.clone();
        attribute_inner(&mut p, &data.inputs.tables);
        p
    });
    tm.overlay = Some(Arc::new(overlay(&data.graph, &now, previous.as_ref())));
    tm.overlay_for = key;
    true
}

/// Puts a sample in `target`'s state as if it just landed (scenes and tests).
pub fn prime(s: &mut AppState, target: &TargetId, rows: MetricRows) {
    let now = s.lineage_metrics.now;
    let tm = s.lineage_metrics.targets.entry(target.clone()).or_default();
    tm.probed = Some(rows.available);
    tm.previous = tm.latest.take();
    tm.latest = Some(Arc::new(rows));
    tm.seq += 1;
    tm.issued = Some(now);
    refresh_overlay(s, target);
}

fn handle(s: &AppState) -> Option<tokio::runtime::Handle> {
    s.lineage_metrics
        .exec
        .clone()
        .or_else(|| s.services.runtime_handle())
}

/// Starts one read of `target` over `window`; false when there is nowhere to run it.
fn fetch(s: &mut AppState, target: &TargetId, window: Window) -> bool {
    let (Some(h), Some(t)) = (handle(s), s.inventory.store.get(target).cloned()) else {
        return false;
    };
    let resolver = s.query.resolver.clone();
    let wake = crate::services::wake(&s.services);
    let sender = s.lineage_metrics.tx.clone();
    let now = s.lineage_metrics.now;
    let tm = s.lineage_metrics.targets.entry(target.clone()).or_default();
    tm.busy = true;
    tm.issued = Some(now);
    let job = Job {
        cloud: matches!(target, TargetId::CloudService { .. }),
        window,
        probed: tm.probed,
        failed: tm.failed.keys().copied().collect(),
    };
    let id = target.clone();
    h.spawn(async move {
        let msg = match resolver(&t) {
            Err(e) => Msg::Sample {
                target: id,
                window,
                probed: None,
                result: Err(format!("{}: {e}", t.display_name)),
                failures: Vec::new(),
            },
            Ok(r) => sample(r.transport.as_ref(), &job, id, &t).await,
        };
        let _ = sender.send(msg);
        wake();
    });
    true
}

fn land(s: &mut AppState, m: Msg) {
    let Msg::Sample {
        target,
        window,
        probed,
        result,
        failures,
    } = m;
    for f in &failures {
        log_failure(s, &target, f);
    }
    let tm = s.lineage_metrics.targets.entry(target.clone()).or_default();
    tm.busy = false;
    if probed.is_some() {
        tm.probed = probed;
    }
    for f in failures {
        tm.failed.insert(f.basis, f);
    }
    match result {
        Ok(rows) => {
            tm.error = None;
            tm.previous = if tm.window == Some(window) {
                tm.latest.take()
            } else {
                None
            };
            tm.window = Some(window);
            tm.latest = Some(Arc::new(rows));
            tm.seq += 1;
        }
        Err(e) => tm.error = Some(e),
    }
    refresh_overlay(s, &target);
}

static NEXT_RECORD: AtomicU64 = AtomicU64::new(1 << 41);

/// The failed read in the command log, as the clickhousectl command that would run it.
fn log_failure(s: &mut AppState, t: &TargetId, f: &Failure) {
    let args: Vec<String> = match t {
        TargetId::LocalClickHouse { name, .. } => {
            vec!["local".into(), "client".into(), name.clone()]
        }
        TargetId::CloudService { id, .. } => {
            vec!["cloud".into(), "service".into(), "query".into(), id.clone()]
        }
        _ => return,
    };
    let inv = Invocation::new(args.into_iter().chain(["--query".into(), f.sql.clone()]))
        .label(format!(
            "Lineage metrics: {} unavailable for this session",
            f.basis
        ))
        .target(t.key());
    let id = NEXT_RECORD.fetch_add(1, Ordering::Relaxed);
    let mut rec = CommandRecord::for_invocation(id, uuid::Uuid::new_v4(), &inv, "app:workbench");
    rec.outcome = Outcome::Failed {
        exit: 1,
        code: f.code.clone(),
    };
    rec.duration_ms = Some(0);
    s.commandlog.log.record(&rec);
}

/// What a read needs, cut loose from `AppState`.
struct Job {
    cloud: bool,
    window: Window,
    probed: Option<Availability>,
    failed: BTreeSet<&'static str>,
}

#[derive(serde::Deserialize)]
struct NameRow {
    name: String,
}

#[derive(serde::Deserialize)]
struct ValueRow {
    value: String,
}

/// A metric read for `caps`: tagged, read-only, `log_comment` where settings reach the server.
pub fn request(sql: impl Into<String>, caps: &Caps) -> QueryRequest {
    let mut q = QueryRequest::internal(sql, BTreeMap::new()).tag(TAG);
    q.max_rows = MAX_ROWS;
    if caps.settings {
        q.settings
            .insert("log_comment".to_owned(), LOG_COMMENT.to_owned());
    }
    q
}

fn failure_of(basis: &'static str, sql: &str, e: &QueryError) -> Failure {
    let (code, message) = match e {
        QueryError::Server(se) => (
            Some(se.name.clone().unwrap_or_else(|| se.code.to_string())),
            se.message.lines().next().unwrap_or_default().to_owned(),
        ),
        other => (None, other.to_string()),
    };
    Failure {
        basis,
        sql: sql.to_owned(),
        code,
        message,
    }
}

async fn read<T: DeserializeOwned>(
    t: &dyn QueryTransport,
    caps: &Caps,
    basis: &'static str,
    sql: String,
) -> Result<Vec<T>, Failure> {
    let rs = collect(t, request(sql.clone(), caps))
        .await
        .map_err(|e| failure_of(basis, &sql, &e))?;
    super::source::decode(&rs).map_err(|e| Failure {
        basis,
        sql,
        code: None,
        message: e.message().to_owned(),
    })
}

fn epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// One sample: the probe if it has not run, then every available basis.
async fn sample(t: &dyn QueryTransport, job: &Job, id: TargetId, target: &Target) -> Msg {
    let caps = t.capabilities();
    let mut failures = Vec::new();
    let mut probed = None;
    let available = match job.probed {
        Some(a) => a,
        None => {
            let tables = read::<NameRow>(t, &caps, "probe", sql::PROBE_TABLES.to_owned()).await;
            let setting = read::<ValueRow>(t, &caps, "probe", sql::PROBE_SETTING.to_owned()).await;
            match tables {
                Ok(names) => {
                    let value = setting
                        .ok()
                        .and_then(|v| v.into_iter().next())
                        .map(|v| v.value);
                    let a = Availability::from_probe(
                        names.iter().map(|n| n.name.as_str()),
                        value.as_deref(),
                    );
                    probed = Some(a);
                    a
                }
                Err(f) => {
                    return Msg::Sample {
                        target: id,
                        window: job.window,
                        probed: None,
                        result: Err(format!(
                            "{}: couldn't read system.tables: {}",
                            target.display_name, f.message
                        )),
                        failures: Vec::new(),
                    };
                }
            }
        }
    };
    let on = |b: &'static str, avail: bool| avail && !job.failed.contains(b);
    let (cloud, m) = (job.cloud, job.window.minutes());
    let mut rows = MetricRows {
        window_secs: m * 60,
        sampled_at_ms: epoch_ms(),
        available: Availability {
            part_log: on("part_log", available.part_log),
            query_views_log: on("query_views_log", available.query_views_log),
            kafka_consumers: on("kafka_consumers", available.kafka_consumers),
            s3queue: on("s3queue", available.s3queue),
            azure_queue: on("azure_queue", available.azure_queue),
        },
        ..MetricRows::default()
    };
    macro_rules! basis {
        ($flag:ident, $name:literal, $sql:expr, $field:ident, $ty:ty) => {
            if rows.available.$flag {
                match read::<$ty>(t, &caps, $name, $sql).await {
                    Ok(v) => rows.$field.extend(v),
                    Err(f) => {
                        rows.available.$flag = false;
                        failures.push(f);
                    }
                }
            }
        };
    }
    basis!(
        part_log,
        "part_log",
        sql::parts(cloud, m),
        parts,
        PartLogRow
    );
    basis!(
        query_views_log,
        "query_views_log",
        sql::views(cloud, m),
        views,
        ViewLogRow
    );
    basis!(
        kafka_consumers,
        "kafka_consumers",
        sql::kafka(cloud),
        kafka,
        KafkaConsumerRow
    );
    basis!(
        s3queue,
        "s3queue",
        sql::queue(cloud, m, false),
        queues,
        QueueFileRow
    );
    basis!(
        azure_queue,
        "azure_queue",
        sql::queue(cloud, m, true),
        queues,
        QueueFileRow
    );
    // Not logs: always read, and a failure (older servers have no view_refreshes) is quiet.
    for (b, q) in [
        ("view_refreshes", sql::refreshes(cloud)),
        ("dictionaries", sql::dictionaries(cloud)),
    ] {
        if job.failed.contains(b) {
            continue;
        }
        let r = if b == "view_refreshes" {
            read::<RefreshMetricRow>(t, &caps, b, q)
                .await
                .map(|v| rows.refreshes = v)
        } else {
            read::<DictionaryMetricRow>(t, &caps, b, q)
                .await
                .map(|v| rows.dictionaries = v)
        };
        if let Err(f) = r {
            failures.push(f);
        }
    }
    Msg::Sample {
        target: id,
        window: job.window,
        probed,
        result: Ok(rows),
        failures,
    }
}

/// The metric SQL, pure.
#[path = "metrics_sql.rs"]
pub mod sql;

#[cfg(test)]
#[path = "metrics_tests.rs"]
pub(crate) mod tests;
