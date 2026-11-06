//! `jobs.json` (`"version": 1`) and the restart rules (WB-010 "Persistence").
//!
//! On every state change the runner writes its pending jobs (spec, step index, step start as
//! wall-clock time, attempt count) and the last finished ones. On start:
//!
//! - a job that was in `PollUntil` resumes polling with its remaining timeout (wall clock);
//! - a job whose mutating `Run` had started becomes `Unknown` ("the app quit during this step");
//! - a job that had not started its first `Run` becomes `Cancelled`;
//! - a read `Run` simply runs again. No mutating command is ever re-issued on restart.
//!
//! The file is WB-007's [`FileKind::Jobs`] on a [`RawStore`], through the typed
//! [`Versioned`] layer: queued atomic writes, unknown keys kept, a corrupt file moved aside
//! ([`JobsLoad::recovery`]) and a newer one left untouched ([`JobsLoad::read_only`]).

use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use super::spec::StepSpec;
use super::{Job, JobState};
use crate::persist::{self, FileKind, RawStore, Recovery, Versioned};

/// `jobs.json`'s `version`.
pub const VERSION: u32 = 1;

/// What the runner knows about a job's step in progress beyond the job itself.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Progress {
    pub step_wall: Option<SystemTime>,
    /// The step's `Run` was submitted.
    pub run_started: bool,
    /// Polls issued this step (the backoff index).
    pub polls: u32,
}

#[derive(Serialize, Deserialize)]
pub struct Persisted {
    #[serde(flatten)]
    pub job: Job,
    #[serde(default)]
    pub step_wall: Option<SystemTime>,
    #[serde(default)]
    pub run_started: bool,
    #[serde(default)]
    pub polls: u32,
}

/// `jobs.json`.
#[derive(Serialize, Deserialize)]
pub struct JobsFile {
    pub version: u32,
    #[serde(default)]
    pub jobs: Vec<Persisted>,
    /// Keys this build doesn't know, written back as read.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl Default for JobsFile {
    fn default() -> Self {
        JobsFile {
            version: VERSION,
            jobs: Vec::new(),
            extra: serde_json::Map::new(),
        }
    }
}

impl Versioned for JobsFile {
    const CURRENT: u32 = VERSION;
    const KIND: FileKind = FileKind::Jobs;
}

/// How the runner writes `jobs.json` back: whether it may, and the keys it didn't understand.
#[derive(Clone, Debug, Default)]
pub struct FileMeta {
    /// A newer Workbench wrote it (or it couldn't be read): never written.
    pub read_only: bool,
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// Writes every job in `jobs` (the runner keeps only the last finished ones); a no-op when
/// `meta.read_only`.
pub fn write(
    s: &dyn RawStore,
    jobs: &[Job],
    progress: impl Fn(super::JobId) -> Progress,
    meta: &FileMeta,
) {
    let file = JobsFile {
        jobs: jobs
            .iter()
            .map(|j| {
                let p = progress(j.id);
                Persisted {
                    job: j.clone(),
                    step_wall: p.step_wall,
                    run_started: p.run_started,
                    polls: p.polls,
                }
            })
            .collect(),
        extra: meta.extra.clone(),
        ..JobsFile::default()
    };
    persist::save(s, &file, meta.read_only);
}

/// What [`read`] found.
#[derive(Default)]
pub struct JobsLoad {
    pub jobs: Vec<Persisted>,
    pub meta: FileMeta,
    /// It was corrupt, and was moved aside (`persist/recovered`).
    pub recovery: Option<Recovery>,
}

/// The saved jobs: none when there is no file or it was corrupt (moved aside); what parses of a
/// newer file, marked read-only.
pub fn read(s: &dyn RawStore) -> JobsLoad {
    let l = persist::load::<JobsFile>(s);
    JobsLoad {
        jobs: l.value.jobs,
        meta: FileMeta {
            read_only: l.read_only,
            extra: l.value.extra,
        },
        recovery: l.recovery,
    }
}

/// How a resumed step picks up.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Resume {
    pub step_wall: Option<SystemTime>,
    pub polls: u32,
    /// Seconds already spent in the step (wall clock).
    pub spent: f64,
}

/// Applies the restart rules to one saved job at `wall`.
pub fn restart(p: Persisted, wall: SystemTime) -> (Job, Option<Resume>) {
    let mut job = p.job;
    let since = |t: SystemTime| wall.duration_since(t).map_or(0.0, |d| d.as_secs_f64());
    let end = |job: &mut Job, state: JobState, note: Option<&str>| {
        job.state = state;
        job.note = note.map(str::to_owned);
        job.secs = Some(since(job.started));
        if let Some(h) = job.history.last_mut()
            && h.outcome.is_none()
        {
            h.outcome = Some(job.state.key().to_owned());
        }
    };
    let (step, attempt) = match &job.state {
        JobState::Queued => {
            end(
                &mut job,
                JobState::Cancelled,
                Some("The app quit before it started."),
            );
            return (job, None);
        }
        JobState::Running { step, attempt } => (*step, *attempt),
        _ => return (job, None),
    };
    let Some(spec) = job.spec.steps.get(step).cloned() else {
        end(&mut job, JobState::Cancelled, None);
        return (job, None);
    };
    let resume = Some(Resume {
        step_wall: p.step_wall,
        polls: p.polls,
        spent: p.step_wall.map_or(0.0, since),
    });
    match spec {
        StepSpec::PollUntil { .. } => (job, resume),
        StepSpec::Run { inv, label } if inv.mutating => {
            let earlier_write = job.spec.steps[..step]
                .iter()
                .any(|s| matches!(s, StepSpec::Run { inv, .. } if inv.mutating));
            if p.run_started {
                let reason = "The app quit during this step: we don't know if it applied.";
                let state = JobState::Unknown {
                    reason: reason.to_owned(),
                };
                end(&mut job, state, None);
            } else if earlier_write {
                let state = JobState::Unknown {
                    reason: format!("The app quit before “{label}”."),
                };
                end(&mut job, state, None);
            } else {
                end(
                    &mut job,
                    JobState::Cancelled,
                    Some("The app quit before it started."),
                );
            }
            (job, None)
        }
        // A read is safe to run again.
        StepSpec::Run { .. } => {
            job.state = JobState::Running { step, attempt };
            (job, resume)
        }
    }
}
