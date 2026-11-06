//! What a job is made of: a title, a target and steps, all serialisable so `jobs.json` can hold
//! the spec of a pending job (WB-010 "Persistence").
//!
//! A step's command is an [`InvocationSpec`], never a `wb_chctl::Invocation`: the spec has no
//! secret fields, so nothing secret ever reaches the file. A step that needs a secret re-reads it
//! (WB-048) when it runs, and a resumed job only ever re-runs reads.

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use wb_chctl::Invocation;

/// The default `PollUntil` timeout: 10 minutes (Cloud start, stop, wake, scale).
pub const POLL_TIMEOUT_SECS: u64 = 10 * 60;
/// Creating a Cloud service: 20 minutes.
pub const CREATE_TIMEOUT_SECS: u64 = 20 * 60;
/// Starting a local server: 3 minutes.
pub const LOCAL_START_TIMEOUT_SECS: u64 = 3 * 60;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobSpec {
    /// "Start events".
    pub title: String,
    /// The target it acts on, as `TargetId::key()`.
    pub target: Option<String>,
    pub steps: Vec<StepSpec>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum StepSpec {
    /// Issues one invocation once.
    Run { label: String, inv: InvocationSpec },
    /// Repeats a read with backoff until `check` says done or failed, or `timeout_secs` passes.
    PollUntil {
        label: String,
        inv: InvocationSpec,
        check: Check,
        timeout_secs: u64,
    },
}

impl StepSpec {
    pub fn label(&self) -> &str {
        match self {
            Self::Run { label, .. } | Self::PollUntil { label, .. } => label,
        }
    }

    pub fn inv(&self) -> &InvocationSpec {
        match self {
            Self::Run { inv, .. } | Self::PollUntil { inv, .. } => inv,
        }
    }

    pub fn is_poll(&self) -> bool {
        matches!(self, Self::PollUntil { .. })
    }
}

/// A chctl invocation without secrets: what a step runs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvocationSpec {
    /// Arguments after the binary name, `--json` included.
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub mutating: bool,
    /// `None` uses the runner's read or mutating default.
    pub timeout_secs: Option<u64>,
}

impl InvocationSpec {
    /// A read.
    pub fn read<I: IntoIterator<Item = S>, S: Into<String>>(args: I) -> Self {
        Self {
            args: args.into_iter().map(Into::into).collect(),
            ..Self::default()
        }
    }

    /// A write: its failure may have partly applied, and it is never re-issued on restart.
    pub fn mutating<I: IntoIterator<Item = S>, S: Into<String>>(args: I) -> Self {
        Self {
            mutating: true,
            ..Self::read(args)
        }
    }

    pub fn cwd(mut self, p: Option<PathBuf>) -> Self {
        self.cwd = p;
        self
    }

    /// The invocation the driver runs, labelled for the command log.
    pub fn to_invocation(&self, label: &str, target: Option<&str>) -> Invocation {
        let mut inv = Invocation::new(self.args.iter().cloned()).label(label);
        inv.cwd = self.cwd.clone();
        inv.mutating = self.mutating;
        inv.timeout = self.timeout_secs.map(Duration::from_secs);
        inv.target = target.map(str::to_owned);
        inv
    }

    /// The command as a shell line (`clickhousectl cloud service get … --json`).
    pub fn display(&self) -> String {
        self.to_invocation("", None).display()
    }
}

/// When a poll is finished: the string at `pointer` (inside the element `select` picks, if any)
/// is in `done` or `failed`; anything else keeps polling. Non-string values compare by their JSON
/// text (`true`, `3`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    /// A JSON pointer (`/state`), relative to the selected element when `select` is set.
    pub pointer: String,
    pub done: Vec<String>,
    pub failed: Vec<String>,
    /// What `resource_not_found` (or a `select` that finds nothing) means.
    pub not_found: NotFound,
    pub select: Option<Select>,
}

impl Check {
    /// `/state` in `done`, else `failed`; a missing resource fails.
    pub fn state(done: &[&str], failed: &[&str]) -> Self {
        Self {
            pointer: "/state".to_owned(),
            done: done.iter().map(|s| (*s).to_owned()).collect(),
            failed: failed.iter().map(|s| (*s).to_owned()).collect(),
            ..Self::default()
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum NotFound {
    /// The resource being gone is the goal (delete jobs).
    Done,
    #[default]
    Failed,
}

/// Picks one element of an array: the one whose `key` field equals `equals` (a server by name
/// in `local clickhouse list --json`'s `/servers`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Select {
    pub array_pointer: String,
    pub key: String,
    pub equals: String,
}

/// Poll backoff in seconds (contract rule 2): 2, 3, 4.5, … capped at 15.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Backoff {
    pub initial: f64,
    pub factor: f64,
    pub cap: f64,
}

impl Default for Backoff {
    fn default() -> Self {
        Self {
            initial: 2.0,
            factor: 1.5,
            cap: 15.0,
        }
    }
}

impl Backoff {
    /// The wait after the `n`th consecutive poll of a step (`n` from 0).
    pub fn delay(&self, n: u32) -> f64 {
        let exp = i32::try_from(n.min(64)).unwrap_or(64);
        (self.initial * self.factor.powi(exp)).min(self.cap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_is_2_3_4_5_capped_at_15() {
        let b = Backoff::default();
        let d: Vec<f64> = (0..8).map(|n| b.delay(n)).collect();
        assert_eq!(d, [2.0, 3.0, 4.5, 6.75, 10.125, 15.0, 15.0, 15.0]);
    }

    #[test]
    fn invocation_spec_carries_labels_and_no_secrets() {
        let s = InvocationSpec::mutating(["cloud", "service", "start", "id", "--json"]);
        let inv = s.to_invocation("Start service", Some("cloud-service:o:id"));
        assert!(inv.mutating);
        assert_eq!(inv.label.as_deref(), Some("Start service"));
        assert_eq!(inv.target.as_deref(), Some("cloud-service:o:id"));
        assert!(inv.secret_env.is_empty() && inv.stdin_secret.is_none());
        assert_eq!(s.display(), "clickhousectl cloud service start id --json");
    }

    #[test]
    fn a_spec_round_trips_through_json() {
        let spec = JobSpec {
            title: "Stop dev".into(),
            target: Some("local-clickhouse:%2Fp:dev".into()),
            steps: vec![
                StepSpec::Run {
                    label: "Stop".into(),
                    inv: InvocationSpec::mutating(["local", "clickhouse", "stop", "dev", "--json"])
                        .cwd(Some("/p".into())),
                },
                StepSpec::PollUntil {
                    label: "Wait".into(),
                    inv: InvocationSpec::read(["local", "clickhouse", "list", "--json"]),
                    check: Check {
                        pointer: "/running".into(),
                        done: vec!["false".into()],
                        not_found: NotFound::Done,
                        select: Some(Select {
                            array_pointer: "/servers".into(),
                            key: "name".into(),
                            equals: "dev".into(),
                        }),
                        ..Check::default()
                    },
                    timeout_secs: LOCAL_START_TIMEOUT_SECS,
                },
            ],
        };
        let text = serde_json::to_string(&spec).unwrap_or_default();
        let back: JobSpec = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(back, spec);
    }
}
