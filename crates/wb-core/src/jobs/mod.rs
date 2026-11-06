//! Jobs: long operations (start a Cloud service, install a version, create a server) as a
//! sequence of steps that issue a chctl command, then poll a getter with backoff until the
//! intended state, a failure state or a timeout (WB-010, contract rules 2 and 3).
//!
//! - [`spec`]: what a job is ([`JobSpec`], [`StepSpec`], [`InvocationSpec`], [`Check`]).
//! - [`check`]: evaluating a check on a getter's JSON, and which poll errors are transient.
//! - [`runner`]: [`JobRunner`], sans-IO like the refresh scheduler: `tick(now, wall, driver)`.
//! - [`persist`]: `jobs.json` and the restart rules.
//!
//! A mutating command is never retried and never re-issued on restart: when we can't tell whether
//! it applied, the job ends `Unknown` and offers Re-check, which runs one read.

pub mod check;
pub mod persist;
pub mod runner;
pub mod spec;

use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use wb_chctl::ChctlError;

use crate::model::AppTime;

pub use persist::{JobStore, MemoryJobStore};
pub use runner::{JobRunner, target_kind};
pub use spec::{
    Backoff, CREATE_TIMEOUT_SECS, Check, InvocationSpec, JobSpec, LOCAL_START_TIMEOUT_SECS,
    NotFound, POLL_TIMEOUT_SECS, Select, StepSpec,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct JobId(pub u64);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum JobState {
    /// Started but not yet ticked.
    Queued,
    /// On step `step`; `attempt` counts the invocations issued for it (polls repeat).
    Running {
        step: usize,
        attempt: u32,
    },
    Succeeded,
    /// It failed. `maybe_applied`: a mutating step failed, so the change may have partly
    /// applied; the job offers Re-check, never Retry.
    Failed {
        error: JobError,
        maybe_applied: bool,
    },
    /// We don't know how it ended ("we don't know if it applied"); offers Re-check.
    Unknown {
        reason: String,
    },
    Cancelled,
}

impl JobState {
    pub fn is_finished(&self) -> bool {
        !matches!(self, Self::Queued | Self::Running { .. })
    }

    /// `queued`, `running`, `succeeded`, `failed`, `unknown`, `cancelled`.
    pub fn key(&self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running { .. } => "running",
            Self::Succeeded => "succeeded",
            Self::Failed { .. } => "failed",
            Self::Unknown { .. } => "unknown",
            Self::Cancelled => "cancelled",
        }
    }

    /// Whether Re-check applies: the outcome is unknown, or a write failed and may have applied.
    pub fn can_recheck(&self) -> bool {
        matches!(
            self,
            Self::Unknown { .. }
                | Self::Failed {
                    maybe_applied: true,
                    ..
                }
        )
    }
}

/// A failure as the error envelope gave it: branch on `code` only.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobError {
    pub code: String,
    pub message: String,
    pub details: Option<String>,
    /// The envelope's `guidance[]`, as text ("List servers: clickhousectl local clickhouse list").
    #[serde(default)]
    pub guidance: Vec<String>,
}

/// `JobError::code` for exit 4: the inspector and toasts offer "Sign in" (WB-016).
pub const AUTH_REQUIRED: &str = "auth_required";

impl JobError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
            ..Self::default()
        }
    }

    pub fn from_chctl(e: &ChctlError) -> Self {
        let code = crate::inventory::error_code(e);
        let mut out = Self::new(
            if matches!(e, ChctlError::AuthRequired { .. }) {
                AUTH_REQUIRED
            } else {
                &code
            },
            e.to_string(),
        );
        if let ChctlError::Runtime { details, .. } = e {
            out.details = details.clone();
        }
        if let Some(env) = e.envelope() {
            out.guidance = env
                .guidance
                .iter()
                .filter_map(|g| match (&g.message, &g.command) {
                    (Some(m), Some(c)) => Some(format!("{m}: {c}")),
                    (Some(m), None) => Some(m.clone()),
                    (None, Some(c)) => Some(c.clone()),
                    (None, None) => None,
                })
                .collect();
        }
        out
    }

    pub fn is_auth(&self) -> bool {
        self.code == AUTH_REQUIRED
    }
}

/// One step as it ran.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StepRecord {
    pub step: usize,
    pub label: String,
    pub started: SystemTime,
    /// Invocations issued for the step.
    pub attempts: u32,
    /// Set when the step ended.
    pub secs: Option<f64>,
    /// How it ended: `done`, `running`, `failed`, `unknown`, `cancelled`.
    pub outcome: Option<String>,
    /// When the step started, on the app clock; re-derived from `started` after a restart.
    #[serde(skip)]
    pub started_at: AppTime,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub id: JobId,
    pub spec: JobSpec,
    pub state: JobState,
    /// Wall-clock start, used only for restart arithmetic and display after a restart.
    pub started: SystemTime,
    pub history: Vec<StepRecord>,
    /// `CommandRecord::id`s of its successful invocations (the command log links them).
    pub command_ids: Vec<u64>,
    /// Every distinct invocation it issued, as a shell line, in order.
    pub commands: Vec<String>,
    /// A sentence about how it ended beyond its state ("the change itself goes on").
    pub note: Option<String>,
    /// The last value its poll saw (`starting`).
    pub last_value: Option<String>,
    /// Seconds from start to finish, once finished.
    pub secs: Option<f64>,
    /// The app-clock start, for the elapsed column.
    #[serde(skip)]
    pub started_at: AppTime,
}

impl Job {
    /// Seconds it has run (to its end once finished).
    pub fn elapsed(&self, now: AppTime) -> f64 {
        self.secs.unwrap_or((now - self.started_at).max(0.0))
    }

    /// The label of the step it is on (or ended on).
    pub fn step_label(&self) -> Option<&str> {
        let i = match &self.state {
            JobState::Running { step, .. } => *step,
            _ => self.history.last()?.step,
        };
        self.spec.steps.get(i).map(StepSpec::label)
    }
}

/// A job reached a finished state: what the toasts read.
#[derive(Clone, Debug, PartialEq)]
pub struct JobEvent {
    pub id: JobId,
    pub state: JobState,
}
