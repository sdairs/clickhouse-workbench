//! `JobRunner`: sans-IO like the refresh scheduler. `tick(now, wall, driver)` submits what is
//! due and lands what finished, so headless runs on an `InlineDriver` are exact on the virtual
//! clock. `now` (`AppTime`) drives everything; `wall` is used only for restart arithmetic.
//!
//! Give the runner its own driver: drivers hand completions to whoever drains them, and
//! `Inventory::tick` drops ids it doesn't know.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::SystemTime;

use wb_chctl::models::cloud_services::Service;
use wb_chctl::{ChctlError, Output};

use super::check::{self, PollError, Verdict};
use super::persist::{self, FileMeta};
use super::spec::{Backoff, StepSpec};
use super::{AUTH_REQUIRED, Job, JobError, JobEvent, JobId, JobSpec, JobState, StepRecord};
use crate::driver::{Driver, Request};
use crate::map;
use crate::model::{AppTime, Scope, Update};
use crate::persist::{RawStore, Recovery};
use crate::refresh::Inventory;
use crate::scheduler::RefreshKind;
use crate::target_id::TargetId;

/// Rounds of submit-and-drain per tick, so an inline `Run` and the first poll after it land in
/// one frame.
const ROUNDS: usize = 8;
/// Transient poll failures in a row that end a job `Unknown`.
pub const TRANSIENT_LIMIT: u32 = 5;
/// Finished jobs kept for display (and in `jobs.json`).
pub const KEEP_FINISHED: usize = 20;

/// The runner's per-job bookkeeping for the step in progress.
#[derive(Clone, Debug, Default)]
struct Live {
    step_started: AppTime,
    step_wall: Option<SystemTime>,
    /// Polls issued this step (the backoff index).
    polls: u32,
    /// Transient poll failures in a row.
    transient: u32,
    next_at: AppTime,
    deadline: Option<AppTime>,
    in_flight: Option<u64>,
    /// The step's `Run` was submitted (persisted: a quit then makes a mutating step `Unknown`).
    run_started: bool,
    /// One read to settle the job (Re-check), then stop.
    recheck: bool,
    /// Restored mid-poll: the seconds already spent in the step, applied on the first tick.
    resume: Option<f64>,
}

/// A successful poll's output, for the inventory (`service get`).
struct Observation {
    target: String,
    args: Vec<String>,
    stdout: String,
}

pub struct JobRunner {
    jobs: Vec<Job>,
    live: BTreeMap<JobId, Live>,
    in_flight: BTreeMap<u64, JobId>,
    next_req: u64,
    next_id: u64,
    pub backoff: Backoff,
    store: Option<Arc<dyn RawStore>>,
    /// `jobs.json`'s read-only flag and unknown keys, from the load.
    file: FileMeta,
    /// Set when the load moved a corrupt `jobs.json` aside; taken once for the toast.
    recovery: Option<Recovery>,
    /// Requests dropped since the last tick, for `Driver::cancel` (which kills the child).
    cancels: Vec<u64>,
    generation: u64,
    dirty: bool,
    observations: Vec<Observation>,
    refreshes: Vec<String>,
    boosted: BTreeSet<RefreshKind>,
    now: AppTime,
    wall: SystemTime,
}

impl Default for JobRunner {
    fn default() -> Self {
        Self::new(None)
    }
}

impl JobRunner {
    /// Loads `jobs.json` (WB-007's `FileKind::Jobs`) from `store` and applies the restart
    /// rules. `None` keeps jobs in memory only.
    pub fn new(store: Option<Arc<dyn RawStore>>) -> Self {
        Self::load(store, SystemTime::now())
    }

    /// [`new`](Self::new) with the wall-clock time of the restart given (tests).
    pub fn load(store: Option<Arc<dyn RawStore>>, wall: SystemTime) -> Self {
        let mut r = Self {
            jobs: Vec::new(),
            live: BTreeMap::new(),
            in_flight: BTreeMap::new(),
            next_req: 1,
            next_id: 1,
            backoff: Backoff::default(),
            store,
            file: FileMeta::default(),
            recovery: None,
            cancels: Vec::new(),
            generation: 0,
            dirty: false,
            observations: Vec::new(),
            refreshes: Vec::new(),
            boosted: BTreeSet::new(),
            now: 0.0,
            wall,
        };
        let Some(store) = r.store.clone() else {
            return r;
        };
        let loaded = persist::read(store.as_ref());
        r.file = loaded.meta;
        r.recovery = loaded.recovery;
        if !loaded.jobs.is_empty() {
            for p in loaded.jobs {
                r.next_id = r.next_id.max(p.job.id.0 + 1);
                let (job, live) = persist::restart(p, wall);
                if let Some(l) = live {
                    r.live.insert(job.id, l.into());
                }
                r.jobs.push(job);
            }
            r.trim();
            r.dirty = true;
            r.save();
        }
        r
    }

    /// Queues `spec`; it starts on the next tick.
    pub fn start(&mut self, spec: JobSpec) -> JobId {
        let id = JobId(self.next_id);
        self.next_id += 1;
        self.jobs.push(Job {
            id,
            spec,
            state: JobState::Queued,
            started: self.wall,
            history: Vec::new(),
            command_ids: Vec::new(),
            commands: Vec::new(),
            note: None,
            last_value: None,
            secs: None,
            started_at: self.now,
        });
        self.changed();
        self.save();
        id
    }

    /// Stops a job. Before its mutating `Run` started → `Cancelled`; with it in flight →
    /// `Unknown` (it may still apply); while polling → `Cancelled` (the change goes on).
    /// The in-flight invocation's result is dropped, and the next `tick` hands it to
    /// `Driver::cancel`, which kills the child.
    pub fn cancel(&mut self, id: JobId) {
        let Some(i) = self.index(id) else { return };
        let (state, note) = match &self.jobs[i].state {
            JobState::Queued => (JobState::Cancelled, None),
            JobState::Running { step, .. } => {
                let step = &self.jobs[i].spec.steps[*step];
                let live = self.live.get(&id);
                let in_flight = live.is_some_and(|l| l.in_flight.is_some());
                match step {
                    StepSpec::Run { label, inv } if inv.mutating && in_flight => (
                        JobState::Unknown {
                            reason: format!(
                                "Cancelled while “{label}” was running: we don't know if it applied."
                            ),
                        },
                        None,
                    ),
                    StepSpec::PollUntil { .. } => (
                        JobState::Cancelled,
                        Some("Stopped watching. The change itself goes on.".to_owned()),
                    ),
                    StepSpec::Run { .. } => (JobState::Cancelled, None),
                }
            }
            _ => return,
        };
        self.jobs[i].note = note;
        self.finish(i, state, "cancelled");
        self.save();
    }

    /// Settles an `Unknown` (or maybe-applied `Failed`) job with one read: its last `PollUntil`,
    /// or a refresh of its target when it has none. Never issues a mutating command.
    pub fn recheck(&mut self, id: JobId) {
        let Some(i) = self.index(id) else { return };
        if !self.jobs[i].state.can_recheck() {
            return;
        }
        let job = &mut self.jobs[i];
        let last_poll = job.spec.steps.iter().rposition(StepSpec::is_poll);
        let Some(step) = last_poll else {
            if let Some(t) = &job.spec.target {
                self.refreshes.push(t.clone());
            }
            job.note = Some("Refreshed its target: check its status.".to_owned());
            self.changed();
            return;
        };
        job.state = JobState::Running { step, attempt: 0 };
        job.note = None;
        job.secs = None;
        job.history.push(StepRecord {
            step,
            label: format!("Re-check: {}", job.spec.steps[step].label()),
            started: self.wall,
            attempts: 0,
            secs: None,
            outcome: None,
            started_at: self.now,
        });
        self.live.insert(
            id,
            Live {
                step_started: self.now,
                step_wall: Some(self.wall),
                next_at: self.now,
                recheck: true,
                ..Live::default()
            },
        );
        self.changed();
        self.save();
    }

    /// Submits due invocations and lands completions. Returns the jobs that finished.
    pub fn tick(&mut self, now: AppTime, wall: SystemTime, d: &mut dyn Driver) -> Vec<JobEvent> {
        self.now = now;
        self.wall = wall;
        self.kill_dropped(d);
        let mut events = Vec::new();
        for _ in 0..ROUNDS {
            self.submit_due(d, &mut events);
            let done = d.drain();
            if done.is_empty() {
                break;
            }
            for c in done {
                let Some(id) = self.in_flight.remove(&c.id) else {
                    continue; // cancelled: its result is dropped
                };
                let Some(i) = self.index(id) else { continue };
                if self.live.get(&id).and_then(|l| l.in_flight) != Some(c.id) {
                    continue;
                }
                if let Some(l) = self.live.get_mut(&id) {
                    l.in_flight = None;
                }
                if let Some(e) = self.land(i, c.result) {
                    events.push(e);
                }
            }
        }
        self.kill_dropped(d);
        self.trim();
        self.save();
        events
    }

    /// Hands the requests dropped since the last tick (Cancel, a timeout) to `Driver::cancel`,
    /// which kills their children.
    fn kill_dropped(&mut self, d: &mut dyn Driver) {
        for req in self.cancels.drain(..) {
            d.cancel(req);
        }
    }

    /// The `persist/recovered` notice of the load, once: `jobs.json` was corrupt and was moved
    /// aside.
    pub fn take_recovery(&mut self) -> Option<Recovery> {
        self.recovery.take()
    }

    /// `jobs.json` was written by a newer Workbench (or couldn't be read): this run never
    /// writes it (`persist/read-only`).
    pub fn file_read_only(&self) -> bool {
        self.file.read_only
    }

    /// The earliest time something is due: a poll, a deadline, a queued job.
    pub fn next_wake(&self, now: AppTime) -> Option<AppTime> {
        let queued = self
            .jobs
            .iter()
            .any(|j| j.state == JobState::Queued)
            .then_some(now);
        self.live
            .values()
            .filter(|l| l.in_flight.is_none())
            .flat_map(|l| [Some(l.next_at), l.deadline])
            .flatten()
            .chain(queued)
            .map(|t| t.max(now))
            .reduce(f64::min)
    }

    /// Every job, oldest first.
    pub fn jobs(&self) -> impl Iterator<Item = &Job> {
        self.jobs.iter()
    }

    pub fn job(&self, id: JobId) -> Option<&Job> {
        self.jobs.iter().find(|j| j.id == id)
    }

    /// Jobs queued or running.
    pub fn running(&self) -> usize {
        self.jobs.iter().filter(|j| !j.state.is_finished()).count()
    }

    /// Moves on any visible change (state, attempt, history).
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Boosts the refresh kind of every running job's target, stops boosting the ones whose
    /// jobs ended, applies successful `service get` polls to the store, and runs Re-check's
    /// target refreshes. True when the store changed.
    pub fn sync_inventory(&mut self, inv: &mut Inventory, now: AppTime) -> bool {
        let running: BTreeSet<RefreshKind> = self
            .jobs
            .iter()
            .filter(|j| !j.state.is_finished())
            .filter_map(|j| j.spec.target.as_deref().and_then(target_kind))
            .collect();
        for k in running.difference(&self.boosted) {
            inv.scheduler.boost(k.clone(), f64::INFINITY);
        }
        for k in self.boosted.difference(&running) {
            inv.scheduler.boost(k.clone(), now);
        }
        self.boosted = running;
        for t in std::mem::take(&mut self.refreshes) {
            if let Some(k) = target_kind(&t) {
                inv.scheduler.refresh_now(&k);
            }
        }
        let mut changed = false;
        for o in std::mem::take(&mut self.observations) {
            let is_get = wb_chctl::invocation::cloud_clickhouse_verb(&o.args) == Some("get");
            let Some(TargetId::CloudService { org, id }) = TargetId::from_key(&o.target) else {
                continue;
            };
            let Ok(svc) = serde_json::from_str::<Service>(&o.stdout) else {
                continue;
            };
            if !is_get || svc.id != id {
                continue;
            }
            let targets = map::cloud_service_get(&org, &svc, now)
                .into_iter()
                .collect();
            let scope = Scope::CloudService { org, id };
            changed |= !inv
                .store
                .apply(Update {
                    scope,
                    targets,
                    at: now,
                })
                .is_empty();
        }
        changed
    }

    fn index(&self, id: JobId) -> Option<usize> {
        self.jobs.iter().position(|j| j.id == id)
    }

    fn changed(&mut self) {
        self.generation += 1;
        self.dirty = true;
    }

    fn save(&mut self) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        if let Some(s) = &self.store {
            persist::write(
                s.as_ref(),
                &self.jobs,
                |id| {
                    self.live
                        .get(&id)
                        .map(|l| persist::Progress {
                            step_wall: l.step_wall,
                            run_started: l.run_started,
                            polls: l.polls,
                        })
                        .unwrap_or_default()
                },
                &self.file,
            );
        }
    }

    /// Keeps the newest [`KEEP_FINISHED`] finished jobs.
    fn trim(&mut self) {
        let finished = self.jobs.iter().filter(|j| j.state.is_finished()).count();
        let mut drop = finished.saturating_sub(KEEP_FINISHED);
        if drop == 0 {
            return;
        }
        self.jobs.retain(|j| {
            if drop > 0 && j.state.is_finished() {
                drop -= 1;
                return false;
            }
            true
        });
        self.changed();
    }

    fn submit_due(&mut self, d: &mut dyn Driver, events: &mut Vec<JobEvent>) {
        let (now, wall) = (self.now, self.wall);
        for i in 0..self.jobs.len() {
            let id = self.jobs[i].id;
            if self.jobs[i].state == JobState::Queued {
                self.jobs[i].started = wall;
                self.jobs[i].started_at = now;
                self.begin(i, 0);
            }
            let JobState::Running { step, attempt } = self.jobs[i].state.clone() else {
                continue;
            };
            let Some(live) = self.live.get_mut(&id) else {
                continue;
            };
            if let Some(spent) = live.resume.take() {
                live.step_started = now - spent;
                live.next_at = now;
                if let StepSpec::PollUntil { timeout_secs, .. } = &self.jobs[i].spec.steps[step] {
                    live.deadline = Some(live.step_started + *timeout_secs as f64);
                }
                if let Some(h) = self.jobs[i].history.last_mut() {
                    h.started_at = live.step_started;
                }
                let since = wall
                    .duration_since(self.jobs[i].started)
                    .map_or(0.0, |d| d.as_secs_f64());
                self.jobs[i].started_at = now - since;
            }
            if live.in_flight.is_some() {
                continue;
            }
            let spec = self.jobs[i].spec.steps[step].clone();
            match &spec {
                StepSpec::Run { .. } if live.run_started => continue,
                StepSpec::Run { .. } => live.run_started = true,
                StepSpec::PollUntil { .. } => {
                    if !live.recheck && live.deadline.is_some_and(|t| now >= t) {
                        let seen = self.jobs[i].last_value.clone();
                        let reason = timeout_reason(&spec, seen.as_deref());
                        if let Some(e) = self.finish(i, JobState::Unknown { reason }, "unknown") {
                            events.push(e);
                        }
                        continue;
                    }
                    if now < live.next_at {
                        continue;
                    }
                    live.polls += 1;
                }
            }
            let req = self.next_req;
            self.next_req += 1;
            live.in_flight = Some(req);
            self.in_flight.insert(req, id);
            let job = &mut self.jobs[i];
            let inv = spec
                .inv()
                .to_invocation(spec.label(), job.spec.target.as_deref());
            let shown = inv.display();
            if !job.commands.contains(&shown) {
                job.commands.push(shown);
            }
            job.state = JobState::Running {
                step,
                attempt: attempt + 1,
            };
            if let Some(h) = job.history.last_mut() {
                h.attempts += 1;
            }
            self.changed();
            d.submit(Request { id: req, inv });
        }
    }

    /// Enters step `step` of job `i`.
    fn begin(&mut self, i: usize, step: usize) {
        let (now, wall) = (self.now, self.wall);
        let job = &mut self.jobs[i];
        let s = &job.spec.steps[step];
        job.state = JobState::Running { step, attempt: 0 };
        job.history.push(StepRecord {
            step,
            label: s.label().to_owned(),
            started: wall,
            attempts: 0,
            secs: None,
            outcome: None,
            started_at: now,
        });
        let deadline = match s {
            StepSpec::PollUntil { timeout_secs, .. } => Some(now + *timeout_secs as f64),
            StepSpec::Run { .. } => None,
        };
        self.live.insert(
            job.id,
            Live {
                step_started: now,
                step_wall: Some(wall),
                next_at: now,
                deadline,
                ..Live::default()
            },
        );
        self.changed();
    }

    /// The step of job `i` succeeded: the next one, or `Succeeded`.
    fn advance(&mut self, i: usize) -> Option<JobEvent> {
        let JobState::Running { step, .. } = self.jobs[i].state else {
            return None;
        };
        let recheck = self.live.get(&self.jobs[i].id).is_some_and(|l| l.recheck);
        self.close_step(i, "done");
        if recheck || step + 1 >= self.jobs[i].spec.steps.len() {
            return self.finish(i, JobState::Succeeded, "done");
        }
        self.begin(i, step + 1);
        None
    }

    fn close_step(&mut self, i: usize, outcome: &str) {
        let now = self.now;
        if let Some(h) = self.jobs[i].history.last_mut()
            && h.outcome.is_none()
        {
            h.outcome = Some(outcome.to_owned());
            h.secs = Some((now - h.started_at).max(0.0));
        }
    }

    /// Ends job `i` in `state`, dropping its in-flight invocation.
    fn finish(&mut self, i: usize, state: JobState, outcome: &str) -> Option<JobEvent> {
        self.close_step(i, outcome);
        let id = self.jobs[i].id;
        if let Some(req) = self.live.remove(&id).and_then(|l| l.in_flight) {
            self.in_flight.remove(&req);
            self.cancels.push(req);
        }
        let job = &mut self.jobs[i];
        job.secs = Some((self.now - job.started_at).max(0.0));
        job.state = state.clone();
        self.changed();
        Some(JobEvent { id, state })
    }

    /// One completion for job `i`'s current step.
    fn land(&mut self, i: usize, result: Result<Output, ChctlError>) -> Option<JobEvent> {
        let JobState::Running { step, .. } = self.jobs[i].state else {
            return None;
        };
        let spec = self.jobs[i].spec.steps[step].clone();
        if let Ok(out) = &result {
            self.jobs[i].command_ids.push(out.record.id);
        }
        match spec {
            StepSpec::Run { label, inv } => match result {
                Ok(_) => self.advance(i),
                Err(e) => {
                    let state = run_failure(&label, inv.mutating, &e);
                    let outcome = state.key();
                    self.finish(i, state, outcome)
                }
            },
            StepSpec::PollUntil { inv, check, .. } => {
                let verdict = match result {
                    Ok(out) => match serde_json::from_str(&out.stdout) {
                        Ok(json) => {
                            if let Some(t) = &self.jobs[i].spec.target {
                                self.observations.push(Observation {
                                    target: t.clone(),
                                    args: inv.args.clone(),
                                    stdout: out.stdout,
                                });
                            }
                            Ok(check::evaluate(&check, &json))
                        }
                        Err(_) => Err(PollError::Other("decode".to_owned())),
                    },
                    Err(e) => match check::classify(&e) {
                        PollError::NotFound => Ok(check::not_found(&check)),
                        PollError::Auth => {
                            let mut error = JobError::from_chctl(&e);
                            error.code = AUTH_REQUIRED.to_owned();
                            let state = JobState::Failed {
                                error,
                                maybe_applied: false,
                            };
                            return self.finish(i, state, "failed");
                        }
                        other => Err(other),
                    },
                };
                self.polled(i, verdict)
            }
        }
    }

    /// A poll's result for job `i`.
    fn polled(&mut self, i: usize, verdict: Result<Verdict, PollError>) -> Option<JobEvent> {
        let id = self.jobs[i].id;
        let recheck = self.live.get(&id).is_some_and(|l| l.recheck);
        match verdict {
            Ok(Verdict::Done(v)) => {
                self.jobs[i].last_value = Some(v);
                self.advance(i)
            }
            Ok(Verdict::Failed(v)) => {
                let title = self.jobs[i].spec.title.clone();
                self.jobs[i].last_value = Some(v.clone());
                let error = JobError::new("state", format!("{title} ended `{v}`."));
                let state = JobState::Failed {
                    error,
                    maybe_applied: false,
                };
                self.finish(i, state, "failed")
            }
            Ok(Verdict::Pending(v)) => {
                if v.is_some() {
                    self.jobs[i].last_value = v.clone();
                }
                if recheck {
                    let reason = match v {
                        Some(v) => format!("Re-checked: still `{v}`."),
                        None => "Re-checked: the state isn't known yet.".to_owned(),
                    };
                    return self.finish(i, JobState::Unknown { reason }, "unknown");
                }
                self.schedule(id, false);
                None
            }
            Err(PollError::Transient(code)) => {
                let n = self.live.get(&id).map_or(0, |l| l.transient + 1);
                if recheck || n >= TRANSIENT_LIMIT {
                    let reason = if recheck {
                        format!("Re-check couldn't read the state ({code}).")
                    } else {
                        format!("{n} reads in a row failed ({code}): we don't know how it ended.")
                    };
                    return self.finish(i, JobState::Unknown { reason }, "unknown");
                }
                self.schedule(id, true);
                None
            }
            Err(other) => {
                let code = match other {
                    PollError::Other(c) | PollError::Transient(c) => c,
                    PollError::NotFound => check::NOT_FOUND.to_owned(),
                    PollError::Auth => AUTH_REQUIRED.to_owned(),
                };
                let reason =
                    format!("Couldn't read the state ({code}): we don't know how it ended.");
                self.finish(i, JobState::Unknown { reason }, "unknown")
            }
        }
    }

    /// Sets the next poll `backoff.delay(polls - 1)` from now.
    fn schedule(&mut self, id: JobId, transient: bool) {
        let now = self.now;
        if let Some(l) = self.live.get_mut(&id) {
            l.transient = if transient { l.transient + 1 } else { 0 };
            l.next_at = now + self.backoff.delay(l.polls.saturating_sub(1));
        }
    }
}

/// chctl's own envelope codes (exit 1) for a request that timed out or lost its connection: a
/// mutation that ends with one may have been accepted, so the job's outcome is `Unknown`, as it is
/// when the runner's own deadline kills the child (FU-07).
pub const UNKNOWN_OUTCOME_CODES: [&str; 2] = ["timeout", "transport"];

/// Whether `e` is chctl's `timeout` or `transport` envelope (branching on `code` only).
pub fn unknown_outcome(e: &ChctlError) -> bool {
    matches!(e, ChctlError::Runtime { .. })
        && e.code().is_some_and(|c| UNKNOWN_OUTCOME_CODES.contains(&c))
}

/// How a failed `Run` ends the job (WB-010 situation table).
fn run_failure(label: &str, mutating: bool, e: &ChctlError) -> JobState {
    match e {
        ChctlError::Runtime { .. } if mutating && unknown_outcome(e) => {
            let what = match e.code() {
                Some("transport") => "lost its connection",
                _ => "timed out",
            };
            JobState::Unknown {
                reason: format!("“{label}” {what}: we don't know if it applied."),
            }
        }
        ChctlError::Runtime { .. } => JobState::Failed {
            error: JobError::from_chctl(e),
            maybe_applied: mutating,
        },
        ChctlError::Timeout | ChctlError::Cancelled | ChctlError::Crashed { .. } if mutating => {
            let what = match e {
                ChctlError::Timeout => "timed out",
                ChctlError::Cancelled => "was cancelled",
                _ => "crashed",
            };
            JobState::Unknown {
                reason: format!("“{label}” {what}: we don't know if it applied."),
            }
        }
        _ => JobState::Failed {
            error: JobError::from_chctl(e),
            maybe_applied: false,
        },
    }
}

/// "Still `starting` after 10 min."
fn timeout_reason(step: &StepSpec, seen: Option<&str>) -> String {
    let secs = match step {
        StepSpec::PollUntil { timeout_secs, .. } => *timeout_secs,
        StepSpec::Run { .. } => 0,
    };
    let span = if secs >= 60 && secs % 60 == 0 {
        format!("{} min", secs / 60)
    } else {
        format!("{secs} s")
    };
    match seen {
        Some(v) => format!("Still `{v}` after {span}."),
        None => format!("No answer after {span}."),
    }
}

/// The refresh kind that covers a target key: its project, or its org's service list.
pub fn target_kind(key: &str) -> Option<RefreshKind> {
    match TargetId::from_key(key)? {
        TargetId::LocalClickHouse { project, .. } | TargetId::LocalPostgres { project, .. } => {
            Some(RefreshKind::LocalProject(project))
        }
        TargetId::CloudService { org, .. } => Some(RefreshKind::CloudServices { org }),
        TargetId::Remote { id } => Some(RefreshKind::Remote(id)),
        TargetId::CloudPostgres { org, .. } => Some(RefreshKind::CloudPostgres { org }),
    }
}

impl From<persist::Resume> for Live {
    fn from(r: persist::Resume) -> Self {
        Live {
            step_wall: r.step_wall,
            polls: r.polls,
            resume: Some(r.spent),
            ..Live::default()
        }
    }
}

#[cfg(test)]
#[path = "runner_tests.rs"]
mod tests;
