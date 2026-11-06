//! Query progress: the object ClickHouse sends in `{"progress":…}` rows of
//! `JSONCompactEachRowWithProgress` and in the final `X-ClickHouse-Summary` header.
//!
//! Values arrive as strings (`"read_rows":"10"`); plain numbers are accepted too. Absent keys are
//! 0; unknown keys are kept in `extra` as their JSON text.
//!
//! WB-027 adds [`RunStats`] (what the status line and the finished-run log show, folded from
//! every source) and [`ProgressPoller`] (`system.processes` polling for servers without in-band
//! progress).

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::sync::mpsc;

use crate::result::{CellRef, ResultSet};
use crate::transport::{QueryRequest, QueryTransport, collect};

/// One progress snapshot. ClickHouse's in-band rows carry the totals so far, not deltas.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub read_rows: u64,
    pub read_bytes: u64,
    pub written_rows: u64,
    pub written_bytes: u64,
    pub total_rows_to_read: u64,
    pub result_rows: u64,
    pub result_bytes: u64,
    pub elapsed_ns: u64,
    pub memory_usage: u64,
    /// Keys this struct does not name, with their JSON value text.
    pub extra: BTreeMap<String, String>,
}

fn as_u64(v: &Value) -> Option<u64> {
    match v {
        Value::String(s) => s.parse().ok(),
        Value::Number(n) => n.as_u64(),
        _ => None,
    }
}

/// Parse a progress object. `None` when the text is not a JSON object.
pub fn parse_progress(json: &str) -> Option<Progress> {
    let Value::Object(map) = serde_json::from_str(json).ok()? else {
        return None;
    };
    let mut p = Progress::default();
    for (k, v) in map {
        let slot = match k.as_str() {
            "read_rows" => &mut p.read_rows,
            "read_bytes" => &mut p.read_bytes,
            "written_rows" => &mut p.written_rows,
            "written_bytes" => &mut p.written_bytes,
            "total_rows_to_read" => &mut p.total_rows_to_read,
            "result_rows" => &mut p.result_rows,
            "result_bytes" => &mut p.result_bytes,
            "elapsed_ns" => &mut p.elapsed_ns,
            "memory_usage" => &mut p.memory_usage,
            _ => {
                p.extra.insert(k, v.to_string());
                continue;
            }
        };
        match as_u64(&v) {
            Some(n) => *slot = n,
            None => {
                p.extra.insert(k, v.to_string());
            }
        }
    }
    Some(p)
}

/// Where a [`RunStats`] value came from, weakest first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum StatsSource {
    /// Only the client's wall clock (the Query API).
    #[default]
    Wall,
    /// A `system.processes` poll: approximate (the status line prefixes it with `~`).
    Poll,
    /// The final `X-ClickHouse-Summary` header.
    Summary,
    /// `{"progress":…}` rows of `JSONCompactEachRowWithProgress`.
    InBand,
}

/// One statement's numbers, folded from every progress source it had.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunStats {
    /// The client's wall clock from send to the end.
    pub wall: Duration,
    /// The server's own `elapsed_ns` (or the poll's `elapsed`), the largest seen.
    pub server_elapsed: Option<Duration>,
    pub read_rows: u64,
    pub read_bytes: u64,
    pub total_rows_to_read: u64,
    pub written_rows: u64,
    pub result_rows: u64,
    /// The latest memory reading.
    pub memory: u64,
    pub peak_memory: u64,
    /// The strongest source applied.
    pub source: StatsSource,
    /// The statement reached its end (only then may [`RunStats::percent`] say 100).
    pub finished: bool,
}

/// The JSON text of an `extra` value as a number (`"7"` or `7`).
fn extra_u64(p: &Progress, key: &str) -> Option<u64> {
    p.extra.get(key)?.trim_matches('"').parse().ok()
}

impl RunStats {
    /// Fold in one progress value. In-band rows and polls carry totals so far, so every counter
    /// keeps its maximum (a stale summary or an older poll never lowers it); memory is the
    /// latest non-zero reading and the peak its maximum.
    pub fn apply(&mut self, p: &Progress, src: StatsSource) {
        self.read_rows = self.read_rows.max(p.read_rows);
        self.read_bytes = self.read_bytes.max(p.read_bytes);
        self.total_rows_to_read = self.total_rows_to_read.max(p.total_rows_to_read);
        self.written_rows = self.written_rows.max(p.written_rows);
        self.result_rows = self.result_rows.max(p.result_rows);
        if p.memory_usage > 0 {
            self.memory = p.memory_usage;
        }
        let peak = extra_u64(p, "peak_memory_usage").unwrap_or(0);
        self.peak_memory = self.peak_memory.max(peak).max(p.memory_usage);
        if p.elapsed_ns > 0 {
            let e = Duration::from_nanos(p.elapsed_ns);
            self.server_elapsed = Some(self.server_elapsed.map_or(e, |s| s.max(e)));
        }
        self.source = self.source.max(src);
    }

    /// Rows read as a percentage of `total_rows_to_read`: `None` without a (non-zero) total,
    /// clamped to 0–99 until [`finished`](Self::finished), so a bar never claims done early.
    pub fn percent(&self) -> Option<f32> {
        if self.total_rows_to_read == 0 {
            return None;
        }
        let pct = self.read_rows as f64 * 100.0 / self.total_rows_to_read as f64;
        let max = if self.finished { 100.0 } else { 99.0 };
        Some(pct.clamp(0.0, max) as f32)
    }

    /// The elapsed time the final line shows: the server's, else the wall clock.
    pub fn elapsed(&self) -> Duration {
        self.server_elapsed.unwrap_or(self.wall)
    }

    /// These numbers as a [`Progress`] (for code that reads one, such as the finished-run log).
    pub fn to_progress(&self) -> Progress {
        let mut extra = BTreeMap::new();
        if self.peak_memory > 0 {
            extra.insert(
                "peak_memory_usage".into(),
                format!("\"{}\"", self.peak_memory),
            );
        }
        Progress {
            read_rows: self.read_rows,
            read_bytes: self.read_bytes,
            written_rows: self.written_rows,
            written_bytes: 0,
            total_rows_to_read: self.total_rows_to_read,
            result_rows: self.result_rows,
            result_bytes: 0,
            elapsed_ns: self.server_elapsed.map_or(0, |d| d.as_nanos() as u64),
            memory_usage: self.memory,
            extra,
        }
    }
}

/// When the first `system.processes` poll goes out after a query starts.
pub const POLL_FIRST: Duration = Duration::from_millis(300);
/// The poll cadence after the first.
pub const POLL_EVERY: Duration = Duration::from_millis(500);

/// The `system.processes` row of one query (`{qid:String}`); Cloud targets read every replica,
/// because the polling connection may land on another one than the query.
pub fn processes_sql(cluster: bool) -> String {
    let from = if cluster {
        "clusterAllReplicas(default, system.processes)"
    } else {
        "system.processes"
    };
    format!(
        "SELECT elapsed, read_rows, read_bytes, total_rows_approx, written_rows, memory_usage, \
         peak_memory_usage FROM {from} WHERE query_id = {{qid:String}}"
    )
}

/// The poll request for `query_id`: internal (sessionless, read-only), tagged `progress`.
pub fn processes_request(query_id: &str, cluster: bool) -> QueryRequest {
    let params = BTreeMap::from([("qid".to_owned(), query_id.to_owned())]);
    QueryRequest::internal(processes_sql(cluster), params).tag("progress")
}

fn cell_u64(c: CellRef<'_>) -> u64 {
    match c {
        CellRef::UInt(n) => n,
        CellRef::Int(n) => n.max(0) as u64,
        CellRef::Float(f) if f.is_finite() && f > 0.0 => f as u64,
        CellRef::Big(s) | CellRef::Text(s) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

/// The first row of a [`processes_sql`] result as a [`Progress`] (`elapsed` seconds become
/// `elapsed_ns`, `total_rows_approx` the total, `peak_memory_usage` goes to `extra`); `None`
/// for no rows (the query is starting, or ended between polls).
pub fn processes_progress(rs: &ResultSet) -> Option<Progress> {
    if rs.is_empty() {
        return None;
    }
    let cols: HashMap<&str, usize> = rs
        .schema()
        .columns
        .iter()
        .enumerate()
        .map(|(i, c)| (c.name.as_str(), i))
        .collect();
    let get = |name: &str| cols.get(name).map_or(0, |&c| cell_u64(rs.cell(0, c)));
    let elapsed_ns = cols.get("elapsed").map_or(0, |&c| match rs.cell(0, c) {
        CellRef::Float(f) if f.is_finite() && f > 0.0 => (f * 1e9) as u64,
        other => cell_u64(other).saturating_mul(1_000_000_000),
    });
    let mut extra = BTreeMap::new();
    let peak = get("peak_memory_usage");
    if peak > 0 {
        extra.insert("peak_memory_usage".into(), format!("\"{peak}\""));
    }
    Some(Progress {
        read_rows: get("read_rows"),
        read_bytes: get("read_bytes"),
        written_rows: get("written_rows"),
        written_bytes: 0,
        total_rows_to_read: get("total_rows_approx"),
        result_rows: 0,
        result_bytes: 0,
        elapsed_ns,
        memory_usage: get("memory_usage"),
        extra,
    })
}

/// Polls `system.processes` for one running query on servers without in-band progress.
pub struct ProgressPoller;

impl ProgressPoller {
    /// Polls `query_id` sessionless on `t`: first after [`POLL_FIRST`], then `every` after each
    /// answer (never two at once). A row becomes a [`Progress`] on the receiver; no row sends
    /// nothing. A failing poll (no privilege on `system.processes`, say) ends the task silently,
    /// which closes the receiver: the run drops to elapsed-only. The task also ends when the
    /// receiver is dropped; the caller aborts the handle when the stream ends.
    pub fn spawn(
        t: Arc<dyn QueryTransport>,
        query_id: String,
        cluster: bool,
        every: Duration,
    ) -> (tokio::task::JoinHandle<()>, mpsc::Receiver<Progress>) {
        let (tx, rx) = mpsc::channel(8);
        let task = tokio::spawn(async move {
            tokio::time::sleep(POLL_FIRST).await;
            loop {
                if tx.is_closed() {
                    return;
                }
                let rs = match collect(t.as_ref(), processes_request(&query_id, cluster)).await {
                    Ok(rs) => rs,
                    Err(_) => return,
                };
                if let Some(p) = processes_progress(&rs)
                    && tx.send(p).await.is_err()
                {
                    return;
                }
                tokio::time::sleep(every).await;
            }
        });
        (task, rx)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design
mod tests {
    use super::*;

    #[test]
    fn summary_header() {
        let p = parse_progress(
            r#"{"read_rows":"40","read_bytes":"320","written_rows":"0","written_bytes":"0","total_rows_to_read":"100","result_rows":"0","result_bytes":"0","elapsed_ns":"528959","memory_usage":"1163527"}"#,
        )
        .unwrap();
        assert_eq!(p.read_rows, 40);
        assert_eq!(p.read_bytes, 320);
        assert_eq!(p.total_rows_to_read, 100);
        assert_eq!(p.elapsed_ns, 528_959);
        assert_eq!(p.memory_usage, 1_163_527);
        assert!(p.extra.is_empty());
    }

    #[test]
    fn in_band_absent_and_unknown_keys() {
        let p = parse_progress(
            r#"{"read_rows":"10","read_bytes":80,"total_rows_to_read":"30","elapsed_ns":"354000","peak_memory_usage":"7","odd":"x"}"#,
        )
        .unwrap();
        assert_eq!(p.read_rows, 10);
        assert_eq!(p.read_bytes, 80);
        assert_eq!(p.written_rows, 0);
        assert_eq!(
            p.extra.get("peak_memory_usage").map(String::as_str),
            Some("\"7\"")
        );
        assert_eq!(p.extra.get("odd").map(String::as_str), Some("\"x\""));
        assert_eq!(parse_progress("[1]"), None);
        assert_eq!(parse_progress("nope"), None);
    }

    fn line(read: u64, total: u64, elapsed_ns: u64, mem: u64) -> Progress {
        Progress {
            read_rows: read,
            read_bytes: read * 8,
            total_rows_to_read: total,
            elapsed_ns,
            memory_usage: mem,
            ..Progress::default()
        }
    }

    #[test]
    fn run_stats_keep_maxima_across_cumulative_lines() {
        let mut s = RunStats::default();
        assert_eq!(s.percent(), None, "no total yet");
        s.apply(&line(10, 100, 1_000, 50), StatsSource::InBand);
        s.apply(&line(40, 100, 2_000, 70), StatsSource::InBand);
        // A late, smaller value (an old summary or poll) lowers nothing.
        s.apply(&line(20, 90, 1_500, 0), StatsSource::Summary);
        assert_eq!(
            (s.read_rows, s.read_bytes, s.total_rows_to_read),
            (40, 320, 100)
        );
        assert_eq!(s.server_elapsed, Some(Duration::from_nanos(2_000)));
        assert_eq!((s.memory, s.peak_memory), (70, 70));
        assert_eq!(s.source, StatsSource::InBand, "the strongest source stays");
        assert_eq!(s.percent(), Some(40.0));
        let mut peak = line(41, 100, 2_100, 60);
        peak.extra
            .insert("peak_memory_usage".into(), "\"900\"".into());
        s.apply(&peak, StatsSource::Poll);
        assert_eq!((s.memory, s.peak_memory), (60, 900));
        assert_eq!(
            s.to_progress()
                .extra
                .get("peak_memory_usage")
                .map(String::as_str),
            Some("\"900\"")
        );
    }

    #[test]
    fn percent_never_says_100_before_the_end() {
        let mut s = RunStats::default();
        s.apply(&line(100, 100, 1, 0), StatsSource::InBand);
        assert_eq!(s.percent(), Some(99.0));
        s.apply(&line(150, 100, 1, 0), StatsSource::InBand);
        assert_eq!(
            s.percent(),
            Some(99.0),
            "over the approximate total, still not done"
        );
        s.finished = true;
        assert_eq!(s.percent(), Some(100.0));
        let mut zero = RunStats::default();
        zero.apply(&line(5, 0, 1, 0), StatsSource::Poll);
        assert_eq!(zero.percent(), None, "a zero total is unknown");
        assert_eq!(zero.source, StatsSource::Poll);
        assert_eq!(zero.elapsed(), Duration::from_nanos(1));
    }

    #[test]
    fn poll_sql_reads_every_replica_on_cloud() {
        let local = processes_sql(false);
        assert!(local.contains("FROM system.processes WHERE query_id = {qid:String}"));
        assert!(processes_sql(true).contains("FROM clusterAllReplicas(default, system.processes)"));
        let q = processes_request("q-1", false);
        assert!(
            q.wire_sql()
                .starts_with("/* chwb:progress */ SELECT elapsed,")
        );
        assert!(q.session.is_none() && q.readonly);
        assert_eq!(q.params.get("qid").map(String::as_str), Some("q-1"));
    }
}
