//! What the server recorded for a finished query (WB-031): its `system.query_log` row, looked up
//! by `query_id` ([`lookup`]) or, for Query API runs that have no ClickHouse query id, by the
//! statement's normalized hash ([`lookup_by_text`]). No UI.
//!
//! `system.query_log` is written by a background flush (`flush_interval_milliseconds`, 7.5 s by
//! default), so the row is usually absent right after a query. [`flush_policy`]: a local,
//! non-`prod` target runs `SYSTEM FLUSH LOGS` once, then looks up; every other target never
//! flushes (it needs the privilege and forces writes on a shared server) and polls on
//! [`POLL_SCHEDULE`]. Cloud targets read `clusterAllReplicas(default, system.query_log)`: the
//! query may have run on another replica. The time predicates let the server prune
//! `query_log`'s `event_date` partitions.
//!
//! A server without a `query_log` section in its config has no `system.query_log` table at all
//! (clickhousectl's own local servers, as of 0.5.1): [`is_missing_table`] tells that error apart.

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use wb_core::TargetId;
use wb_core::model::EnvTag;

use crate::error::QueryError;
use crate::explain::{cell_text, cell_u64};
use crate::lex::quote_string;
use crate::result::{CellRef, ResultSet};
use crate::transport::{Caps, QueryRequest, QueryTransport, collect};

/// The marker kind of every Stats request (`/* chwb:stats */`).
pub const TAG: &str = "stats";
/// The waits before each lookup when the log is not flushed (≈ 15 s in all).
pub const POLL_SCHEDULE: [Duration; 4] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
];
pub const FLUSH: &str = "SYSTEM FLUSH LOGS";
pub const LOG_QUERIES: &str = "SELECT value FROM system.settings WHERE name = 'log_queries'";
pub const PEAK_PROBE: &str = "SELECT count() AS n FROM system.columns WHERE database = 'system' AND table = 'query_log' AND name = 'peak_threads_usage'";
/// Every event with its description; `system_events_show_zero_values = 1` (sent as a setting)
/// lists events that have not happened yet on this server too.
pub const EVENTS: &str = "SELECT name, description FROM system.events";
const COLUMNS: &str = "type, event_time_microseconds, query_duration_ms, read_rows, read_bytes, written_rows, written_bytes, result_rows, result_bytes, memory_usage, exception_code, exception, query_kind, databases, tables, used_functions, ProfileEvents, Settings";
const BY_ID: &str = "WHERE event_date >= toDate({started:DateTime}) - 1 AND event_time >= {started:DateTime} - INTERVAL 1 MINUTE AND query_id = {qid:String} AND type IN ('QueryFinish', 'ExceptionWhileProcessing', 'ExceptionBeforeStart') ORDER BY event_time_microseconds DESC LIMIT 1";
const BY_TEXT: &str = "WHERE event_date >= toDate({from:DateTime}) - 1 AND event_time >= {from:DateTime} - INTERVAL 1 MINUTE AND event_time <= {to:DateTime} + INTERVAL 1 MINUTE AND type = 'QueryFinish' AND user = currentUser() AND normalized_query_hash = normalizedQueryHash({sql:String}) ORDER BY event_time_microseconds DESC LIMIT 1";

/// ProfileEvents shown first, in this order, when present.
pub const PINNED_EVENTS: [&str; 13] = [
    "SelectedParts",
    "SelectedRanges",
    "SelectedMarks",
    "SelectedRows",
    "SelectedBytes",
    "ReadCompressedBytes",
    "OSReadBytes",
    "MarkCacheHits",
    "MarkCacheMisses",
    "RealTimeMicroseconds",
    "UserTimeMicroseconds",
    "SystemTimeMicroseconds",
    "NetworkSendBytes",
];

/// One finished query's `system.query_log` row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QueryLogRow {
    /// `type`: `QueryFinish`, `ExceptionWhileProcessing` or `ExceptionBeforeStart`.
    pub kind: String,
    pub duration_ms: u64,
    pub read_rows: u64,
    pub read_bytes: u64,
    pub written_rows: u64,
    pub written_bytes: u64,
    pub result_rows: u64,
    pub result_bytes: u64,
    /// `memory_usage`: the query's peak.
    pub memory: u64,
    pub exception_code: i32,
    pub exception: String,
    pub query_kind: String,
    pub databases: Vec<String>,
    pub tables: Vec<String>,
    pub functions: Vec<String>,
    pub profile_events: Vec<(String, u64)>,
    /// Settings changed for the query.
    pub settings: Vec<(String, String)>,
    /// `peak_threads_usage`, where the server has the column.
    pub peak_threads: Option<u64>,
}

impl QueryLogRow {
    pub fn finished(&self) -> bool {
        self.kind == "QueryFinish"
    }
}

/// Whether to flush the log before looking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlushPolicy {
    /// `SYSTEM FLUSH LOGS`, then one lookup.
    FlushFirst,
    /// Never flush: look up on [`POLL_SCHEDULE`].
    PollOnly,
}

/// `FlushFirst` only for a local ClickHouse server that is not tagged `prod` (D-12: nothing
/// writes to prod as a side effect).
pub fn flush_policy(target: &TargetId, env: Option<&EnvTag>) -> FlushPolicy {
    match (target, env) {
        (_, Some(EnvTag::Prod)) => FlushPolicy::PollOnly,
        (TargetId::LocalClickHouse { .. }, _) => FlushPolicy::FlushFirst,
        _ => FlushPolicy::PollOnly,
    }
}

fn from(cluster: bool) -> &'static str {
    if cluster {
        "clusterAllReplicas(default, system.query_log)"
    } else {
        "system.query_log"
    }
}

fn select(cluster: bool, peak: bool, filter: &str) -> String {
    let peak = if peak { ", peak_threads_usage" } else { "" };
    format!("SELECT {COLUMNS}{peak} FROM {} {filter}", from(cluster))
}

/// The lookup by `query_id` (`{qid:String}`, `{started:DateTime}`).
pub fn lookup_sql(cluster: bool, peak: bool) -> String {
    select(cluster, peak, BY_ID)
}

/// The lookup by text (`{sql:String}`, `{from:DateTime}`, `{to:DateTime}`).
pub fn by_text_sql(cluster: bool, peak: bool) -> String {
    select(cluster, peak, BY_TEXT)
}

/// Unix seconds of `t` (0 before the epoch).
pub fn unix_secs(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// A parameter value for [`request`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Param {
    Str(String),
    /// Unix seconds, for a `{name:DateTime}`.
    Time(u64),
}

/// A Stats request for `sql` with `params`: as `param_<name>` where the transport takes
/// parameters, inlined as literals where it does not (the Query API).
pub fn request(caps: Caps, sql: &str, params: &[(&str, Param)]) -> QueryRequest {
    if caps.params {
        let map: BTreeMap<String, String> = params
            .iter()
            .map(|(k, v)| {
                let v = match v {
                    Param::Str(s) => crate::catalog::queries::escape_param(s),
                    Param::Time(t) => t.to_string(),
                };
                ((*k).to_owned(), v)
            })
            .collect();
        return QueryRequest::internal(sql, map).tag(TAG);
    }
    let mut out = sql.to_owned();
    for (k, v) in params {
        let (ph, lit) = match v {
            Param::Str(s) => (format!("{{{k}:String}}"), quote_string(s)),
            Param::Time(t) => (format!("{{{k}:DateTime}}"), format!("toDateTime({t})")),
        };
        out = out.replace(&ph, &lit);
    }
    QueryRequest::internal(out, BTreeMap::new()).tag(TAG)
}

/// `SYSTEM FLUSH LOGS`: not read-only (it writes the log tables).
pub fn flush_request() -> QueryRequest {
    let mut q = QueryRequest::internal(FLUSH, BTreeMap::new()).tag(TAG);
    q.readonly = false;
    q
}

/// A server error that says a table does not exist (60 `UNKNOWN_TABLE`): no `query_log`.
pub fn is_missing_table(e: &QueryError) -> bool {
    matches!(e, QueryError::Server(s) if s.code == 60)
}

/// The JSON text of a `Map`/`Array` cell.
fn json(c: CellRef<'_>) -> Value {
    match c {
        CellRef::Json(t) | CellRef::Text(t) => serde_json::from_str(t).unwrap_or(Value::Null),
        _ => Value::Null,
    }
}

fn json_u64(v: &Value) -> u64 {
    match v {
        Value::Number(n) => n.as_u64().unwrap_or(0),
        Value::String(s) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

fn json_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// The first row of a lookup, read by column name; `None` for no rows.
pub fn decode_row(rs: &ResultSet) -> Option<QueryLogRow> {
    if rs.is_empty() {
        return None;
    }
    let col = |name: &str| rs.schema().columns.iter().position(|c| c.name == name);
    let cell = |name: &str| col(name).map_or(CellRef::Null, |c| rs.cell(0, c));
    let num = |name: &str| cell_u64(cell(name));
    let list = |name: &str| match json(cell(name)) {
        Value::Array(a) => a.iter().map(json_str).collect(),
        _ => Vec::new(),
    };
    let map = |name: &str| match json(cell(name)) {
        Value::Object(o) => o.into_iter().collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    let code = match cell("exception_code") {
        CellRef::Int(i) => i32::try_from(i).unwrap_or(0),
        c => i32::try_from(cell_u64(c)).unwrap_or(0),
    };
    Some(QueryLogRow {
        kind: cell_text(cell("type")),
        duration_ms: num("query_duration_ms"),
        read_rows: num("read_rows"),
        read_bytes: num("read_bytes"),
        written_rows: num("written_rows"),
        written_bytes: num("written_bytes"),
        result_rows: num("result_rows"),
        result_bytes: num("result_bytes"),
        memory: num("memory_usage"),
        exception_code: code,
        exception: cell_text(cell("exception")),
        query_kind: cell_text(cell("query_kind")),
        databases: list("databases"),
        tables: list("tables"),
        functions: list("used_functions"),
        profile_events: map("ProfileEvents")
            .into_iter()
            .map(|(k, v)| (k, json_u64(&v)))
            .collect(),
        settings: map("Settings")
            .into_iter()
            .map(|(k, v)| (k, json_str(&v)))
            .collect(),
        peak_threads: col("peak_threads_usage").map(|c| cell_u64(rs.cell(0, c))),
    })
}

/// ProfileEvents for display: the [`PINNED_EVENTS`] present, in that order, then the rest by
/// value, largest first (ties by name).
pub fn order_events(events: &[(String, u64)]) -> Vec<(String, u64)> {
    let mut pinned: Vec<(String, u64)> = PINNED_EVENTS
        .iter()
        .filter_map(|p| events.iter().find(|(n, _)| n == p).cloned())
        .collect();
    let mut rest: Vec<(String, u64)> = events
        .iter()
        .filter(|(n, _)| !PINNED_EVENTS.contains(&n.as_str()))
        .cloned()
        .collect();
    rest.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    pinned.append(&mut rest);
    pinned
}

/// What an event's value counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventUnit {
    Bytes,
    Microseconds,
    Count,
}

/// `…Bytes` events are bytes, `…Microseconds` events time; everything else a count.
pub fn event_unit(name: &str) -> EventUnit {
    if name.ends_with("Bytes") {
        EventUnit::Bytes
    } else if name.ends_with("Microseconds") {
        EventUnit::Microseconds
    } else {
        EventUnit::Count
    }
}

async fn one_row(
    t: &dyn QueryTransport,
    q: QueryRequest,
) -> Result<Option<QueryLogRow>, QueryError> {
    Ok(decode_row(&collect(t, q).await?))
}

/// Whether `query_log` has `peak_threads_usage` (false when the probe fails).
pub async fn has_peak_threads(t: &dyn QueryTransport) -> bool {
    let q = request(t.capabilities(), PEAK_PROBE, &[]);
    match collect(t, q).await {
        Ok(rs) if !rs.is_empty() => cell_u64(rs.cell(0, 0)) > 0,
        _ => false,
    }
}

/// Looks up `qid`'s row: flushes first and looks once (`FlushFirst`; a refused flush falls back
/// to polling), or looks after each wait of [`POLL_SCHEDULE`], calling `on_wait` with the wait
/// before it sleeps. `Ok(None)`: not in the log by the end. `started` is when the run began
/// (the lookup allows a minute before it).
pub async fn lookup(
    t: &dyn QueryTransport,
    qid: &str,
    started: SystemTime,
    cluster: bool,
    policy: FlushPolicy,
    on_wait: impl Fn(Duration),
) -> Result<Option<QueryLogRow>, QueryError> {
    let peak = has_peak_threads(t).await;
    let sql = lookup_sql(cluster, peak);
    let params = [
        ("started", Param::Time(unix_secs(started))),
        ("qid", Param::Str(qid.to_owned())),
    ];
    let q = || request(t.capabilities(), &sql, &params);
    if policy == FlushPolicy::FlushFirst && collect(t, flush_request()).await.is_ok() {
        return one_row(t, q()).await;
    }
    for wait in POLL_SCHEDULE {
        on_wait(wait);
        tokio::time::sleep(wait).await;
        if let Some(row) = one_row(t, q()).await? {
            return Ok(Some(row));
        }
    }
    Ok(None)
}

/// The newest `QueryFinish` of the current user whose normalized hash is `sql`'s, between
/// `from` and `to` (each widened by a minute): for Query API runs, which have no ClickHouse
/// query id. Never flushes.
pub async fn lookup_by_text(
    t: &dyn QueryTransport,
    sql: &str,
    from: SystemTime,
    to: SystemTime,
    cluster: bool,
) -> Result<Option<QueryLogRow>, QueryError> {
    let peak = has_peak_threads(t).await;
    let q = request(
        t.capabilities(),
        &by_text_sql(cluster, peak),
        &[
            ("from", Param::Time(unix_secs(from))),
            ("to", Param::Time(unix_secs(to))),
            ("sql", Param::Str(sql.to_owned())),
        ],
    );
    one_row(t, q).await
}

/// `log_queries` for this user's profile (`true` when the probe cannot tell).
pub async fn log_queries(t: &dyn QueryTransport) -> Result<bool, QueryError> {
    let rs = collect(t, request(t.capabilities(), LOG_QUERIES, &[])).await?;
    Ok(rs.is_empty() || cell_text(rs.cell(0, 0)) != "0")
}

/// Every event's description, by name.
pub async fn event_descriptions(
    t: &dyn QueryTransport,
) -> Result<Vec<(String, String)>, QueryError> {
    let mut q = request(t.capabilities(), EVENTS, &[]);
    q.settings
        .insert("system_events_show_zero_values".into(), "1".into());
    let rs = collect(t, q).await?;
    Ok((0..rs.len())
        .map(|r| (cell_text(rs.cell(r, 0)), cell_text(rs.cell(r, 1))))
        .collect())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn flush_first_only_for_local_non_prod() {
        let local = TargetId::LocalClickHouse {
            project: PathBuf::from("/fixture/acme"),
            name: "default".into(),
        };
        let cloud = TargetId::CloudService {
            org: "o".into(),
            id: "s".into(),
        };
        assert_eq!(flush_policy(&local, None), FlushPolicy::FlushFirst);
        assert_eq!(
            flush_policy(&local, Some(&EnvTag::Dev)),
            FlushPolicy::FlushFirst
        );
        assert_eq!(
            flush_policy(&local, Some(&EnvTag::Prod)),
            FlushPolicy::PollOnly
        );
        assert_eq!(flush_policy(&cloud, None), FlushPolicy::PollOnly);
        assert_eq!(
            flush_policy(&cloud, Some(&EnvTag::Dev)),
            FlushPolicy::PollOnly
        );
        let remote = TargetId::Remote {
            id: uuid::Uuid::nil(),
        };
        assert_eq!(flush_policy(&remote, None), FlushPolicy::PollOnly);
    }

    #[test]
    fn inlined_where_the_transport_has_no_parameters() {
        let q = request(
            Caps::QUERY_API,
            &lookup_sql(true, false),
            &[
                ("started", Param::Time(1_794_007_700)),
                ("qid", Param::Str("a'b".into())),
            ],
        );
        assert!(q.params.is_empty());
        assert!(q.sql.contains("toDateTime(1794007700)"));
        assert!(q.sql.contains(r"query_id = 'a\'b'"));
        assert!(
            q.sql
                .contains("clusterAllReplicas(default, system.query_log)")
        );
        let h = request(
            Caps::HTTP,
            &lookup_sql(false, true),
            &[("qid", Param::Str("x".into()))],
        );
        assert_eq!(h.params.get("qid").map(String::as_str), Some("x"));
        assert!(
            h.sql
                .contains(", peak_threads_usage FROM system.query_log WHERE")
        );
        assert!(h.readonly && h.tag == Some(TAG));
        assert!(!flush_request().readonly);
        assert_eq!(flush_request().kind, crate::split::StatementKind::System);
    }

    #[test]
    fn events_pinned_first_then_by_value() {
        let ev = vec![
            ("Query".to_owned(), 1),
            ("NetworkSendBytes".to_owned(), 872),
            ("FileOpen".to_owned(), 9),
            ("SelectedParts".to_owned(), 2),
        ];
        let names: Vec<String> = order_events(&ev).into_iter().map(|e| e.0).collect();
        assert_eq!(
            names,
            ["SelectedParts", "NetworkSendBytes", "FileOpen", "Query"]
        );
        assert_eq!(event_unit("ReadCompressedBytes"), EventUnit::Bytes);
        assert_eq!(event_unit("RealTimeMicroseconds"), EventUnit::Microseconds);
        assert_eq!(event_unit("MarkCacheHits"), EventUnit::Count);
    }
}
