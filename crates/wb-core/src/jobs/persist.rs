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
//! **WB-007 seam.** The file is written through [`JobStore`], a two-method stand-in for WB-007's
//! `RawStore` (`read(FileKind::Jobs)` / `write(FileKind::Jobs, bytes)`), which was not on the
//! integration tip when this landed. When it is, implement `JobStore` for `dyn RawStore` (or
//! switch `JobRunner::new` to take `Arc<dyn RawStore>`) and route versions and corruption
//! through its `Versioned` helpers; the bytes stay the same.

use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use super::spec::StepSpec;
use super::{Job, JobState};

/// `jobs.json`'s `version`.
pub const VERSION: u32 = 1;

/// Where `jobs.json`'s bytes live (WB-007's `RawStore` once it exists; see the module docs).
pub trait JobStore: Send + Sync {
    /// The file's bytes, `None` when there is no file.
    fn read(&self) -> Option<Vec<u8>>;
    /// Replaces the file (WB-007 queues, coalesces and writes atomically).
    fn write(&self, bytes: Vec<u8>);
}

/// An in-memory `jobs.json`: tests, and headless runs until WB-007 picks the store.
#[derive(Default)]
pub struct MemoryJobStore {
    bytes: Mutex<Option<Vec<u8>>>,
}

impl MemoryJobStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// The last bytes written.
    pub fn bytes(&self) -> Option<Vec<u8>> {
        self.bytes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl JobStore for MemoryJobStore {
    fn read(&self) -> Option<Vec<u8>> {
        self.bytes()
    }

    fn write(&self, bytes: Vec<u8>) {
        *self.bytes.lock().unwrap_or_else(PoisonError::into_inner) = Some(bytes);
    }
}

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

#[derive(Serialize, Deserialize)]
struct JobsFile {
    version: u32,
    jobs: Vec<Persisted>,
}

/// Writes every job in `jobs` (the runner keeps only the last finished ones).
pub fn write(s: &dyn JobStore, jobs: &[Job], progress: impl Fn(super::JobId) -> Progress) {
    let file = JobsFile {
        version: VERSION,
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
    };
    match serde_json::to_vec_pretty(&file) {
        Ok(bytes) => s.write(bytes),
        Err(e) => tracing_free_warn(&format!("jobs.json not saved: {e}")),
    }
}

/// The saved jobs, or `None` when there is no file, it is from a newer app, or it is corrupt
/// (WB-007 moves a corrupt file aside; until then it is ignored and overwritten).
pub fn read(s: &dyn JobStore) -> Option<Vec<Persisted>> {
    let bytes = s.read()?;
    match serde_json::from_slice::<JobsFile>(&bytes) {
        Ok(f) if f.version <= VERSION => Some(f.jobs),
        Ok(f) => {
            tracing_free_warn(&format!("jobs.json is version {}; ignored", f.version));
            None
        }
        Err(e) => {
            tracing_free_warn(&format!("jobs.json is unreadable ({e}); ignored"));
            None
        }
    }
}

/// wb-core has no logging dependency; WB-007's recovery toast replaces this.
fn tracing_free_warn(msg: &str) {
    if cfg!(debug_assertions) {
        eprintln!("wb-core: {msg}");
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
