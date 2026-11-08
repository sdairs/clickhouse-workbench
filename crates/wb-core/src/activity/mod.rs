//! The activity timeline (WB-046): one stream of what changed and who did it, merged from four
//! sources — the app's own mutating chctl commands (WB-008's command log), the chctl journal
//! (CHG-02, absent until it ships), ClickHouse Cloud organization activity, and DDL from each
//! ClickHouse target's `system.query_log`.
//!
//! - [`ActivityStore`] keeps every source record by identity (`(source, key)`), and on each
//!   [`ActivityStore::ingest`] re-derives the events from all of them: [`attribution`] names the
//!   actor (rules 1–8, first match wins), [`dedup`] merges records of one action (command log +
//!   journal, chctl + Cloud within 120 s) and links DDL to the journal entry that ran it. Events
//!   are deterministic in their records, so arrival order never changes the result.
//! - [`sources`] turns each source's raw output into records: [`sources::command_log`],
//!   [`sources::journal`] (and [`journal_tail`], which WB-047 reuses), [`sources::cloud`] and
//!   [`sources::query_log`] (the DDL statement per target kind, the row decode).
//! - [`poller::Poller`] decides what is due: never an idle or stopped Cloud service, backoff after
//!   failures, Cloud orgs held after an exit 4 until auth changes.
//! - Nothing is persisted: every source can be re-read.
//!
//! Times are [`Ts`]: microseconds since the Unix epoch, UTC. Views group by local day with an
//! offset they pass in ([`local_day`]).

pub mod attribution;
pub mod dedup;
pub mod filter;
pub mod poller;
pub mod sources;
pub mod store;
pub mod summary;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_filters;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use wb_chctl::CommandRecord;

use crate::TargetId;
use crate::agents::AgentSessionInfo;

pub use filter::{ActivityFilter, ActorClass};
pub use poller::Poller;
pub use sources::cloud::CloudActivity;
pub use sources::journal::{JournalEntry, journal_tail};
pub use sources::query_log::{DdlRow, QueryLogRow};
pub use store::{ActivityStore, IngestOutcome};

/// Microseconds since the Unix epoch, UTC.
pub type Ts = i64;
/// `"<source>:<key>"`, stable across re-derivations (the timeline's row keys).
pub type EventId = String;
/// An agent session (WB-045's terminal session id, `CLICKHOUSECTL_SESSION`).
pub type SessionId = Uuid;

/// The events a fresh store keeps at most; the oldest drop past it.
pub const CAPACITY: usize = 50_000;
/// Days the first load reads (a setting; "Load 30 days" widens it).
pub const FIRST_LOAD_DAYS: u32 = 7;

/// Where a record came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SourceKind {
    CommandLog,
    Journal,
    Cloud,
    QueryLog,
}

impl SourceKind {
    /// The event-id prefix: `cmd`, `journal`, `cloud`, `ddl`.
    pub fn key(self) -> &'static str {
        match self {
            SourceKind::CommandLog => "cmd",
            SourceKind::Journal => "journal",
            SourceKind::Cloud => "cloud",
            SourceKind::QueryLog => "ddl",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SourceKind::CommandLog => "Command log",
            SourceKind::Journal => "chctl journal",
            SourceKind::Cloud => "Cloud activity",
            SourceKind::QueryLog => "DDL history",
        }
    }
}

/// Who did it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Actor {
    /// A person: in the workbench, at a terminal, in the SQL editor.
    You,
    /// An agent harness (`agent:<id>`), linked to a dock session when one matches.
    Agent {
        id: String,
        session: Option<SessionId>,
    },
    /// The workbench on its own (no source marks this yet: WB-004 has no automatic-run flag).
    Workbench,
    /// Someone in the Cloud console (`actorDetails` as the name).
    CloudConsole {
        user: Option<String>,
    },
    /// A Cloud API key, by id.
    ApiKey {
        key_id: String,
    },
    CloudSystem,
    CloudSupport,
    /// No rule matched; `hint` says what is known ("CI", "etl · clickhouse-connect · 10.0.8.3").
    Unknown {
        hint: String,
    },
}

impl Actor {
    pub fn class(&self) -> ActorClass {
        match self {
            Actor::You => ActorClass::You,
            Actor::Agent { .. } => ActorClass::Agent,
            Actor::Workbench => ActorClass::Workbench,
            Actor::CloudConsole { .. } => ActorClass::CloudConsole,
            Actor::ApiKey { .. } => ActorClass::ApiKey,
            Actor::CloudSystem | Actor::CloudSupport => ActorClass::CloudSystem,
            Actor::Unknown { .. } => ActorClass::Unknown,
        }
    }

    /// The badge: "You", "Agent · claude-code", "Cloud console · ana@…", "API key · 1a2b3c4d…".
    pub fn label(&self) -> String {
        match self {
            Actor::You => "You".to_owned(),
            Actor::Agent { id, .. } => format!("Agent · {id}"),
            Actor::Workbench => "Workbench".to_owned(),
            Actor::CloudConsole { user: Some(u) } => format!("Cloud console · {u}"),
            Actor::CloudConsole { user: None } => "Cloud console".to_owned(),
            Actor::ApiKey { key_id } => format!("API key · {}", short_id(key_id)),
            Actor::CloudSystem => "Cloud".to_owned(),
            Actor::CloudSupport => "ClickHouse support".to_owned(),
            Actor::Unknown { .. } => "Unknown".to_owned(),
        }
    }

    pub fn session(&self) -> Option<SessionId> {
        match self {
            Actor::Agent { session, .. } => *session,
            _ => None,
        }
    }
}

/// How sure the attribution is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Confidence {
    Exact,
    /// A guess from timing or the machine; the timeline marks it.
    Inferred,
}

/// What kind of change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ActivityKind {
    Lifecycle,
    Ddl,
    Auth,
    /// A placeholder (INSERT volumes are out of scope).
    Data,
    Other,
}

impl ActivityKind {
    pub const ALL: [ActivityKind; 5] = [
        ActivityKind::Lifecycle,
        ActivityKind::Ddl,
        ActivityKind::Auth,
        ActivityKind::Data,
        ActivityKind::Other,
    ];

    pub fn key(self) -> &'static str {
        match self {
            ActivityKind::Lifecycle => "lifecycle",
            ActivityKind::Ddl => "ddl",
            ActivityKind::Auth => "auth",
            ActivityKind::Data => "data",
            ActivityKind::Other => "other",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ActivityKind::Lifecycle => "Lifecycle",
            ActivityKind::Ddl => "DDL",
            ActivityKind::Auth => "Auth",
            ActivityKind::Data => "Data",
            ActivityKind::Other => "Other",
        }
    }
}

/// How it ended.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Outcome {
    Ok,
    /// `code`: chctl's error code or `Code 47` from ClickHouse.
    Failed {
        code: Option<String>,
    },
    Running,
    Cancelled,
    Unknown,
}

impl Outcome {
    pub fn failed(&self) -> bool {
        matches!(self, Outcome::Failed { .. })
    }
}

/// One source record, as the inspector shows it. Command records are WB-008's (already
/// redacted); journal entries hold no argv values by CHG-02's contract.
#[derive(Clone, Debug, PartialEq)]
pub enum SourceRecord {
    Command(CommandRecord),
    Journal(JournalEntry),
    Cloud(CloudActivity),
    Ddl(DdlRow),
}

impl SourceRecord {
    pub fn kind(&self) -> SourceKind {
        match self {
            SourceRecord::Command(_) => SourceKind::CommandLog,
            SourceRecord::Journal(_) => SourceKind::Journal,
            SourceRecord::Cloud(_) => SourceKind::Cloud,
            SourceRecord::Ddl(_) => SourceKind::QueryLog,
        }
    }

    /// The record's identity within its source: the invocation id, the journal entry id, the
    /// Cloud activity id, `<target key>:<query_id>`.
    pub fn key(&self) -> String {
        match self {
            SourceRecord::Command(r) => r.invocation_id.to_string(),
            SourceRecord::Journal(j) => j.id.clone(),
            SourceRecord::Cloud(c) => c.activity.id.clone().unwrap_or_default(),
            SourceRecord::Ddl(d) => format!("{}:{}", d.target.key(), d.row.query_id),
        }
    }

    /// `"<source>:<key>"`.
    pub fn event_id(&self) -> EventId {
        format!("{}:{}", self.kind().key(), self.key())
    }

    /// When it happened.
    pub fn at(&self) -> Ts {
        match self {
            SourceRecord::Command(r) => ts_of(r.started_at),
            SourceRecord::Journal(j) => j.started_at(),
            SourceRecord::Cloud(c) => c.at(),
            SourceRecord::Ddl(d) => d.row.at(),
        }
    }
}

/// One timeline event.
#[derive(Clone, Debug, PartialEq)]
pub struct ActivityEvent {
    pub id: EventId,
    pub at: Ts,
    pub actor: Actor,
    pub confidence: Confidence,
    /// Why an inferred attribution was made ("one claude-code session was running then").
    pub why: Option<String>,
    pub target: Option<TargetId>,
    pub kind: ActivityKind,
    pub summary: String,
    pub outcome: Outcome,
    /// Every record of this action, the primary first.
    pub sources: Vec<SourceRecord>,
    /// DDL statements this event ran (a journal `local client` entry's), newest last.
    pub children: Vec<EventId>,
    /// The event this one is a child of (children are listed under it, not on their own).
    pub parent: Option<EventId>,
    pub session: Option<SessionId>,
}

impl ActivityEvent {
    /// The DDL statement, when a record is one.
    pub fn sql(&self) -> Option<&str> {
        self.sources.iter().find_map(|r| match r {
            SourceRecord::Ddl(d) => Some(d.row.query.as_str()),
            _ => None,
        })
    }

    pub fn has(&self, k: SourceKind) -> bool {
        self.sources.iter().any(|r| r.kind() == k)
    }
}

/// Where a source instance stands (the health strip).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HealthState {
    /// Read at least once, the last read worked.
    Ok,
    /// Asked, nothing back yet.
    Loading,
    /// The source doesn't exist here ("CHG-02", "no password: DDL history needs a direct connection").
    NotAvailable(String),
    /// Skipped for now: an idle service, a stopped server.
    Skipped(String),
    /// The last read failed; `code` is chctl's or ClickHouse's.
    Error {
        code: String,
        message: String,
        /// Polling stopped until auth changes (exit 4 from Cloud).
        held: bool,
    },
}

/// One source instance: the command log, the journal, one org's Cloud activity, one target's DDL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceHealth {
    /// A key part without `/`: `commands`, `journal`, `cloud-<org>`, `ddl-<target key>`.
    pub name: String,
    pub kind: SourceKind,
    /// "Cloud activity · Acme", "DDL · prod-eu".
    pub label: String,
    pub state: HealthState,
    /// When the last good read finished.
    pub last_fetched: Option<Ts>,
}

/// What one source read produced.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SourceBatch {
    pub records: Vec<SourceRecord>,
    /// The source instance's state after the read (`None` leaves it as it was).
    pub health: Option<SourceHealth>,
    /// Records of this source instance to drop first (a re-read that replaces them):
    /// `(source, key prefix)`; the command log uses it to forget records that left its ring.
    pub replace: Option<(SourceKind, String)>,
}

/// Why a source read failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceError {
    pub code: String,
    pub message: String,
    /// Exit 4: stop polling until auth changes.
    pub auth: bool,
}

/// A source's read position: the newest time already read.
pub type Watermark = Ts;

/// A future the sources return (no `futures` dependency).
pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// One source that can be polled from a watermark.
pub trait ActivitySource: Send {
    fn poll(&mut self, since: Watermark) -> BoxFuture<'_, Result<SourceBatch, SourceError>>;
}

/// What the attribution rules know about this machine and this app.
#[derive(Clone, Debug, Default)]
pub struct Context {
    /// Dock agent sessions (WB-045), ended ones included.
    pub sessions: Vec<AgentSessionInfo>,
    /// `query_id`s of statements this app ran over `HttpDirect` (WB-028's history).
    pub app_query_ids: std::collections::HashSet<String>,
    /// This machine's host name and user, for native-protocol DDL (rule 7).
    pub host_name: Option<String>,
    pub os_user: Option<String>,
    /// Cloud service and Postgres ids → names, for summaries.
    pub names: std::collections::HashMap<String, String>,
}

/// An agent profile's name as the app's sidebar shows it ("Claude Code" for `claude-code`), for
/// the built-in profiles; any other id as it is.
pub fn profile_name(id: &str) -> &str {
    match id {
        "claude-code" => "Claude Code",
        "codex" => "Codex",
        "clickcode" => "ClickCode",
        "opencode" => "OpenCode",
        other => other,
    }
}

/// "Claude Code · acme": the profile's name and the project folder's name, as the sidebar's
/// Agents row names the session (FU-17).
pub fn session_label(s: &AgentSessionInfo) -> String {
    let who = profile_name(&s.profile);
    let project = s
        .project
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if project.is_empty() {
        who.to_owned()
    } else {
        format!("{who} · {project}")
    }
}

/// The first eight characters and an ellipsis ("4b1e0c2d…"), or the whole id when short.
pub fn short_id(id: &str) -> String {
    if id.chars().count() > 12 {
        format!("{}…", id.chars().take(8).collect::<String>())
    } else {
        id.to_owned()
    }
}

// ---------------------------------------------------------------------------------------------
// Time.

pub fn ts_of(t: SystemTime) -> Ts {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_micros()).unwrap_or(i64::MAX),
        Err(e) => -i64::try_from(e.duration().as_micros()).unwrap_or(i64::MAX),
    }
}

pub fn system_of(ts: Ts) -> SystemTime {
    if ts >= 0 {
        UNIX_EPOCH + Duration::from_micros(ts.unsigned_abs())
    } else {
        UNIX_EPOCH - Duration::from_micros(ts.unsigned_abs())
    }
}

pub const SECOND: Ts = 1_000_000;
pub const DAY: Ts = 86_400 * SECOND;

/// `(year, month, day, hour, minute, second, micros)` of `ts` shifted by `offset_secs`.
pub fn civil(ts: Ts, offset_secs: i32) -> (i64, u32, u32, u32, u32, u32, u32) {
    let t = ts + i64::from(offset_secs) * SECOND;
    let days = t.div_euclid(DAY);
    let rem = t.rem_euclid(DAY);
    let (y, m, d) = civil_from_days(days);
    let secs = rem / SECOND;
    (
        y,
        m,
        d,
        (secs / 3600) as u32,
        (secs / 60 % 60) as u32,
        (secs % 60) as u32,
        (rem % SECOND) as u32,
    )
}

/// `2026-11-06` in local time (`offset_secs` east of UTC): the day headers' key.
pub fn local_day(ts: Ts, offset_secs: i32) -> String {
    let (y, m, d, ..) = civil(ts, offset_secs);
    format!("{y:04}-{m:02}-{d:02}")
}

/// `12:04` in local time.
pub fn local_hm(ts: Ts, offset_secs: i32) -> String {
    let (_, _, _, h, mi, ..) = civil(ts, offset_secs);
    format!("{h:02}:{mi:02}")
}

/// `12:04:51` in local time.
pub fn local_hms(ts: Ts, offset_secs: i32) -> String {
    let (_, _, _, h, mi, s, _) = civil(ts, offset_secs);
    format!("{h:02}:{mi:02}:{s:02}")
}

/// "Friday 6 November" (plus the year when it isn't `now`'s), "Today", "Yesterday".
pub fn day_title(ts: Ts, now: Ts, offset_secs: i32) -> String {
    const DAYS: [&str; 7] = [
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
    ];
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let off = i64::from(offset_secs) * SECOND;
    let day = (ts + off).div_euclid(DAY);
    let today = (now + off).div_euclid(DAY);
    let (y, m, d, ..) = civil(ts, offset_secs);
    let (ny, ..) = civil(now, offset_secs);
    let name = DAYS[day.rem_euclid(7) as usize];
    let date = if y == ny {
        format!("{name} {d} {}", MONTHS[(m - 1) as usize])
    } else {
        format!("{name} {d} {} {y}", MONTHS[(m - 1) as usize])
    };
    match today - day {
        0 => format!("Today · {date}"),
        1 => format!("Yesterday · {date}"),
        _ => date,
    }
}

/// `2026-11-06` in UTC (chctl's `--from-date`/`--to-date`).
pub fn utc_date(ts: Ts) -> String {
    local_day(ts, 0)
}

/// `2026-11-06 12:04:51.123456` in UTC: a `DateTime64(6, 'UTC')` literal's text.
pub fn utc_micros(ts: Ts) -> String {
    let (y, m, d, h, mi, s, us) = civil(ts, 0);
    format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02}.{us:06}")
}

/// RFC 3339 (`2026-11-05T03:18:12Z`, `…T03:18:12.5+01:00`) or ClickHouse's
/// `2026-11-05 03:18:12[.123456]` (read as UTC).
pub fn parse_time(s: &str) -> Option<Ts> {
    let s = s.trim();
    let (date, rest) = s.split_at_checked(10)?;
    let mut d = date.splitn(3, '-').map(str::parse::<i64>);
    let (y, m, day) = (d.next()?.ok()?, d.next()?.ok()?, d.next()?.ok()?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&day) {
        return None;
    }
    let mut ts = days_from_civil(y, m as u32, day as u32) * DAY;
    let rest = match rest.chars().next() {
        None => return Some(ts),
        Some('T' | 't' | ' ') => &rest[1..],
        Some(_) => return None,
    };
    // Split off a zone: Z, +hh:mm, -hh:mm.
    let (clock, zone) = match rest.find(['Z', 'z', '+', '-']) {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let (hms, frac) = clock.split_once('.').unwrap_or((clock, ""));
    let mut t = hms.splitn(3, ':').map(str::parse::<i64>);
    let (h, mi) = (t.next()?.ok()?, t.next()?.ok()?);
    let sec = t.next().map_or(Some(0), |r| r.ok())?;
    if h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    ts += (h * 3600 + mi * 60 + sec) * SECOND;
    if !frac.is_empty() {
        if !frac.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let digits = &frac[..frac.len().min(6)];
        let v: i64 = digits.parse().ok()?;
        ts += v * 10i64.pow(6 - digits.len() as u32);
    }
    match zone {
        "" | "Z" | "z" => {}
        z => {
            let sign = if z.starts_with('-') { -1 } else { 1 };
            let (zh, zm) = z[1..].split_once(':').unwrap_or((&z[1..], "0"));
            let off = zh.parse::<i64>().ok()? * 3600 + zm.parse::<i64>().ok()? * 60;
            ts -= sign * off * SECOND;
        }
    }
    Some(ts)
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
