//! `CommandRecord`: what the command log knows about one invocation, emitted at queue, start and
//! finish. Args are redacted before they get here.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Instant, SystemTime};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::invocation::Invocation;

/// One invocation in the command log. Emitted several times with the same `id` as it progresses.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CommandRecord {
    /// Unique per runner; the sink replaces earlier records with the same id.
    pub id: u64,
    /// Also set as `CLICKHOUSECTL_INVOCATION_ID` in the child env (CHG-02 merges on it).
    pub invocation_id: Uuid,
    /// Redacted args after the binary name.
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    /// Names of the invocation's own env entries (values are never recorded).
    pub env_names: Vec<String>,
    /// When the record was queued, then when the process started.
    pub started_at: SystemTime,
    /// Set when finished; time waiting for a permit is not counted.
    pub duration_ms: Option<u64>,
    pub outcome: Outcome,
    pub mutating: bool,
    pub actor: String,
    pub label: Option<String>,
    pub target: Option<String>,
    /// Time waiting for a Cloud budget token or a rate-limit pause (FU-20); `None` for local
    /// commands and records from before the budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued_ms: Option<u64>,
}

/// Where an invocation is. `Failed.exit` is the exit code, `-1` when killed by a signal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Outcome {
    Queued,
    Running,
    Ok,
    Failed { exit: i32, code: Option<String> },
    Cancelled,
    TimedOut,
    SpawnFailed,
}

impl Outcome {
    pub fn is_finished(&self) -> bool {
        !matches!(self, Self::Queued | Self::Running)
    }
}

impl CommandRecord {
    /// A `Queued` record for `inv`.
    pub fn for_invocation(id: u64, invocation_id: Uuid, inv: &Invocation, actor: &str) -> Self {
        Self {
            id,
            invocation_id,
            args: inv.redacted_args(),
            cwd: inv.cwd.clone(),
            env_names: inv.env_names(),
            started_at: SystemTime::now(),
            duration_ms: None,
            outcome: Outcome::Queued,
            mutating: inv.mutating,
            actor: actor.to_owned(),
            label: inv.label.clone(),
            target: inv.target.clone(),
            queued_ms: inv.budget.map(|t| t.queued_ms),
        }
    }
}

/// Where a record's `started_at` comes from: the wall clock, or a fixed instant so headless
/// scenes stamp the same time on every run (FU-15).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Clock {
    #[default]
    System,
    Fixed(SystemTime),
}

impl Clock {
    pub fn now(self) -> SystemTime {
        match self {
            Self::System => SystemTime::now(),
            Self::Fixed(t) => t,
        }
    }
}

/// Receives every record update. WB-008's store lives above this crate and implements it.
pub trait CommandSink: Send + Sync {
    fn record(&self, r: &CommandRecord);
}

/// A sink that keeps every update, for tests.
#[derive(Default)]
pub struct VecSink(Mutex<Vec<CommandRecord>>);

impl VecSink {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Every update, in order.
    pub fn records(&self) -> Vec<CommandRecord> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The latest update per id, in first-seen order.
    pub fn latest(&self) -> Vec<CommandRecord> {
        let mut out: Vec<CommandRecord> = Vec::new();
        for r in self.records() {
            match out.iter_mut().find(|o| o.id == r.id) {
                Some(o) => *o = r,
                None => out.push(r),
            }
        }
        out
    }
}

impl CommandSink for VecSink {
    fn record(&self, r: &CommandRecord) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(r.clone());
    }
}

/// Drives one record through queue → start → finish. Dropping it unfinished records `Cancelled`,
/// which is how a dropped `run` future is logged. `FakeChctl` and hand-made records use it too.
pub struct CommandTracker {
    sink: Arc<dyn CommandSink>,
    record: CommandRecord,
    started: Option<Instant>,
    clock: Clock,
}

impl CommandTracker {
    /// Emits the `Queued` record.
    pub fn queued(sink: Arc<dyn CommandSink>, record: CommandRecord) -> Self {
        sink.record(&record);
        Self {
            sink,
            record,
            started: None,
            clock: Clock::System,
        }
    }

    /// [`queued`](Self::queued), stamping `started_at` (now and at `running`) from `clock`.
    pub fn queued_with_clock(
        sink: Arc<dyn CommandSink>,
        mut record: CommandRecord,
        clock: Clock,
    ) -> Self {
        record.started_at = clock.now();
        let mut t = Self::queued(sink, record);
        t.clock = clock;
        t
    }

    pub fn record(&self) -> &CommandRecord {
        &self.record
    }

    /// Emits `Running` and starts the clock.
    pub fn running(&mut self) {
        self.started = Some(Instant::now());
        self.record.started_at = self.clock.now();
        self.record.outcome = Outcome::Running;
        self.sink.record(&self.record);
    }

    /// Emits the final record and returns it.
    pub fn finish(mut self, outcome: Outcome) -> CommandRecord {
        self.complete(outcome);
        self.record.clone()
    }

    fn complete(&mut self, outcome: Outcome) {
        self.record.duration_ms = Some(self.started.map_or(0, |s| {
            u64::try_from(s.elapsed().as_millis()).unwrap_or(u64::MAX)
        }));
        self.record.outcome = outcome;
        self.sink.record(&self.record);
    }
}

impl Drop for CommandTracker {
    fn drop(&mut self) {
        if !self.record.outcome.is_finished() {
            self.complete(Outcome::Cancelled);
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn dropped_tracker_records_cancelled() {
        let sink = VecSink::new();
        let rec = CommandRecord::for_invocation(7, Uuid::new_v4(), &Invocation::new(["x"]), "a");
        let mut t = CommandTracker::queued(sink.clone(), rec);
        t.running();
        drop(t);
        let outcomes: Vec<_> = sink.records().into_iter().map(|r| r.outcome).collect();
        assert_eq!(
            outcomes,
            [Outcome::Queued, Outcome::Running, Outcome::Cancelled]
        );
    }

    #[test]
    fn a_fixed_clock_stamps_queue_and_start() {
        let at = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_793_970_000);
        let sink = VecSink::new();
        let rec = CommandRecord::for_invocation(3, Uuid::new_v4(), &Invocation::new(["x"]), "a");
        let mut t = CommandTracker::queued_with_clock(sink.clone(), rec, Clock::Fixed(at));
        t.running();
        let done = t.finish(Outcome::Ok);
        assert_eq!(done.started_at, at);
        assert!(sink.records().iter().all(|r| r.started_at == at));
    }

    #[test]
    fn record_round_trips_as_json() {
        let rec = CommandRecord::for_invocation(1, Uuid::new_v4(), &Invocation::new(["x"]), "a");
        let s = serde_json::to_string(&rec).expect("serialize");
        let back: CommandRecord = serde_json::from_str(&s).expect("deserialize");
        assert_eq!(back, rec);
    }
}
