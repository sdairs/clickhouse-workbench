//! Throughput and errors on lineage edges (WB-038): [`overlay`] turns a [`Graph`] and the latest
//! [`MetricRows`] (with the previous sample, for counter deltas) into per-edge and per-node metrics.
//! Pure, like the rest of the crate: the app runs the SQL and hands the rows in.
//!
//! Bases, best first: an MV's own `system.query_views_log` rows for `Triggers` (rows read, which is
//! right for Null and Kafka sources that have no parts) and `WritesTo` (rows written, errors, p95);
//! `system.view_refreshes` for a refreshable MV's `WritesTo` (rows per refresh, not a rate);
//! `system.kafka_consumers` counter deltas for `Consumes` into a Kafka table; the S3Queue / AzureQueue
//! metadata cache for `Consumes` into a queue table; and the destination's `NewPart` rows in
//! `system.part_log` for any other data edge into a table. Reference edges (`Reads`, `Lookup`,
//! `LoadsFrom`, `DependsOn`, `Unions`, `InnerStorage`) carry no rows and get no metrics.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};

use crate::ids;
use crate::model::{EdgeId, EdgeKind, Graph, Node, NodeId, NodeKind, TableRow};

/// Exception text kept for the inspector.
pub const EXCEPTION_CHARS: usize = 2000;

/// One sample of every metric basis, as the app read it.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct MetricRows {
    pub window_secs: u32,
    /// When the sample was read (Unix ms): the clock for counter deltas.
    pub sampled_at_ms: i64,
    pub available: Availability,
    pub parts: Vec<PartLogRow>,
    pub views: Vec<ViewLogRow>,
    pub kafka: Vec<KafkaConsumerRow>,
    pub queues: Vec<QueueFileRow>,
    pub refreshes: Vec<RefreshMetricRow>,
    pub dictionaries: Vec<DictionaryMetricRow>,
}

/// Which bases the probe found (and runtime failures have not taken away).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Availability {
    pub part_log: bool,
    /// The table exists and `log_query_views` is on: both are needed.
    pub query_views_log: bool,
    pub kafka_consumers: bool,
    pub s3queue: bool,
    pub azure_queue: bool,
}

impl Availability {
    /// From the probe: the `system` tables found, and `log_query_views`' value (`None` when the
    /// setting is unknown, which counts as its default, 1).
    pub fn from_probe<'a>(
        tables: impl IntoIterator<Item = &'a str>,
        log_query_views: Option<&str>,
    ) -> Self {
        let names: Vec<&str> = tables.into_iter().collect();
        let has = |n: &str| names.contains(&n);
        let views_on = log_query_views.is_none_or(|v| v.trim() != "0");
        Availability {
            part_log: has("part_log"),
            query_views_log: has("query_views_log") && views_on,
            kafka_consumers: has("kafka_consumers"),
            s3queue: has("s3queue_metadata_cache") && has("s3_queue_settings"),
            azure_queue: has("azure_queue_metadata_cache") && has("azure_queue_settings"),
        }
    }
}

/// `system.part_log`, `NewPart` events grouped by table.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct PartLogRow {
    pub database: String,
    pub table: String,
    #[serde(deserialize_with = "de_u64")]
    pub rows: u64,
    #[serde(deserialize_with = "de_u64")]
    pub bytes: u64,
    #[serde(deserialize_with = "de_u64")]
    pub parts: u64,
    #[serde(deserialize_with = "de_u64")]
    pub failed_parts: u64,
    pub last_insert: String,
}

/// `system.query_views_log` grouped by view. `view_name` and `view_target` are `db.name`, with
/// names holding `.` backtick-quoted (`mart.`.inner_id.<uuid>``).
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct ViewLogRow {
    pub view_name: String,
    pub view_type: String,
    pub view_target: String,
    #[serde(deserialize_with = "de_u64")]
    pub runs: u64,
    #[serde(deserialize_with = "de_u64")]
    pub read_rows: u64,
    #[serde(deserialize_with = "de_u64")]
    pub written_rows: u64,
    #[serde(deserialize_with = "de_u64")]
    pub written_bytes: u64,
    #[serde(deserialize_with = "de_f64")]
    pub p95_ms: f64,
    #[serde(deserialize_with = "de_u64")]
    pub errors: u64,
    pub last_exception: String,
    pub last_run: String,
}

/// One `system.kafka_consumers` row.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct KafkaConsumerRow {
    pub database: String,
    pub table: String,
    pub consumer_id: String,
    #[serde(deserialize_with = "de_u64")]
    pub num_messages_read: u64,
    #[serde(deserialize_with = "de_u64")]
    pub num_commits: u64,
    pub last_poll_time: String,
    pub last_commit_time: String,
    #[serde(deserialize_with = "de_u64")]
    pub is_currently_used: u64,
    #[serde(deserialize_with = "de_u64")]
    pub exception_count: u64,
    pub last_exception: String,
}

/// One file in an S3Queue / AzureQueue metadata cache, joined to its table.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct QueueFileRow {
    pub database: String,
    pub table: String,
    pub file_name: String,
    #[serde(deserialize_with = "de_u64")]
    pub rows_processed: u64,
    pub status: String,
    pub processing_end_time: Option<String>,
    pub exception: String,
}

/// One `system.view_refreshes` row, with what the metrics read beyond WB-035's.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct RefreshMetricRow {
    pub database: String,
    pub view: String,
    pub status: String,
    #[serde(deserialize_with = "de_opt_u64")]
    pub last_success_duration_ms: Option<u64>,
    #[serde(deserialize_with = "de_u64")]
    pub written_rows: u64,
    pub next_refresh_time: Option<String>,
    pub exception: String,
}

/// One `system.dictionaries` row: last load and its duration.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct DictionaryMetricRow {
    pub database: String,
    pub name: String,
    pub status: String,
    pub last_update: String,
    #[serde(deserialize_with = "de_f64")]
    pub loading_duration: f64,
    pub last_exception: String,
}

/// What an edge's numbers came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub enum MetricBasis {
    ViewsLog,
    PartLog,
    KafkaDelta,
    QueueFiles,
    Refresh,
    Unavailable,
}

impl MetricBasis {
    /// The system table behind it (the inspector's "Basis").
    pub fn table(self) -> &'static str {
        match self {
            MetricBasis::ViewsLog => "system.query_views_log",
            MetricBasis::PartLog => "system.part_log",
            MetricBasis::KafkaDelta => "system.kafka_consumers",
            MetricBasis::QueueFiles => "queue metadata cache",
            MetricBasis::Refresh => "system.view_refreshes",
            MetricBasis::Unavailable => "no basis",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct EdgeMetrics {
    pub rows_per_sec: Option<f64>,
    /// A refreshable MV's last refresh: rows, not a rate.
    pub rows_per_refresh: Option<u64>,
    pub bytes_per_sec: Option<f64>,
    /// Queue files finished in the window.
    pub files: Option<u64>,
    pub errors: u64,
    pub p95_ms: Option<f64>,
    pub last_exception: Option<String>,
    pub basis: MetricBasis,
}

impl EdgeMetrics {
    fn none(basis: MetricBasis) -> Self {
        EdgeMetrics {
            rows_per_sec: None,
            rows_per_refresh: None,
            bytes_per_sec: None,
            files: None,
            errors: 0,
            p95_ms: None,
            last_exception: None,
            basis,
        }
    }

    /// The edge's label chip: a rate, or rows per refresh (`12k/refresh`).
    pub fn label(&self) -> String {
        match self.rows_per_refresh {
            Some(n) => format!("{}/refresh", compact(n as f64)),
            None => format_rate(self.rows_per_sec),
        }
    }

    /// The edge's stroke width.
    pub fn width(&self) -> f32 {
        edge_width(
            self.rows_per_sec
                .or(self.rows_per_refresh.map(|n| n as f64 / 3600.0)),
        )
    }
}

/// A refreshable MV's card line: `every 1h · last 2.1 s · next 13:00`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RefreshBadge {
    pub schedule: Option<String>,
    pub last_ms: Option<u64>,
    pub next: Option<String>,
    pub status: String,
    pub written_rows: u64,
    pub exception: Option<String>,
}

impl RefreshBadge {
    pub fn text(&self) -> String {
        let mut parts = Vec::new();
        if let Some(s) = &self.schedule {
            parts.push(short_schedule(s));
        }
        if let Some(ms) = self.last_ms {
            parts.push(format!("last {}", format_ms(ms)));
        }
        if let Some(n) = self.next.as_deref().and_then(clock) {
            parts.push(format!("next {n}"));
        }
        if parts.is_empty() {
            self.status.to_lowercase()
        } else {
            parts.join(" · ")
        }
    }
}

/// A dictionary's last load.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DictionaryBadge {
    pub status: String,
    pub last_update: Option<String>,
    pub loading_secs: f64,
    pub exception: Option<String>,
}

impl DictionaryBadge {
    pub fn text(&self) -> String {
        match self.last_update.as_deref().and_then(clock) {
            Some(t) => format!(
                "updated {t} · {}",
                format_ms((self.loading_secs * 1000.0).round() as u64)
            ),
            None => self.status.to_lowercase(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct NodeMetrics {
    pub inserted_rows_per_sec: Option<f64>,
    pub last_insert: Option<String>,
    pub refresh: Option<RefreshBadge>,
    pub dictionary: Option<DictionaryBadge>,
    pub errors: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Overlay {
    pub edges: BTreeMap<EdgeId, EdgeMetrics>,
    pub nodes: BTreeMap<NodeId, NodeMetrics>,
    pub available: Availability,
}

/// `12.3k/s`, `210/s`, `<1/s`, `0/s`, or `—` (no basis).
pub fn format_rate(rows_per_sec: Option<f64>) -> String {
    match rows_per_sec {
        None => "—".into(),
        Some(r) if !r.is_finite() || r <= 0.0 => "0/s".into(),
        Some(r) if r < 1.0 => "<1/s".into(),
        Some(r) => format!("{}/s", compact(r)),
    }
}

/// `210`, `12.3k`, `123k`, `4.5M`, `1.2G`.
pub fn compact(v: f64) -> String {
    let (v, unit) = if v >= 1e9 {
        (v / 1e9, "G")
    } else if v >= 1e6 {
        (v / 1e6, "M")
    } else if v >= 1e3 {
        (v / 1e3, "k")
    } else {
        return format!("{}", v.round() as u64);
    };
    if v >= 100.0 {
        format!("{}{unit}", v.round() as u64)
    } else {
        let s = format!("{v:.1}");
        format!("{}{unit}", s.strip_suffix(".0").unwrap_or(&s))
    }
}

/// Stroke width: 1.5 pt at 1 row/s and below, growing with `log10` to 5 pt at 1M rows/s.
pub fn edge_width(rows_per_sec: Option<f64>) -> f32 {
    let r = rows_per_sec.unwrap_or(0.0);
    if r <= 1.0 || !r.is_finite() {
        return 1.5;
    }
    let t = (r.log10() / 6.0).clamp(0.0, 1.0) as f32;
    1.5 + 3.5 * t
}

/// `37 ms`, `2.1 s`.
pub fn format_ms(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else {
        format!("{:.1} s", ms as f64 / 1000.0)
    }
}

/// `HH:MM` from `YYYY-MM-DD HH:MM:SS`.
pub fn clock(t: &str) -> Option<String> {
    let time = t.trim().split([' ', 'T']).nth(1)?;
    let hm: String = time.chars().take(5).collect();
    (hm.len() == 5 && !t.starts_with("1970-01-01")).then_some(hm)
}

/// `EVERY 1 HOUR` → `every 1h`; `AFTER 30 MINUTE` → `after 30min`.
pub fn short_schedule(s: &str) -> String {
    let unit = |w: &str| match w.trim_end_matches('s') {
        "second" => Some("s"),
        "minute" => Some("min"),
        "hour" => Some("h"),
        "day" => Some("d"),
        "week" => Some("w"),
        "month" => Some("mo"),
        "year" => Some("y"),
        _ => None,
    };
    let lower = s.to_lowercase();
    let mut out: Vec<String> = Vec::new();
    for w in lower.split_whitespace() {
        match (unit(w), out.last_mut()) {
            (Some(u), Some(prev)) if prev.chars().all(|c| c.is_ascii_digit()) => prev.push_str(u),
            _ => out.push(w.to_owned()),
        }
    }
    out.join(" ")
}

/// `db.name` → its parts; a part in backticks may hold `.` (and doubled backticks).
pub fn split_qualified(s: &str) -> Option<(String, String)> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut chars = s.chars().peekable();
    let mut quoted = false;
    while let Some(c) = chars.next() {
        match c {
            '`' if quoted && chars.peek() == Some(&'`') => {
                chars.next();
                cur.push('`');
            }
            '`' => quoted = !quoted,
            '.' if !quoted => parts.push(std::mem::take(&mut cur)),
            c => cur.push(c),
        }
    }
    parts.push(cur);
    match parts.as_slice() {
        [db, name] if !db.is_empty() && !name.is_empty() => Some((db.clone(), name.clone())),
        _ => None,
    }
}

fn is_inner(name: &str) -> bool {
    name.starts_with(".inner_id.") || name.starts_with(".inner.")
}

/// Rewrites part rows of hidden inner tables (`.inner_id.<uuid>`, `.inner.<name>`, or an MV's
/// `target_table` inner name) to their MV, using the `system.tables` rows the graph came from.
/// Rows for the same MV are merged. Refresh scratch tables (`.tmp.inner*`) are dropped.
pub fn attribute_inner(rows: &mut MetricRows, tables: &[TableRow]) {
    let mut owner: BTreeMap<(String, String), String> = BTreeMap::new();
    for t in tables.iter().filter(|t| t.engine == "MaterializedView") {
        let db = t
            .target_database
            .clone()
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| t.database.clone());
        owner.insert(
            (t.database.clone(), format!(".inner_id.{}", t.uuid)),
            t.name.clone(),
        );
        owner.insert(
            (t.database.clone(), format!(".inner.{}", t.name)),
            t.name.clone(),
        );
        if let Some(target) = t.target_table.as_deref().filter(|x| is_inner(x)) {
            owner.insert((db, target.to_owned()), t.name.clone());
        }
    }
    let mut merged: Vec<PartLogRow> = Vec::new();
    for mut r in std::mem::take(&mut rows.parts) {
        if r.table.starts_with(".tmp.inner") {
            continue;
        }
        if let Some(mv) = owner.get(&(r.database.clone(), r.table.clone())) {
            r.table = mv.clone();
        }
        match merged
            .iter_mut()
            .find(|m| m.database == r.database && m.table == r.table)
        {
            Some(m) => {
                m.rows += r.rows;
                m.bytes += r.bytes;
                m.parts += r.parts;
                m.failed_parts += r.failed_parts;
                if r.last_insert > m.last_insert {
                    m.last_insert = r.last_insert;
                }
            }
            None => merged.push(r),
        }
    }
    rows.parts = merged;
}

fn exception(text: &str) -> Option<String> {
    let t = text.trim();
    (!t.is_empty()).then(|| ids::sanitize_text_to(t, EXCEPTION_CHARS))
}

/// Indexes over one sample, keyed by `NodeId`.
struct Index<'a> {
    window: f64,
    parts: BTreeMap<NodeId, &'a PartLogRow>,
    views: BTreeMap<NodeId, &'a ViewLogRow>,
    refreshes: BTreeMap<NodeId, &'a RefreshMetricRow>,
    dictionaries: BTreeMap<NodeId, &'a DictionaryMetricRow>,
}

impl<'a> Index<'a> {
    fn new(g: &Graph, m: &'a MetricRows) -> Self {
        // Inner tables the views log names as a target map to the view that writes them.
        let mut inner: BTreeMap<NodeId, NodeId> = BTreeMap::new();
        let resolve = |db: &str, name: &str, inner: &BTreeMap<NodeId, NodeId>| {
            let id = ids::table(db, name);
            if let Some(owner) = inner.get(&id) {
                return owner.clone();
            }
            match name.strip_prefix(".inner.") {
                Some(mv) if g.node(&id).is_none() => ids::table(db, mv),
                _ => id,
            }
        };
        for v in &m.views {
            if let (Some((vd, vn)), Some((td, tn))) = (
                split_qualified(&v.view_name),
                split_qualified(&v.view_target),
            ) && is_inner(&tn)
            {
                inner.insert(ids::table(&td, &tn), ids::table(&vd, &vn));
            }
        }
        let mut views = BTreeMap::new();
        for v in &m.views {
            if let Some((d, n)) = split_qualified(&v.view_name) {
                views.insert(ids::table(&d, &n), v);
            }
        }
        Index {
            window: f64::from(m.window_secs.max(1)),
            parts: m
                .parts
                .iter()
                .filter(|p| !p.table.starts_with(".tmp.inner"))
                .map(|p| (resolve(&p.database, &p.table, &inner), p))
                .collect(),
            views,
            refreshes: m
                .refreshes
                .iter()
                .map(|r| (ids::table(&r.database, &r.view), r))
                .collect(),
            dictionaries: m
                .dictionaries
                .iter()
                .map(|d| {
                    let id = if d.database.is_empty() {
                        ids::config_dictionary(&d.name)
                    } else {
                        ids::table(&d.database, &d.name)
                    };
                    (id, d)
                })
                .collect(),
        }
    }
}

fn engine_is(n: &Node, e: &str) -> bool {
    n.engine
        .as_deref()
        .is_some_and(|x| x.eq_ignore_ascii_case(e))
}

/// Edges and nodes with their metrics. Edges with no basis show `—`; reference edges are left out.
pub fn overlay(graph: &Graph, now: &MetricRows, previous: Option<&MetricRows>) -> Overlay {
    let ix = Index::new(graph, now);
    let av = now.available;
    let mut edges = BTreeMap::new();
    for e in &graph.edges {
        let (Some(from), Some(to)) = (graph.node(&e.from), graph.node(&e.to)) else {
            continue;
        };
        let m = match e.kind {
            EdgeKind::Reads
            | EdgeKind::Lookup
            | EdgeKind::LoadsFrom
            | EdgeKind::DependsOn
            | EdgeKind::Unions
            | EdgeKind::InnerStorage => continue,
            EdgeKind::Triggers if to.kind == NodeKind::MaterializedView => {
                if av.query_views_log {
                    let mut m = EdgeMetrics::none(MetricBasis::ViewsLog);
                    let v = ix.views.get(&to.id);
                    m.rows_per_sec = Some(v.map_or(0.0, |v| v.read_rows as f64 / ix.window));
                    m
                } else {
                    EdgeMetrics::none(MetricBasis::Unavailable)
                }
            }
            EdgeKind::WritesTo if from.kind == NodeKind::RefreshableView => {
                match ix.refreshes.get(&from.id) {
                    Some(r) => {
                        let mut m = EdgeMetrics::none(MetricBasis::Refresh);
                        m.rows_per_refresh = Some(r.written_rows);
                        m.last_exception = exception(&r.exception);
                        m.errors = u64::from(m.last_exception.is_some());
                        m
                    }
                    None => EdgeMetrics::none(MetricBasis::Unavailable),
                }
            }
            EdgeKind::WritesTo if from.kind == NodeKind::MaterializedView && av.query_views_log => {
                let mut m = EdgeMetrics::none(MetricBasis::ViewsLog);
                let v = ix.views.get(&from.id);
                m.rows_per_sec = Some(v.map_or(0.0, |v| v.written_rows as f64 / ix.window));
                m.bytes_per_sec = Some(v.map_or(0.0, |v| v.written_bytes as f64 / ix.window));
                if let Some(v) = v {
                    m.errors = v.errors;
                    m.p95_ms = Some(v.p95_ms);
                    m.last_exception = exception(&v.last_exception);
                }
                m
            }
            EdgeKind::Consumes if to.kind == NodeKind::StreamSource && engine_is(to, "Kafka") => {
                if av.kafka_consumers {
                    kafka(to, now, previous)
                } else {
                    EdgeMetrics::none(MetricBasis::Unavailable)
                }
            }
            EdgeKind::Consumes if to.kind == NodeKind::QueueSource => {
                let on = if engine_is(to, "AzureQueue") {
                    av.azure_queue
                } else {
                    av.s3queue
                };
                if on {
                    queue(to, now, ix.window)
                } else {
                    EdgeMetrics::none(MetricBasis::Unavailable)
                }
            }
            _ => into_table(to, &ix, av),
        };
        edges.insert(e.id.clone(), m);
    }
    // MVs with a `TO` table store nothing themselves: no insert badge.
    let writes: std::collections::BTreeSet<&NodeId> = graph
        .edges
        .iter()
        .filter(|e| e.kind == EdgeKind::WritesTo)
        .map(|e| &e.from)
        .collect();
    let mut nodes = BTreeMap::new();
    for n in &graph.nodes {
        let stores = n.kind == NodeKind::Table
            || (n.kind == NodeKind::MaterializedView && !writes.contains(&n.id));
        if let Some(m) = node_metrics(n, &ix, av, stores) {
            nodes.insert(n.id.clone(), m);
        }
    }
    Overlay {
        edges,
        nodes,
        available: av,
    }
}

/// The destination's `NewPart` rows, for data edges with no better basis.
fn into_table(to: &Node, ix: &Index<'_>, av: Availability) -> EdgeMetrics {
    if !av.part_log || !matches!(to.kind, NodeKind::Table | NodeKind::MaterializedView) {
        return EdgeMetrics::none(MetricBasis::Unavailable);
    }
    let mut m = EdgeMetrics::none(MetricBasis::PartLog);
    let p = ix.parts.get(&to.id);
    m.rows_per_sec = Some(p.map_or(0.0, |p| p.rows as f64 / ix.window));
    m.bytes_per_sec = Some(p.map_or(0.0, |p| p.bytes as f64 / ix.window));
    m.errors = p.map_or(0, |p| p.failed_parts);
    m
}

fn consumers<'a>(m: &'a MetricRows, n: &Node) -> Vec<&'a KafkaConsumerRow> {
    let db = n.database.as_deref().unwrap_or_default();
    let mut v: Vec<_> = m
        .kafka
        .iter()
        .filter(|c| c.database == db && c.table == n.name)
        .collect();
    v.sort_by(|a, b| a.consumer_id.cmp(&b.consumer_id));
    v
}

/// Δ`num_messages_read` / Δt over the table's consumers: none on the first sample, or when the
/// sum went backwards (a restart).
fn kafka(n: &Node, now: &MetricRows, previous: Option<&MetricRows>) -> EdgeMetrics {
    let mut m = EdgeMetrics::none(MetricBasis::KafkaDelta);
    let cur = consumers(now, n);
    m.errors = cur.iter().map(|c| c.exception_count).sum();
    m.last_exception = cur.iter().rev().find_map(|c| exception(&c.last_exception));
    let Some(prev) = previous else {
        return m;
    };
    let before = consumers(prev, n);
    let dt = (now.sampled_at_ms - prev.sampled_at_ms) as f64 / 1000.0;
    if cur.is_empty() || before.is_empty() || dt <= 0.0 {
        return m;
    }
    let sum = |v: &[&KafkaConsumerRow]| v.iter().map(|c| c.num_messages_read).sum::<u64>();
    let (a, b) = (sum(&before), sum(&cur));
    if b >= a {
        m.rows_per_sec = Some((b - a) as f64 / dt);
    }
    m
}

/// Files finished in the window: rows processed per second, failed files as errors.
fn queue(n: &Node, now: &MetricRows, window: f64) -> EdgeMetrics {
    let db = n.database.as_deref().unwrap_or_default();
    let files: Vec<&QueueFileRow> = now
        .queues
        .iter()
        .filter(|f| f.database == db && f.table == n.name)
        .collect();
    let mut m = EdgeMetrics::none(MetricBasis::QueueFiles);
    let failed: Vec<&&QueueFileRow> = files
        .iter()
        .filter(|f| f.status.eq_ignore_ascii_case("Failed"))
        .collect();
    m.files = Some(files.len() as u64 - failed.len() as u64);
    m.rows_per_sec = Some(files.iter().map(|f| f.rows_processed).sum::<u64>() as f64 / window);
    m.errors = failed.len() as u64;
    m.last_exception = failed
        .iter()
        .max_by(|a, b| a.processing_end_time.cmp(&b.processing_end_time))
        .and_then(|f| exception(&f.exception));
    m
}

fn node_metrics(n: &Node, ix: &Index<'_>, av: Availability, stores: bool) -> Option<NodeMetrics> {
    let mut m = NodeMetrics::default();
    let mut any = false;
    if av.part_log && stores {
        let p = ix.parts.get(&n.id);
        m.inserted_rows_per_sec = Some(p.map_or(0.0, |p| p.rows as f64 / ix.window));
        m.last_insert = p.map(|p| p.last_insert.clone()).filter(|t| !t.is_empty());
        m.errors += p.map_or(0, |p| p.failed_parts);
        any = true;
    }
    if av.query_views_log
        && n.kind == NodeKind::MaterializedView
        && let Some(v) = ix.views.get(&n.id)
    {
        m.errors += v.errors;
        any = true;
    }
    if n.kind == NodeKind::RefreshableView
        && let Some(r) = ix.refreshes.get(&n.id)
    {
        let exception = exception(&r.exception);
        m.errors += u64::from(exception.is_some());
        m.refresh = Some(RefreshBadge {
            schedule: n.detail.get("schedule").cloned(),
            last_ms: r.last_success_duration_ms,
            next: r.next_refresh_time.clone().filter(|t| !t.is_empty()),
            status: r.status.clone(),
            written_rows: r.written_rows,
            exception,
        });
        any = true;
    }
    if n.kind == NodeKind::Dictionary
        && let Some(d) = ix.dictionaries.get(&n.id)
    {
        let exception = exception(&d.last_exception);
        m.errors += u64::from(exception.is_some());
        m.dictionary = Some(DictionaryBadge {
            status: d.status.clone(),
            last_update: Some(d.last_update.clone()).filter(|t| !t.is_empty()),
            loading_secs: d.loading_duration,
            exception,
        });
        any = true;
    }
    any.then_some(m)
}

/// A number or a numeric string (64-bit integers may arrive quoted); null and junk read as 0.
fn de_u64<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    Ok(de_opt_u64(d)?.unwrap_or(0))
}

fn de_opt_u64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum N {
        U(u64),
        I(i64),
        F(f64),
        S(String),
        B(bool),
    }
    Ok(match Option::<N>::deserialize(d)? {
        None => None,
        Some(N::U(u)) => Some(u),
        Some(N::I(i)) => u64::try_from(i).ok(),
        Some(N::F(f)) if f.is_finite() && f >= 0.0 => Some(f as u64),
        Some(N::F(_)) => None,
        Some(N::S(s)) => s.trim().parse().ok(),
        Some(N::B(b)) => Some(u64::from(b)),
    })
}

fn de_f64<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum N {
        F(f64),
        S(String),
    }
    Ok(match Option::<N>::deserialize(d)? {
        Some(N::F(f)) if f.is_finite() => f,
        Some(N::S(s)) => s.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    })
}
