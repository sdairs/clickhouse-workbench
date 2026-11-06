//! Query history (WB-028): every statement the app runs, one JSON object per line in
//! `history/<target-hash>.jsonl` under the persistence root (01-architecture "Persistence").
//!
//! - [`HistoryStore`] appends on one background thread, one `write` per line with `O_APPEND`, so a
//!   crash leaves at most a torn last line, which [`HistoryStore::load`] skips. `pin` and
//!   `forget` are lines of their own (`"op"`) that fold onto the run line with that `id` on load.
//! - Compaction: once a file passes 5 MiB or 20 000 lines it is rewritten (temp + rename) with
//!   every pinned run plus the newest 10 000 runs that fit in half the size limit, ops folded.
//! - The caller redacts SQL before [`HistoryStore::record`] (the app runs WB-048's
//!   `redact_sql`); [`cap_sql`] cuts it at 64 KiB and keeps the SHA-256 of the whole.
//! - [`search`] is a pure filter over loaded entries: case-insensitive substring or word-prefix
//!   matches on the SQL and the target's name, pinned first, then newest.
//!
//! The file name is [`target_hash`] (WB-007's: blake3 of `TargetId::key()`), so it never carries a
//! project path or a service id; each line carries its `target` so a file describes itself.

mod search;
mod store;

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::TargetId;
pub use crate::persist::target_hash;
pub use search::{Filter, OutcomeFilter, collapse, recent, search};
pub use store::{HistoryStore, Limits};

/// The most SQL a line keeps (bytes).
pub const SQL_CAP: usize = 64 * 1024;
/// Compaction limits and what a compaction keeps.
pub const COMPACT_BYTES: u64 = 5 * 1024 * 1024;
pub const COMPACT_LINES: usize = 20_000;
pub const KEEP_RUNS: usize = 10_000;
/// The schema version on every line.
pub const VERSION: u32 = 1;

/// How the statement reached the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Route {
    Http,
    QueryApi,
}

/// How the statement ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok,
    Capped,
    Error,
    Cancelled,
    Abandoned,
}

impl Outcome {
    /// Ended well (all rows, or the row cap).
    pub fn ok(self) -> bool {
        matches!(self, Outcome::Ok | Outcome::Capped)
    }
}

/// The final stats line's values.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EntryStats {
    pub result_rows: Option<u64>,
    pub read_rows: Option<u64>,
    pub read_bytes: Option<u64>,
    pub written_rows: Option<u64>,
    pub elapsed_ms: Option<u64>,
}

/// One run, as loaded (ops folded).
#[derive(Clone, Debug, PartialEq)]
pub struct HistoryEntry {
    /// UUIDv7 ([`new_id`]): sortable by time.
    pub id: Uuid,
    /// The statement's start.
    pub ts: SystemTime,
    pub target: TargetId,
    /// The target's display name at the time.
    pub target_name: String,
    pub database: Option<String>,
    /// Redacted by the caller, at most [`SQL_CAP`] bytes.
    pub sql: String,
    pub sql_truncated: bool,
    /// SHA-256 (hex) of the whole (redacted) SQL, before any cut.
    pub sql_sha256: String,
    /// WB-024's `StatementKind`, snake_case.
    pub kind: String,
    pub route: Route,
    /// `None` on the Query API route.
    pub query_id: Option<String>,
    pub outcome: Outcome,
    /// ClickHouse `(code, name)`.
    pub error: Option<(i32, Option<String>)>,
    pub stats: EntryStats,
    /// The tab's `.sql` file.
    pub file: Option<PathBuf>,
    pub pinned: bool,
}

impl HistoryEntry {
    /// A run of `sql` (already redacted) started at `ts`, cut by [`cap_sql`], with a fresh id;
    /// everything else empty for the caller to fill.
    pub fn run(target: TargetId, target_name: &str, ts: SystemTime, sql: &str) -> HistoryEntry {
        let (sql, sql_truncated, sql_sha256) = cap_sql(sql);
        HistoryEntry {
            id: new_id(ts),
            ts,
            target,
            target_name: target_name.to_owned(),
            database: None,
            sql,
            sql_truncated,
            sql_sha256,
            kind: "other".to_owned(),
            route: Route::Http,
            query_id: None,
            outcome: Outcome::Ok,
            error: None,
            stats: EntryStats::default(),
            file: None,
            pinned: false,
        }
    }

    /// The SQL's first non-blank line, trimmed (a row's title).
    pub fn first_line(&self) -> &str {
        self.sql
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("")
    }
}

/// `sql` cut to at most [`SQL_CAP`] bytes on a character boundary, whether it was cut, and the
/// SHA-256 (hex) of the whole.
pub fn cap_sql(sql: &str) -> (String, bool, String) {
    let sha = hex(&Sha256::digest(sql.as_bytes()));
    if sql.len() <= SQL_CAP {
        return (sql.to_owned(), false, sha);
    }
    let mut end = SQL_CAP;
    while !sql.is_char_boundary(end) {
        end -= 1;
    }
    (sql[..end].to_owned(), true, sha)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A UUIDv7 for a statement started at `ts`.
pub fn new_id(ts: SystemTime) -> Uuid {
    let ms = ts
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let rand = Uuid::new_v4();
    let mut tail = [0u8; 10];
    tail.copy_from_slice(&rand.as_bytes()[..10]);
    uuid::Builder::from_unix_timestamp_millis(ms, &tail).into_uuid()
}

/// `ts` as RFC 3339 UTC with milliseconds: `2026-11-06T09:30:00.250Z`.
pub fn fmt_ts(ts: SystemTime) -> String {
    let d = ts.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = d.as_secs();
    let (y, m, day) = civil_from_days((secs / 86_400) as i64);
    let rem = secs % 86_400;
    format!(
        "{y:04}-{m:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        rem / 60 % 60,
        rem % 60,
        d.subsec_millis()
    )
}

/// Parses [`fmt_ts`]'s form (fraction optional, `Z` only).
pub fn parse_ts(s: &str) -> Option<SystemTime> {
    let s = s.strip_suffix('Z')?;
    let (date, time) = s.split_once('T')?;
    let mut d = date.splitn(3, '-').map(str::parse::<i64>);
    let (y, m, day) = (d.next()?.ok()?, d.next()?.ok()?, d.next()?.ok()?);
    let (hms, frac) = time.split_once('.').unwrap_or((time, ""));
    let mut t = hms.splitn(3, ':').map(str::parse::<u64>);
    let (h, mi, sec) = (t.next()?.ok()?, t.next()?.ok()?, t.next()?.ok()?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&day) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    let ms: u64 = match frac.len() {
        0 => 0,
        n if frac.bytes().all(|b| b.is_ascii_digit()) => {
            let digits = &frac[..n.min(3)];
            digits.parse::<u64>().ok()? * 10u64.pow(3 - digits.len() as u32)
        }
        _ => return None,
    };
    let days = days_from_civil(y, m as u32, day as u32);
    let secs = u64::try_from(days).ok()? * 86_400 + h * 3600 + mi * 60 + sec;
    Some(UNIX_EPOCH + Duration::from_secs(secs) + Duration::from_millis(ms))
}

/// Howard Hinnant's `civil_from_days`: days since 1970-01-01 → (year, month, day).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = i64::from((m + 9) % 12);
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

// ---------------------------------------------------------------------------------------------
// The line format.

/// A `TargetId` as the `target` field's JSON.
pub fn target_json(t: &TargetId) -> Value {
    match t {
        TargetId::LocalClickHouse { project, name } => {
            json!({"kind": "local_clickhouse", "project": project, "name": name})
        }
        TargetId::LocalPostgres { project, key } => {
            json!({"kind": "local_postgres", "project": project, "key": key})
        }
        TargetId::CloudService { org, id } => {
            json!({"kind": "cloud_service", "org": org, "id": id})
        }
        TargetId::CloudPostgres { org, id } => {
            json!({"kind": "cloud_postgres", "org": org, "id": id})
        }
        TargetId::Remote { id } => json!({"kind": "remote", "id": id}),
    }
}

/// [`target_json`]'s inverse.
pub fn target_from_json(v: &Value) -> Option<TargetId> {
    let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
    Some(match v.get("kind")?.as_str()? {
        "local_clickhouse" => TargetId::LocalClickHouse {
            project: PathBuf::from(s("project")?),
            name: s("name")?,
        },
        "local_postgres" => TargetId::LocalPostgres {
            project: PathBuf::from(s("project")?),
            key: s("key")?,
        },
        "cloud_service" => TargetId::CloudService {
            org: s("org")?,
            id: s("id")?,
        },
        "cloud_postgres" => TargetId::CloudPostgres {
            org: s("org")?,
            id: s("id")?,
        },
        "remote" => TargetId::Remote {
            id: s("id")?.parse().ok()?,
        },
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Op {
    Run,
    Pin,
    Forget,
}

/// A run line as written. `pinned` appears only when true (a compaction folds pins in).
#[derive(Serialize)]
struct RunLine<'a> {
    v: u32,
    id: Uuid,
    ts: String,
    target: Value,
    target_name: &'a str,
    database: &'a Option<String>,
    sql: &'a str,
    sql_truncated: bool,
    sql_sha256: &'a str,
    kind: &'a str,
    route: Route,
    query_id: &'a Option<String>,
    outcome: Outcome,
    error_code: Option<i32>,
    error_name: Option<&'a str>,
    result_rows: Option<u64>,
    read_rows: Option<u64>,
    read_bytes: Option<u64>,
    written_rows: Option<u64>,
    elapsed_ms: Option<u64>,
    file: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pinned: bool,
}

#[derive(Serialize)]
struct OpLine {
    v: u32,
    op: Op,
    id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pinned: Option<bool>,
}

/// Any line, leniently: what a reader accepts.
#[derive(Deserialize)]
struct AnyLine {
    v: u32,
    #[serde(default)]
    op: Option<Op>,
    id: Uuid,
    ts: Option<String>,
    target: Option<Value>,
    #[serde(default)]
    target_name: String,
    database: Option<String>,
    sql: Option<String>,
    #[serde(default)]
    sql_truncated: bool,
    #[serde(default)]
    sql_sha256: String,
    #[serde(default)]
    kind: String,
    route: Option<Route>,
    query_id: Option<String>,
    outcome: Option<Outcome>,
    error_code: Option<i32>,
    error_name: Option<String>,
    result_rows: Option<u64>,
    read_rows: Option<u64>,
    read_bytes: Option<u64>,
    written_rows: Option<u64>,
    elapsed_ms: Option<u64>,
    file: Option<String>,
    #[serde(default)]
    pinned: Option<bool>,
}

/// One entry as its line's bytes (no newline).
pub fn encode(e: &HistoryEntry) -> Vec<u8> {
    let line = RunLine {
        v: VERSION,
        id: e.id,
        ts: fmt_ts(e.ts),
        target: target_json(&e.target),
        target_name: &e.target_name,
        database: &e.database,
        sql: &e.sql,
        sql_truncated: e.sql_truncated,
        sql_sha256: &e.sql_sha256,
        kind: &e.kind,
        route: e.route,
        query_id: &e.query_id,
        outcome: e.outcome,
        error_code: e.error.as_ref().map(|e| e.0),
        error_name: e.error.as_ref().and_then(|e| e.1.as_deref()),
        result_rows: e.stats.result_rows,
        read_rows: e.stats.read_rows,
        read_bytes: e.stats.read_bytes,
        written_rows: e.stats.written_rows,
        elapsed_ms: e.stats.elapsed_ms,
        file: e.file.as_ref().map(|f| f.to_string_lossy().into_owned()),
        pinned: e.pinned,
    };
    serde_json::to_vec(&line).unwrap_or_default()
}

pub(crate) fn encode_op(op: Op, id: Uuid, pinned: Option<bool>) -> Vec<u8> {
    serde_json::to_vec(&OpLine {
        v: VERSION,
        op,
        id,
        pinned,
    })
    .unwrap_or_default()
}

enum Parsed {
    Run(Box<HistoryEntry>),
    Pin(Uuid, bool),
    Forget(Uuid),
}

fn parse_line(bytes: &[u8]) -> Option<Parsed> {
    let l: AnyLine = serde_json::from_slice(bytes).ok()?;
    if l.v != VERSION {
        return None;
    }
    match l.op.unwrap_or(Op::Run) {
        Op::Pin => Some(Parsed::Pin(l.id, l.pinned.unwrap_or(true))),
        Op::Forget => Some(Parsed::Forget(l.id)),
        Op::Run => {
            let error = match (l.error_code, l.error_name) {
                (None, None) => None,
                (code, name) => Some((code.unwrap_or(0), name)),
            };
            Some(Parsed::Run(Box::new(HistoryEntry {
                id: l.id,
                ts: parse_ts(&l.ts?)?,
                target: target_from_json(&l.target?)?,
                target_name: l.target_name,
                database: l.database,
                sql: l.sql?,
                sql_truncated: l.sql_truncated,
                sql_sha256: l.sql_sha256,
                kind: l.kind,
                route: l.route.unwrap_or(Route::Http),
                query_id: l.query_id,
                outcome: l.outcome.unwrap_or(Outcome::Ok),
                error,
                stats: EntryStats {
                    result_rows: l.result_rows,
                    read_rows: l.read_rows,
                    read_bytes: l.read_bytes,
                    written_rows: l.written_rows,
                    elapsed_ms: l.elapsed_ms,
                },
                file: l.file.map(PathBuf::from),
                pinned: l.pinned.unwrap_or(false),
            })))
        }
    }
}

/// The entries of a file's bytes, oldest first, ops folded; a torn last line and lines that
/// don't parse are skipped. Also the count of complete lines.
pub fn fold(bytes: &[u8]) -> (Vec<HistoryEntry>, usize) {
    let mut parts: Vec<&[u8]> = bytes.split(|&b| b == b'\n').collect();
    // After the last newline: empty, or a torn line.
    parts.pop();
    let mut out: Vec<Option<HistoryEntry>> = Vec::new();
    let mut at: HashMap<Uuid, usize> = HashMap::new();
    let mut lines = 0;
    for p in parts {
        if p.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        lines += 1;
        match parse_line(p) {
            Some(Parsed::Run(e)) => match at.get(&e.id) {
                Some(&i) => out[i] = Some(*e),
                None => {
                    at.insert(e.id, out.len());
                    out.push(Some(*e));
                }
            },
            Some(Parsed::Pin(id, pinned)) => {
                if let Some(Some(e)) = at.get(&id).map(|&i| &mut out[i]) {
                    e.pinned = pinned;
                }
            }
            Some(Parsed::Forget(id)) => {
                if let Some(&i) = at.get(&id) {
                    out[i] = None;
                }
            }
            None => {}
        }
    }
    (out.into_iter().flatten().collect(), lines)
}

/// What a compaction keeps of `entries` (oldest first): every pinned one, plus the newest runs,
/// at most `keep` of them and at most `budget` bytes of lines (so a file of long statements
/// lands well under the size limit instead of compacting on every append), still oldest first.
pub fn compacted(entries: Vec<HistoryEntry>, keep: usize, budget: u64) -> Vec<HistoryEntry> {
    let mut take = vec![false; entries.len()];
    let (mut n, mut bytes) = (0usize, 0u64);
    for (i, e) in entries.iter().enumerate().rev() {
        if e.pinned {
            take[i] = true;
            continue;
        }
        let len = encode(e).len() as u64 + 1;
        if n < keep && bytes + len <= budget {
            take[i] = true;
            n += 1;
            bytes += len;
        }
    }
    entries
        .into_iter()
        .zip(take)
        .filter_map(|(e, t)| t.then_some(e))
        .collect()
}
