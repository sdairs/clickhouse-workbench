//! The lifecycle job plans, pure: [`job_for`] turns an action on a service into a WB-010
//! [`JobSpec`] (the mutation as a `Run`, then a `PollUntil` on `cloud service get` with the
//! action's [`Check`] and timeout), and [`Tap`] keeps the JSON those commands print, which the
//! runner itself keeps none of.
//!
//! | Action | `Run` | `get` done | fails on | timeout |
//! | --- | --- | --- | --- | --- |
//! | Start | `start` | `running` | `failed`, `terminated` | 15 min |
//! | Stop | `stop` | `stopped`, `idle` | `failed`, `terminated` | 15 min |
//! | Wake | `wake` | `running` | `failed`, `stopped` | 10 min |
//! | Scale | `scale <flags>` | `running`, `idle`, `stopped` | `failed` | 15 min |
//! | Update | `update <flags>` (60 s) | — | — | — |
//! | Delete | [`stop`, poll `stopped`/`idle`,] `delete` | `terminated`, `softdeleted`, or gone | `failed` | 20 min |
//!
//! Every command is `cloud service <verb> ID [flags] --org-id O --json`, `mutating` except `get`,
//! in WB-016's `cloud_cwd()`. Delete stops first when the service is `running`, `idle` or
//! `starting` (as chctl's own `--force` does) and never passes `--force`, which blocks inside
//! chctl for minutes.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use wb_chctl::models::cloud_services::Service;
use wb_core::driver::{Completion, Driver, Request};
use wb_core::jobs::{Check, InvocationSpec, NotFound, StepSpec};
use wb_core::{ActionKind, JobSpec, TargetId};

use crate::services::Services;

/// One lifecycle action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Lifecycle {
    Start,
    Stop,
    Wake,
    Scale,
    Update,
    ResetPassword,
    Delete,
}

/// Poll timeouts (design/issues/WB-019 "Behaviour").
pub const START_TIMEOUT_SECS: u64 = 15 * 60;
pub const STOP_TIMEOUT_SECS: u64 = 15 * 60;
pub const WAKE_TIMEOUT_SECS: u64 = 10 * 60;
pub const SCALE_TIMEOUT_SECS: u64 = 15 * 60;
pub const DELETE_TIMEOUT_SECS: u64 = 20 * 60;
/// `update` and `reset-password` are single calls.
pub const ONE_CALL_SECS: u64 = 60;

#[cfg_attr(not(test), allow(dead_code, reason = "the tests walk every action"))]
impl Lifecycle {
    pub const ALL: [Lifecycle; 7] = [
        Lifecycle::Start,
        Lifecycle::Wake,
        Lifecycle::Stop,
        Lifecycle::Scale,
        Lifecycle::Update,
        Lifecycle::ResetPassword,
        Lifecycle::Delete,
    ];

    /// The chctl verb, and the key part (`cloud_lifecycle/<verb>`).
    pub fn verb(self) -> &'static str {
        match self {
            Lifecycle::Start => "start",
            Lifecycle::Stop => "stop",
            Lifecycle::Wake => "wake",
            Lifecycle::Scale => "scale",
            Lifecycle::Update => "update",
            Lifecycle::ResetPassword => "reset-password",
            Lifecycle::Delete => "delete",
        }
    }

    /// What WB-022's policy calls it.
    pub fn kind(self) -> ActionKind {
        match self {
            Lifecycle::Start => ActionKind::Start,
            Lifecycle::Stop => ActionKind::Stop,
            Lifecycle::Wake => ActionKind::Wake,
            Lifecycle::Scale => ActionKind::Scale,
            Lifecycle::Update => ActionKind::Update,
            Lifecycle::ResetPassword => ActionKind::ResetPassword,
            Lifecycle::Delete => ActionKind::Delete,
        }
    }

    /// Whether the action applies to a service in `state` (chctl's raw word).
    pub fn applies(self, state: &str) -> bool {
        match self {
            Lifecycle::Start => state == "stopped",
            Lifecycle::Stop => {
                matches!(state, "running" | "idle" | "degraded" | "partially_running")
            }
            Lifecycle::Wake => state == "idle",
            Lifecycle::Scale | Lifecycle::ResetPassword => {
                matches!(state, "running" | "idle" | "stopped")
            }
            Lifecycle::Update | Lifecycle::Delete => {
                !matches!(state, "terminating" | "softdeleting")
            }
        }
    }

    /// Why it doesn't apply.
    pub fn wrong_state(self) -> &'static str {
        match self {
            Lifecycle::Start => "Not stopped",
            Lifecycle::Stop => "Not running",
            Lifecycle::Wake => "Not idle",
            Lifecycle::Scale | Lifecycle::ResetPassword => "Not running, idle or stopped",
            Lifecycle::Update | Lifecycle::Delete => "Being deleted",
        }
    }

    /// Stop, delete and reset are destructive (WB-009 `Action::destructive`).
    pub fn destructive(self) -> bool {
        matches!(
            self,
            Lifecycle::Stop | Lifecycle::Delete | Lifecycle::ResetPassword
        )
    }
}

/// `cloud service <verb> <id> [flags] --org-id <org> --json`.
pub fn args(verb: &str, org: &str, id: &str, flags: &[String]) -> Vec<String> {
    let mut a: Vec<String> = ["cloud", "service", verb, id].map(str::to_owned).into();
    a.extend(flags.iter().cloned());
    a.extend(["--org-id".to_owned(), org.to_owned(), "--json".to_owned()]);
    a
}

/// `cloud service get <id> --org-id <org> --json`.
pub fn get_args(org: &str, id: &str) -> Vec<String> {
    args("get", org, id, &[])
}

/// Whether a delete of a service in `state` stops it first (chctl `--force`'s rule).
pub fn delete_stops_first(state: &str) -> bool {
    matches!(state, "running" | "idle" | "starting")
}

fn state_check(done: &[&str], failed: &[&str]) -> Check {
    Check::state(done, failed)
}

/// The `get` poll for an action, with its label and timeout.
pub fn poll_step(op: Lifecycle, org: &str, id: &str, cwd: Option<PathBuf>) -> Option<StepSpec> {
    let (label, check, timeout_secs) = match op {
        Lifecycle::Start => (
            "Wait for running",
            state_check(&["running"], &["failed", "terminated"]),
            START_TIMEOUT_SECS,
        ),
        Lifecycle::Stop => (
            "Wait for stopped or idle",
            state_check(&["stopped", "idle"], &["failed", "terminated"]),
            STOP_TIMEOUT_SECS,
        ),
        Lifecycle::Wake => (
            "Wait for running",
            state_check(&["running"], &["failed", "stopped"]),
            WAKE_TIMEOUT_SECS,
        ),
        Lifecycle::Scale => (
            "Wait for the new size",
            state_check(&["running", "idle", "stopped"], &["failed"]),
            SCALE_TIMEOUT_SECS,
        ),
        Lifecycle::Delete => (
            "Wait until it is gone",
            Check {
                not_found: NotFound::Done,
                ..state_check(&["terminated", "softdeleted"], &["failed"])
            },
            DELETE_TIMEOUT_SECS,
        ),
        Lifecycle::Update | Lifecycle::ResetPassword => return None,
    };
    Some(StepSpec::PollUntil {
        label: label.to_owned(),
        inv: InvocationSpec::read(get_args(org, id)).cwd(cwd),
        check,
        timeout_secs,
    })
}

fn run_step(label: &str, inv: InvocationSpec) -> StepSpec {
    StepSpec::Run {
        label: label.to_owned(),
        inv,
    }
}

/// The job for `op` on `svc` in `org`: `flags` are the changed scale or update flags.
/// `None` for Reset password (a direct call: its output is needed and there is nothing to poll).
pub fn job_for(
    op: Lifecycle,
    org: &str,
    svc: &Service,
    flags: &[String],
    cwd: Option<PathBuf>,
) -> Option<JobSpec> {
    let id = svc.id.as_str();
    let name = if svc.name.is_empty() { id } else { &svc.name };
    let mutation = |verb: &str, flags: &[String]| {
        InvocationSpec::mutating(args(verb, org, id, flags)).cwd(cwd.clone())
    };
    let (title, steps) = match op {
        Lifecycle::Start | Lifecycle::Stop | Lifecycle::Wake | Lifecycle::Scale => {
            let (title, label) = match op {
                Lifecycle::Start => ("Start", "Start the service"),
                Lifecycle::Stop => ("Stop", "Stop the service"),
                Lifecycle::Wake => ("Wake", "Wake the service"),
                _ => ("Scale", "Scale the service"),
            };
            let flags: &[String] = if op == Lifecycle::Scale { flags } else { &[] };
            let poll = poll_step(op, org, id, cwd.clone())?;
            (
                title,
                vec![run_step(label, mutation(op.verb(), flags)), poll],
            )
        }
        Lifecycle::Update => {
            let mut inv = mutation("update", flags);
            inv.timeout_secs = Some(ONE_CALL_SECS);
            ("Update", vec![run_step("Update the service", inv)])
        }
        Lifecycle::Delete => {
            let mut steps = Vec::new();
            if delete_stops_first(svc.state.as_str()) {
                steps.push(run_step("Stop it first", mutation("stop", &[])));
                steps.push(StepSpec::PollUntil {
                    label: "Wait for stopped".to_owned(),
                    inv: InvocationSpec::read(get_args(org, id)).cwd(cwd.clone()),
                    check: state_check(&["stopped", "idle"], &["failed", "terminated"]),
                    timeout_secs: STOP_TIMEOUT_SECS,
                });
            }
            steps.push(run_step("Delete the service", mutation("delete", &[])));
            steps.push(poll_step(op, org, id, cwd.clone())?);
            ("Delete", steps)
        }
        Lifecycle::ResetPassword => return None,
    };
    Some(JobSpec {
        title: format!("{title} {name}"),
        target: Some(
            TargetId::CloudService {
                org: org.to_owned(),
                id: id.to_owned(),
            }
            .key(),
        ),
        steps,
    })
}

/// A poll-only job that picks up where a re-checked one left off (the change was accepted).
pub fn resume_for(
    op: Lifecycle,
    org: &str,
    id: &str,
    name: &str,
    cwd: Option<PathBuf>,
) -> Option<JobSpec> {
    let poll = poll_step(op, org, id, cwd)?;
    Some(JobSpec {
        title: format!("{} {name}", op_title(op)),
        target: Some(
            TargetId::CloudService {
                org: org.to_owned(),
                id: id.to_owned(),
            }
            .key(),
        ),
        steps: vec![poll],
    })
}

fn op_title(op: Lifecycle) -> &'static str {
    match op {
        Lifecycle::Start => "Start",
        Lifecycle::Stop => "Stop",
        Lifecycle::Wake => "Wake",
        Lifecycle::Scale => "Scale",
        Lifecycle::Update => "Update",
        Lifecycle::ResetPassword => "Reset password",
        Lifecycle::Delete => "Delete",
    }
}

/// The states a re-check reads as "the change was accepted, keep watching".
pub fn accepted(op: Lifecycle, state: &str) -> bool {
    match op {
        Lifecycle::Start => state == "starting",
        Lifecycle::Stop => state == "stopping",
        Lifecycle::Wake => state == "awaking",
        Lifecycle::Scale => !matches!(state, "failed" | "terminated" | ""),
        Lifecycle::Delete => matches!(state, "terminating" | "softdeleting"),
        Lifecycle::Update | Lifecycle::ResetPassword => false,
    }
}

// ── the tap ──────────────────────────────────────────────────────────────────

/// The verbs whose output the tap keeps.
const KEPT: &[&str] = &["start", "stop", "wake", "scale", "update", "get"];

/// Whether `args` is a command whose stdout the tap keeps.
pub fn wanted(args: &[String]) -> bool {
    args.len() > 3
        && args[0] == "cloud"
        && wb_chctl::invocation::is_cloud_clickhouse_group(&args[1])
        && KEPT.contains(&args[2].as_str())
}

#[derive(Default)]
struct Seen {
    /// Lifecycle mutations' stdout, oldest first: `(args, stdout)`.
    mutations: Vec<(Vec<String>, String)>,
    /// The newest `get` stdout per service id.
    gets: BTreeMap<String, String>,
}

fn lock(m: &Arc<Mutex<Seen>>) -> MutexGuard<'_, Seen> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What this feature keeps of the jobs driver's runs, held by the feature and the wrapper.
#[derive(Clone, Default)]
pub struct Tap {
    inner: Option<Arc<Mutex<Seen>>>,
}

impl Tap {
    /// Wraps the jobs driver unless this tap already sits on it. True when it wrapped.
    pub fn attach(&mut self, sv: &mut Services) -> bool {
        if let Some(m) = &self.inner
            && Arc::strong_count(m) > 1
        {
            return false;
        }
        let Some(inner) = sv.jobs_driver.take() else {
            return false;
        };
        let shared = self.inner.get_or_insert_with(Default::default).clone();
        sv.jobs_driver = Some(Box::new(TapDriver {
            inner,
            pending: BTreeMap::new(),
            shared,
        }));
        true
    }

    /// The lifecycle mutations that answered since the last call: `(args, stdout)`.
    pub fn take_mutations(&self) -> Vec<(Vec<String>, String)> {
        match &self.inner {
            Some(m) => std::mem::take(&mut lock(m).mutations),
            None => Vec::new(),
        }
    }

    /// The newest `get` of service `id` the jobs ran.
    pub fn last_get(&self, id: &str) -> Option<String> {
        let m = self.inner.as_ref()?;
        lock(m).gets.get(id).cloned()
    }
}

struct TapDriver {
    inner: Box<dyn Driver>,
    pending: BTreeMap<u64, Vec<String>>,
    shared: Arc<Mutex<Seen>>,
}

impl Driver for TapDriver {
    fn submit(&mut self, r: Request) {
        if wanted(&r.inv.args) {
            self.pending.insert(r.id, r.inv.args.clone());
        }
        self.inner.submit(r);
    }

    fn drain(&mut self) -> Vec<Completion> {
        let done = self.inner.drain();
        let mut g = lock(&self.shared);
        for c in &done {
            let Some(args) = self.pending.remove(&c.id) else {
                continue;
            };
            let Ok(out) = &c.result else { continue };
            if args[2] == "get" {
                g.gets.insert(args[3].clone(), out.stdout.clone());
            } else {
                g.mutations.push((args, out.stdout.clone()));
            }
        }
        done
    }

    fn cancel(&mut self, id: u64) {
        self.pending.remove(&id);
        self.inner.cancel(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strs(xs: &[&str]) -> Vec<String> {
        xs.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn wanted_recognizes_service_clickhouse_and_ch_groups() {
        for group in ["service", "clickhouse", "ch"] {
            for verb in KEPT {
                assert!(
                    wanted(&strs(&["cloud", group, verb, "svc-1", "--json"])),
                    "{group} {verb}"
                );
            }
            assert!(!wanted(&strs(&["cloud", group, "delete", "svc-1"])));
            assert!(!wanted(&strs(&["cloud", group, "get"])));
        }
        assert!(!wanted(&strs(&["cloud", "postgres", "get", "pg-1"])));
        assert!(!wanted(&strs(&["cloud", "org", "list", "o-1"])));
        assert!(!wanted(&strs(&["local", "clickhouse", "get", "s-1"])));
    }
}
