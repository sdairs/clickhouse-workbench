//! Source 1: WB-008's command log, live and in-process. Only `mutating` records become events
//! (start, stop, create, delete, scale, install, auth login/logout…); reads never. A record is
//! an event once it has ended (FU-17): a start still running isn't "started dev" yet. Records are
//! already redacted by the log (flag values, then WB-048's value redaction).
//!
//! A batch carries every mutating record the log holds and replaces the source's previous
//! records, so a record that left the log's ring leaves the timeline with it.

use wb_chctl::CommandRecord;

use crate::activity::{HealthState, SourceBatch, SourceHealth, SourceKind, SourceRecord, Ts};

/// The health strip's name for the command log.
pub const NAME: &str = "commands";

/// The batch for `records` (the log's current entries, oldest first). The log is live, so its
/// chip carries no fetch time (`_now` is kept for the sources' common shape).
pub fn batch(records: &[CommandRecord], _now: Ts) -> SourceBatch {
    SourceBatch {
        records: records
            .iter()
            .filter(|r| r.mutating && r.outcome.is_finished())
            .cloned()
            .map(SourceRecord::Command)
            .collect(),
        health: Some(SourceHealth {
            name: NAME.to_owned(),
            kind: SourceKind::CommandLog,
            label: "Command log".to_owned(),
            state: HealthState::Ok,
            last_fetched: None,
        }),
        replace: Some((SourceKind::CommandLog, String::new())),
    }
}

/// The outcome of a command record.
pub fn outcome(r: &CommandRecord) -> crate::activity::Outcome {
    use crate::activity::Outcome as O;
    use wb_chctl::Outcome as C;
    match &r.outcome {
        C::Queued | C::Running => O::Running,
        C::Ok => O::Ok,
        C::Failed { exit, code } => O::Failed {
            code: code.clone().or_else(|| Some(format!("exit {exit}"))),
        },
        C::Cancelled => O::Cancelled,
        // A timed-out command may still have done its work (FU-17): unknown, not failed.
        C::TimedOut => O::Unknown,
        C::SpawnFailed => O::Failed {
            code: Some("spawn".to_owned()),
        },
    }
}
