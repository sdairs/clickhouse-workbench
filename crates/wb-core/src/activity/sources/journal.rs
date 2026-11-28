//! Source 2: the clickhousectl journal (CHG-02), `~/.clickhouse/journal/journal.jsonl`. CHG-02 is
//! not built, so the file is normally absent and the source chip says "not available (CHG-02)".
//!
//! [`JournalEntry`] follows CHG-02's line schema; every field is defaulted and unknown ones are
//! kept (`extra`), so field changes don't break decoding. A mutating command writes a `start` line
//! and an `end` line with the same `id`; the store keys entries by `id`, so the end replaces the
//! start. [`journal_tail`] reads whole lines from a byte offset (WB-047 tails the file with it).

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::TargetId;
use crate::activity::{HealthState, Outcome, SECOND, SourceHealth, SourceKind, Ts, parse_time};

/// The health strip's name for the journal.
pub const NAME: &str = "journal";
/// What the chip says while CHG-02 is missing.
pub const NOT_AVAILABLE: &str = "not available (CHG-02)";
/// The most one tail reads (a rotation-size file is read over several polls).
pub const READ_LIMIT: u64 = 1 << 20;

/// `~/.clickhouse/journal/journal.jsonl` under `home`.
pub fn default_path(home: &Path) -> PathBuf {
    home.join(".clickhouse")
        .join("journal")
        .join("journal.jsonl")
}

/// One journal line.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct JournalEntry {
    #[serde(default)]
    pub v: u32,
    #[serde(default)]
    pub id: String,
    /// `CLICKHOUSECTL_INVOCATION_ID` when the caller set one (the workbench does).
    #[serde(default)]
    pub invocation_id: Option<String>,
    /// `CLICKHOUSECTL_SESSION` (a dock session's id).
    #[serde(default)]
    pub session: Option<String>,
    /// `start` or `end`.
    #[serde(default)]
    pub phase: Option<String>,
    #[serde(default)]
    pub ts: Option<String>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub actor: JournalActor,
    /// The command path (`cloud service scale`).
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub flags: Vec<String>,
    #[serde(default)]
    pub positionals: Vec<String>,
    #[serde(default)]
    pub mutating: bool,
    #[serde(default)]
    pub targets: Vec<JournalTarget>,
    #[serde(default)]
    pub project: Option<String>,
    /// `ok`, `error`, `cancelled`.
    #[serde(default)]
    pub outcome: Option<String>,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub error_code: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// `actor`: CHG-02's vocabulary (`human`, `agent:<profile>`, `app:<name>`, `ci`, `unknown`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct JournalActor {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// One resolved target: `local_clickhouse {name, project}`, `cloud_service {org_id, service_id}`,
/// `cloud_postgres {org_id, postgres_id}`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct JournalTarget {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub org_id: Option<String>,
    #[serde(default)]
    pub service_id: Option<String>,
    #[serde(default)]
    pub postgres_id: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl JournalTarget {
    pub fn target_id(&self) -> Option<TargetId> {
        match self.kind.as_str() {
            "local_clickhouse" => Some(TargetId::LocalClickHouse {
                project: PathBuf::from(self.project.as_deref()?),
                name: self.name.clone()?,
            }),
            "cloud_service" => Some(TargetId::CloudService {
                org: self.org_id.clone()?,
                id: self.service_id.clone()?,
            }),
            "cloud_postgres" => Some(TargetId::CloudPostgres {
                org: self.org_id.clone()?,
                id: self
                    .postgres_id
                    .clone()
                    .or_else(|| self.service_id.clone())?,
            }),
            _ => None,
        }
    }
}

impl JournalEntry {
    /// The line's own time (the end for an `end` line).
    pub fn ts(&self) -> Option<Ts> {
        self.ts.as_deref().and_then(parse_time)
    }

    /// When the command started: an end line's time minus its duration.
    pub fn started_at(&self) -> Ts {
        let ts = self.ts().unwrap_or(0);
        match (self.phase.as_deref(), self.duration_ms) {
            (Some("end"), Some(ms)) => ts - i64::try_from(ms).unwrap_or(0) * 1000,
            _ => ts,
        }
    }

    /// When the command ended (its start while it runs).
    pub fn ended_at(&self) -> Ts {
        self.ts().unwrap_or(0)
    }

    pub fn running(&self) -> bool {
        self.phase.as_deref() == Some("start")
    }

    pub fn target(&self) -> Option<TargetId> {
        self.targets.iter().find_map(JournalTarget::target_id)
    }

    pub fn outcome(&self) -> Outcome {
        if self.running() {
            return Outcome::Running;
        }
        match self.outcome.as_deref() {
            Some("ok") => Outcome::Ok,
            Some("cancelled") => Outcome::Cancelled,
            Some("error") => Outcome::Failed {
                code: self
                    .error_code
                    .clone()
                    .or_else(|| self.exit_code.map(|c| format!("exit {c}"))),
            },
            _ => Outcome::Unknown,
        }
    }

    /// A query path that can run DDL (`local client`, `cloud clickhouse|ch|service query`).
    pub fn runs_sql(&self) -> bool {
        let words: Vec<&str> = self.command.split_whitespace().collect();
        matches!(self.command.as_str(), "local client" | "remote query")
            || wb_chctl::invocation::cloud_clickhouse_verb(&words) == Some("query")
    }

    /// Whether `ts` falls in this entry's run, widened by `slack` microseconds either side.
    pub fn covers(&self, ts: Ts, slack: Ts) -> bool {
        ts >= self.started_at() - slack && ts <= self.ended_at().max(self.started_at()) + slack
    }
}

/// Reads the complete lines of `path` from byte `from_offset` (at most [`READ_LIMIT`] bytes) and
/// returns them with the offset after the last complete line. A torn last line is left for the
/// next read; a line that isn't a journal entry is skipped. A file shorter than `from_offset` was
/// rotated: reading starts again at 0.
pub fn journal_tail(path: &Path, from_offset: u64) -> io::Result<(Vec<JournalEntry>, u64)> {
    let mut f = File::open(path)?;
    let len = f.metadata()?.len();
    let start = if len < from_offset { 0 } else { from_offset };
    f.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    f.take(READ_LIMIT).read_to_end(&mut buf)?;
    let Some(last_nl) = buf.iter().rposition(|b| *b == b'\n') else {
        return Ok((Vec::new(), start));
    };
    let entries = buf[..last_nl]
        .split(|b| *b == b'\n')
        .filter(|l| !l.iter().all(u8::is_ascii_whitespace))
        .filter_map(|l| serde_json::from_slice::<JournalEntry>(l).ok())
        .filter(|e| !e.id.is_empty())
        .collect();
    Ok((entries, start + last_nl as u64 + 1))
}

/// The journal's health after a read: ok, or "not available (CHG-02)" when the file is absent.
pub fn health(result: &io::Result<()>, now: Ts) -> SourceHealth {
    let (state, last_fetched) = match result {
        Ok(()) => (HealthState::Ok, Some(now)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            (HealthState::NotAvailable(NOT_AVAILABLE.to_owned()), None)
        }
        Err(e) => (
            HealthState::Error {
                code: format!("{:?}", e.kind()).to_lowercase(),
                message: e.to_string(),
                held: false,
            },
            None,
        ),
    };
    SourceHealth {
        name: NAME.to_owned(),
        kind: SourceKind::Journal,
        label: "chctl journal".to_owned(),
        state,
        last_fetched,
    }
}

/// How far apart a `local client` entry and a native-protocol DDL row may be (rule 7).
pub const LINK_SLACK: Ts = 5 * SECOND;

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::io::Write;

    use super::*;

    pub const FIXTURE: &str = include_str!("../../../../../fixtures/activity/journal.jsonl");

    #[test]
    fn decodes_the_fixture_and_unknown_fields() {
        let entries: Vec<JournalEntry> = FIXTURE
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(entries.len(), 7);
        let scale = entries
            .iter()
            .find(|e| e.error_code.as_deref() == Some("http_4xx"))
            .unwrap();
        assert_eq!(scale.actor.id, "human");
        assert!(scale.extra.contains_key("failure"));
        assert_eq!(
            scale.outcome(),
            Outcome::Failed {
                code: Some("http_4xx".into())
            }
        );
        assert!(matches!(
            scale.target(),
            Some(TargetId::CloudService { .. })
        ));
        let client = entries.iter().find(|e| e.runs_sql()).unwrap();
        assert_eq!(
            client.started_at(),
            client.ended_at() - client.duration_ms.unwrap() as i64 * 1000
        );
        let odd: JournalEntry = serde_json::from_str(r#"{"id":"x","new_field":[1]}"#).unwrap();
        assert_eq!(odd.outcome(), Outcome::Unknown);
        assert!(odd.extra.contains_key("new_field"));
    }

    #[test]
    fn tail_reads_whole_lines_from_an_offset() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("journal.jsonl");
        assert_eq!(
            journal_tail(&p, 0).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        let mut f = File::create(&p).unwrap();
        let first = FIXTURE.lines().next().unwrap();
        writeln!(f, "{first}").unwrap();
        write!(f, "not json\n{{\"id\":\"torn").unwrap();
        f.flush().unwrap();
        let (got, off) = journal_tail(&p, 0).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(off as usize, first.len() + 1 + "not json\n".len());
        // The torn line completes.
        writeln!(f, "\"}}").unwrap();
        f.flush().unwrap();
        let (more, off2) = journal_tail(&p, off).unwrap();
        assert_eq!(more.len(), 1);
        assert_eq!(more[0].id, "torn");
        assert_eq!(off2, std::fs::metadata(&p).unwrap().len());
        // Rotated: shorter than the offset reads from the start.
        std::fs::write(&p, format!("{first}\n")).unwrap();
        let (again, _) = journal_tail(&p, off2).unwrap();
        assert_eq!(again.len(), 1);
    }

    #[test]
    fn health_says_not_available_without_the_file() {
        let h = health(&Err(io::Error::from(io::ErrorKind::NotFound)), 5);
        assert_eq!(h.state, HealthState::NotAvailable(NOT_AVAILABLE.into()));
        assert_eq!(health(&Ok(()), 5).last_fetched, Some(5));
    }
}
