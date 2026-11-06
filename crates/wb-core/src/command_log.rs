//! The command log (WB-008): every `CommandRecord` the app emits, in memory and mirrored to
//! `commands.jsonl`.
//!
//! - [`CommandLog`] is the app's one [`CommandSink`]: every `Chctl` the app builds (the runner, the
//!   fakes) and every hand-made record (WB-016's PTY login) records into it.
//! - Records arrive `Queued`, `Running`, then finished, with the same source `id` and
//!   `invocation_id`; the update lands on the latest unfinished entry with both, so ids two
//!   sources share (two fakes, a previous session) never merge.
//! - The log numbers entries itself: a record's `id` in [`CommandLog::records`] is the log's,
//!   unique among everything it holds, previous session included.
//! - Everything stored passes WB-048's value redaction ([`Redactor::global`]) on top of WB-004's
//!   flag redaction, and so does every word [`shell_line`] and [`export_script`] build (each
//!   argument is redacted, then quoted).
//! - Finished records are appended to `commands.jsonl` as `{"v":1, ...CommandRecord}` through the
//!   persistence writer (WB-007). [`CommandLog::load_previous`] reads the last lines back at start
//!   and puts them before this session's, marked by [`CommandLog::previous_len`].

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use uuid::Uuid;
use wb_chctl::invocation::shell_quote as quote;
use wb_chctl::{CommandRecord, CommandSink, Outcome};

use crate::persist::{JsonlFile, RawStore, append_json, read_json_lines};
use crate::secrets::Redactor;

/// Entries kept in memory; the oldest drop past it.
pub const CAPACITY: usize = 2_000;
/// Lines of `commands.jsonl` read back at start.
pub const PREVIOUS: usize = 500;

/// The in-memory log and its mirror. Thread-safe: records arrive from Tokio workers.
pub struct CommandLog {
    inner: Mutex<Inner>,
    /// Bumped on every change; read without the lock.
    generation: AtomicU64,
    capacity: usize,
}

struct Inner {
    entries: VecDeque<Entry>,
    next_id: u64,
    /// How many leading entries came from the previous session.
    previous: usize,
    loaded: bool,
    store: Option<Arc<dyn RawStore>>,
}

struct Entry {
    /// The record as the log shows it: redacted, with the log's own id.
    record: CommandRecord,
    /// The sender's id, to land later updates of the same run.
    source: (u64, Uuid),
}

impl CommandLog {
    /// A log keeping `capacity` entries, mirrored to `store` (`None`: memory only).
    pub fn new(store: Option<Arc<dyn RawStore>>, capacity: usize) -> Arc<CommandLog> {
        Arc::new(CommandLog {
            inner: Mutex::new(Inner {
                entries: VecDeque::new(),
                next_id: 1,
                previous: 0,
                loaded: false,
                store,
            }),
            generation: AtomicU64::new(0),
            capacity: capacity.max(1),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn bump(&self) {
        self.generation.fetch_add(1, Ordering::Release);
    }

    /// Mirrors finished records to `store` from now on (the app attaches its store once it has
    /// one; records that finished before stay in memory only). Ignored when one is attached.
    pub fn attach_store(&self, store: Arc<dyn RawStore>) {
        let mut inner = self.lock();
        if inner.store.is_none() {
            inner.store = Some(store);
        }
    }

    /// Reads the last `max` records of `commands.jsonl` and puts them before this session's
    /// (as many as fit the capacity). Runs once; later calls do nothing.
    pub fn load_previous(&self, max: usize) {
        let mut inner = self.lock();
        if inner.loaded {
            return;
        }
        inner.loaded = true;
        let Some(store) = inner.store.clone() else {
            return;
        };
        let room = self.capacity.saturating_sub(inner.entries.len());
        // Newest first; keep the newest that fit, then put them back in order.
        let mut lines: Vec<CommandRecord> =
            read_json_lines(&*store, &JsonlFile::Commands, max.min(room));
        if lines.is_empty() {
            return;
        }
        lines.reverse();
        let n = lines.len();
        for (i, mut r) in lines.into_iter().enumerate() {
            let source = (r.id, r.invocation_id);
            r.id = inner.next_id;
            inner.next_id += 1;
            inner.entries.insert(i, Entry { record: r, source });
        }
        inner.previous += n;
        drop(inner);
        self.bump();
    }

    /// Changes on every record and load; poll compares it with what it last showed.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Every entry, oldest first.
    pub fn records(&self) -> Vec<CommandRecord> {
        self.lock()
            .entries
            .iter()
            .map(|e| e.record.clone())
            .collect()
    }

    /// `None` when nothing changed since `generation`, else the generation now and every entry
    /// (so `poll` copies nothing on an idle frame).
    pub fn snapshot_since(&self, generation: u64) -> Option<(u64, Vec<CommandRecord>)> {
        let now = self.generation();
        if now == generation {
            return None;
        }
        Some((now, self.records()))
    }

    /// How many of [`Self::records`]' first entries are the previous session's.
    pub fn previous_len(&self) -> usize {
        self.lock().previous
    }

    pub fn get(&self, id: u64) -> Option<CommandRecord> {
        self.lock()
            .entries
            .iter()
            .find(|e| e.record.id == id)
            .map(|e| e.record.clone())
    }

    pub fn len(&self) -> usize {
        self.lock().entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Rewrites every entry in place (scenes pin start times and durations so snapshots are
    /// the same on every run). The ids stay.
    pub fn restamp(&self, f: impl Fn(usize, &mut CommandRecord)) {
        let mut inner = self.lock();
        for (i, e) in inner.entries.iter_mut().enumerate() {
            let id = e.record.id;
            f(i, &mut e.record);
            e.record.id = id;
        }
        drop(inner);
        self.bump();
    }
}

impl CommandSink for CommandLog {
    fn record(&self, r: &CommandRecord) {
        let rec = redacted(r);
        let source = (r.id, r.invocation_id);
        let mut inner = self.lock();
        let at = inner
            .entries
            .iter()
            .rposition(|e| e.source == source && !e.record.outcome.is_finished());
        let stored = match at {
            Some(i) => {
                let e = &mut inner.entries[i];
                let id = e.record.id;
                e.record = CommandRecord { id, ..rec };
                e.record.clone()
            }
            None => {
                let id = inner.next_id;
                inner.next_id += 1;
                let record = CommandRecord { id, ..rec };
                inner.entries.push_back(Entry {
                    record: record.clone(),
                    source,
                });
                while inner.entries.len() > self.capacity {
                    inner.entries.pop_front();
                    inner.previous = inner.previous.saturating_sub(1);
                }
                record
            }
        };
        let store = inner.store.clone();
        drop(inner);
        if stored.outcome.is_finished()
            && let Some(s) = store
        {
            append_json(&*s, &JsonlFile::Commands, &stored);
        }
        self.bump();
    }
}

/// `r` with WB-048's value redaction over every text field.
fn redacted(r: &CommandRecord) -> CommandRecord {
    let red = Redactor::global();
    let s = |t: &str| red.redact(t).into_owned();
    CommandRecord {
        args: r.args.iter().map(|a| s(a)).collect(),
        cwd: r.cwd.as_ref().map(|p| s(&p.to_string_lossy()).into()),
        env_names: r.env_names.iter().map(|a| s(a)).collect(),
        label: r.label.as_deref().map(s),
        target: r.target.as_deref().map(s),
        outcome: match &r.outcome {
            Outcome::Failed { exit, code } => Outcome::Failed {
                exit: *exit,
                code: code.as_deref().map(s),
            },
            o => o.clone(),
        },
        ..r.clone()
    }
}

/// The log's filter chips: All, Mutating, Failed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LogFilter {
    #[default]
    All,
    Mutating,
    /// Failed, timed out, or never started.
    Failed,
}

impl LogFilter {
    pub const ALL: [LogFilter; 3] = [LogFilter::All, LogFilter::Mutating, LogFilter::Failed];

    pub fn label(self) -> &'static str {
        match self {
            LogFilter::All => "All",
            LogFilter::Mutating => "Mutating",
            LogFilter::Failed => "Failed",
        }
    }

    pub fn keeps(self, r: &CommandRecord) -> bool {
        match self {
            LogFilter::All => true,
            LogFilter::Mutating => r.mutating,
            LogFilter::Failed => is_failure(&r.outcome),
        }
    }
}

/// Failed, timed out or never started (not cancelled: someone chose that).
pub fn is_failure(o: &Outcome) -> bool {
    matches!(
        o,
        Outcome::Failed { .. } | Outcome::TimedOut | Outcome::SpawnFailed
    )
}

/// The error code a failed record carries, or `exit N`.
pub fn failure_code(o: &Outcome) -> Option<String> {
    match o {
        Outcome::Failed { code: Some(c), .. } => Some(c.clone()),
        Outcome::Failed { exit, code: None } => Some(format!("exit {exit}")),
        Outcome::TimedOut => Some("timeout".into()),
        Outcome::SpawnFailed => Some("spawn_failed".into()),
        _ => None,
    }
}

/// The records `f` keeps whose command, label, target or error code contains `text`
/// (case-insensitive; blank keeps all), in order.
pub fn filter<'a>(
    records: &'a [CommandRecord],
    text: &str,
    f: LogFilter,
) -> Vec<&'a CommandRecord> {
    let needle = text.trim().to_lowercase();
    records
        .iter()
        .filter(|r| f.keeps(r))
        .filter(|r| needle.is_empty() || haystack(r).contains(&needle))
        .collect()
}

fn haystack(r: &CommandRecord) -> String {
    let mut h = command_text(r);
    for part in [r.label.as_deref(), r.target.as_deref()]
        .into_iter()
        .flatten()
    {
        h.push('\n');
        h.push_str(part);
    }
    if let Some(c) = failure_code(&r.outcome) {
        h.push('\n');
        h.push_str(&c);
    }
    h.to_lowercase()
}

/// The command as run, quoted: `clickhousectl local clickhouse list --json`. Each argument is
/// value-redacted before it is quoted, so a redacted value stays one quoted word
/// (`'<redacted>'`), never a bare `<` a shell would read as a redirection.
pub fn command_text(r: &CommandRecord) -> String {
    let red = Redactor::global();
    std::iter::once("clickhousectl".to_owned())
        .chain(r.args.iter().map(|a| shell_quote(&red.redact(a))))
        .collect::<Vec<_>>()
        .join(" ")
}

/// One runnable line: `cd <cwd> && <command>` when the record has a cwd, else the command.
pub fn shell_line(r: &CommandRecord) -> String {
    let cmd = command_text(r);
    match &r.cwd {
        Some(d) => {
            let dir = Redactor::global().redact(&d.to_string_lossy()).into_owned();
            format!("cd {} && {cmd}", shell_quote(&dir))
        }
        None => cmd,
    }
}

/// POSIX single quotes where needed (`'` → `'\''`).
pub fn shell_quote(arg: &str) -> String {
    quote(arg)
}

/// A runnable bash script of `records` (oldest first): finished runs as commands, failed,
/// cancelled and timed-out ones as comments, queued and running ones skipped.
pub fn export_script(records: &[&CommandRecord], now: SystemTime) -> String {
    let lines: Vec<String> = records.iter().filter_map(|r| script_line(r)).collect();
    let n = lines.len();
    let mut out = String::new();
    out.push_str("#!/usr/bin/env bash\n");
    out.push_str(&format!(
        "# ClickHouse Workbench command log, {n} command{}, exported {}\n",
        if n == 1 { "" } else { "s" },
        utc_iso(now)
    ));
    out.push_str(
        "# Secrets are shown as <redacted>; supply them (e.g. CLICKHOUSE_CLOUD_API_SECRET) before running.\n",
    );
    out.push_str("set -euo pipefail\n");
    // Each line is built from redacted, quoted words; redacting the whole text again would
    // strip the quotes around `'<redacted>'`.
    for l in lines {
        out.push_str(&l);
        out.push('\n');
    }
    out
}

fn script_line(r: &CommandRecord) -> Option<String> {
    let line = shell_line(r);
    let took = r.duration_ms.map(duration).unwrap_or_default();
    let note = |what: String| {
        if took.is_empty() {
            what
        } else {
            format!("{what}, {took}")
        }
    };
    let (run, why) = match &r.outcome {
        Outcome::Queued | Outcome::Running => return None,
        Outcome::Ok => (true, note("ok".into())),
        Outcome::Cancelled => (false, "cancelled".into()),
        Outcome::TimedOut => (false, note("timed out".into())),
        o => (
            false,
            format!("failed: {}", failure_code(o).unwrap_or_default()),
        ),
    };
    Some(if run {
        format!("({line})   # {why}")
    } else {
        format!("# {line}   # {why}")
    })
}

/// "0.04 s", "2.10 s", "12.3 s", "2m 05s".
pub fn duration(ms: u64) -> String {
    let secs = Duration::from_millis(ms).as_secs_f64();
    match ms {
        0..10_000 => format!("{secs:.2} s"),
        10_000..60_000 => format!("{secs:.1} s"),
        _ => format!("{}m {:02}s", ms / 60_000, (ms / 1000) % 60),
    }
}

/// `HH:MM:SS` in UTC.
pub fn utc_hms(t: SystemTime) -> String {
    let (_, _, _, h, m, s) = civil(t);
    format!("{h:02}:{m:02}:{s:02}")
}

/// `2026-11-06T12:04:00Z`.
pub fn utc_iso(t: SystemTime) -> String {
    let (y, mo, d, h, m, s) = civil(t);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}

/// UTC date and time of `t` (before 1970 reads as 1970-01-01).
fn civil(t: SystemTime) -> (i64, u32, u32, u64, u64, u64) {
    let secs = t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Howard Hinnant's days-to-civil.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(mo <= 2);
    (y, mo, d, rem / 3600, (rem / 60) % 60, rem % 60)
}

#[cfg(test)]
#[path = "command_log_tests.rs"]
mod tests;
