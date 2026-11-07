#![allow(clippy::expect_used, clippy::unwrap_used)]
//! Sans-IO tests of the runner on `FakeChctl`: every row of WB-010's situation table, backoff,
//! cancel, Re-check, the restart rules, boosting and the inventory hand-off.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use wb_chctl::fake::{Scenario, fixtures_dir};
use wb_chctl::{FakeChctl, VecSink};

use super::*;
use crate::driver::{Completion, InlineDriver};
use crate::jobs::spec::{Check, InvocationSpec, NotFound, POLL_TIMEOUT_SECS};
use crate::persist::{FileKind, MemoryStore, RawStore};
use crate::scheduler::Lane;

const ORG: &str = "00000000-0000-4000-8000-000000000001";
const SVC: &str = "00000000-0000-4000-8000-000000000004";

fn fake(rules: &str) -> Arc<FakeChctl> {
    let text = format!("name = \"t\"\nchctl_version = \"0.5.0\"\n{rules}");
    let sc = Scenario::parse(&text, &fixtures_dir()).unwrap_or_else(|e| panic!("{e}"));
    Arc::new(FakeChctl::new(sc, VecSink::new()))
}

fn target() -> String {
    TargetId::CloudService {
        org: ORG.into(),
        id: SVC.into(),
    }
    .key()
}

fn start_args() -> Vec<String> {
    ["cloud", "service", "start", SVC, "--org-id", ORG, "--json"]
        .map(String::from)
        .to_vec()
}

fn get_args() -> Vec<String> {
    ["cloud", "service", "get", SVC, "--org-id", ORG, "--json"]
        .map(String::from)
        .to_vec()
}

/// Start, then poll `service get` until `running` (failing on `failed`).
fn start_spec(timeout_secs: u64) -> JobSpec {
    JobSpec {
        title: "Start events".into(),
        target: Some(target()),
        steps: vec![
            StepSpec::Run {
                label: "Start service".into(),
                inv: InvocationSpec::mutating(start_args()),
            },
            StepSpec::PollUntil {
                label: "Wait for running".into(),
                inv: InvocationSpec::read(get_args()),
                check: Check::state(&["running"], &["failed"]),
                timeout_secs,
            },
        ],
    }
}

const START_OK: &str = r#"
[[rule]]
argv = ["cloud", "service", "start", "**"]
stdout_inline = "{}"
"#;

fn get_rule(body: &str) -> String {
    format!("[[rule]]\nargv = [\"cloud\", \"service\", \"get\", \"**\"]\n{body}\n")
}

fn wall(secs: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000 + secs)
}

fn args_of(f: &FakeChctl) -> Vec<Vec<String>> {
    f.calls().into_iter().map(|c| c.args).collect()
}

fn count(f: &FakeChctl, args: &[String]) -> usize {
    args_of(f).iter().filter(|a| a.as_slice() == args).count()
}

/// Ticks every `dt` from `from` to `to`; returns every event and the time each new call landed.
fn run(
    r: &mut JobRunner,
    d: &mut dyn Driver,
    f: &FakeChctl,
    from: f64,
    to: f64,
    dt: f64,
) -> (Vec<(f64, JobEvent)>, Vec<f64>) {
    let mut events = Vec::new();
    let mut times = Vec::new();
    let mut now = from;
    while now <= to + 1e-9 {
        let before = f.calls().len();
        for e in r.tick(now, wall(now as u64), d) {
            events.push((now, e));
        }
        for _ in before..f.calls().len() {
            times.push(now);
        }
        now += dt;
    }
    (events, times)
}

fn state(r: &JobRunner, id: JobId) -> JobState {
    r.job(id).unwrap().state.clone()
}

/// Answers at submit, but hands completions back only on `release`: an invocation "in flight".
struct Held {
    fake: Arc<FakeChctl>,
    held: Vec<Completion>,
    done: Vec<Completion>,
    /// Every `Driver::cancel`.
    cancelled: Vec<u64>,
}

impl Held {
    fn new(fake: Arc<FakeChctl>) -> Self {
        Self {
            fake,
            held: Vec::new(),
            done: Vec::new(),
            cancelled: Vec::new(),
        }
    }

    fn release(&mut self) {
        self.done.append(&mut self.held);
    }
}

impl Driver for Held {
    fn submit(&mut self, r: Request) {
        let result = self.fake.respond_now(&r.inv);
        self.held.push(Completion { id: r.id, result });
    }

    fn drain(&mut self) -> Vec<Completion> {
        std::mem::take(&mut self.done)
    }

    fn cancel(&mut self, id: u64) {
        self.cancelled.push(id);
        self.held.retain(|c| c.id != id);
    }
}

#[test]
fn start_then_poll_until_running() {
    let seq = r#"sequence = [ { stdout_inline = '{"state":"starting"}', times = 2 }, { stdout_inline = '{"state":"running"}' } ]"#;
    let f = fake(&format!("{START_OK}{}", get_rule(seq)));
    let mut d = InlineDriver::new(f.clone());
    let mut r = JobRunner::default();
    let id = r.start(start_spec(POLL_TIMEOUT_SECS));
    assert_eq!(r.running(), 1);
    let (events, times) = run(&mut r, &mut d, &f, 0.0, 20.0, 0.5);
    assert_eq!(state(&r, id), JobState::Succeeded);
    assert_eq!(times, [0.0, 0.0, 2.0, 5.0], "start, then gets at 0, 2, 5");
    assert_eq!(count(&f, &start_args()), 1);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0, 5.0);
    let job = r.job(id).unwrap();
    assert_eq!(job.commands.len(), 2);
    assert!(job.commands[0].starts_with("clickhousectl cloud service start"));
    assert_eq!(job.history.len(), 2);
    assert_eq!(job.history[1].attempts, 3);
    assert_eq!(job.secs, Some(5.0));
    assert_eq!(r.running(), 0);
}

#[test]
fn backoff_is_2_3_4_5_capped_at_15_and_timeout_gives_unknown() {
    let f = fake(&format!(
        "{START_OK}{}",
        get_rule(r#"stdout_inline = '{"state":"starting"}'"#)
    ));
    let mut d = InlineDriver::new(f.clone());
    let mut r = JobRunner::default();
    let id = r.start(start_spec(POLL_TIMEOUT_SECS));
    let (events, times) = run(&mut r, &mut d, &f, 0.0, 700.0, 0.125);
    let gaps: Vec<f64> = times[1..].windows(2).map(|w| w[1] - w[0]).collect();
    assert_eq!(gaps[..7], [2.0, 3.0, 4.5, 6.75, 10.125, 15.0, 15.0]);
    assert!(gaps.iter().all(|g| *g <= 15.0));
    match state(&r, id) {
        JobState::Unknown { reason } => assert_eq!(reason, "Still `starting` after 10 min."),
        s => panic!("{s:?}"),
    }
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0, 600.0, "ends at the deadline");
    assert!(r.job(id).unwrap().state.can_recheck());
}

fn ended(rules: &str, spec: JobSpec) -> (JobState, Arc<FakeChctl>) {
    let f = fake(rules);
    let mut d = InlineDriver::new(f.clone());
    let mut r = JobRunner::default();
    let id = r.start(spec);
    run(&mut r, &mut d, &f, 0.0, 120.0, 1.0);
    (state(&r, id), f)
}

const ENVELOPE: &str = r#"
[[rule]]
argv = ["cloud", "service", "start", "**"]
exit = 1
stderr_inline = '{"error":{"code":"http_4xx","message":"The service cannot start now","details":"409 Conflict"}}'
"#;

#[test]
fn run_exit_1_fails_with_the_envelope_and_may_have_applied() {
    let (s, f) = ended(ENVELOPE, start_spec(POLL_TIMEOUT_SECS));
    match &s {
        JobState::Failed {
            error,
            maybe_applied,
        } => {
            assert_eq!(error.code, "http_4xx");
            assert_eq!(error.message, "The service cannot start now");
            assert_eq!(error.details.as_deref(), Some("409 Conflict"));
            assert!(maybe_applied);
        }
        s => panic!("{s:?}"),
    }
    assert!(s.can_recheck());
    assert_eq!(f.calls().len(), 1, "no poll after a failed write");

    // A read that fails doesn't claim it may have applied.
    let mut spec = start_spec(POLL_TIMEOUT_SECS);
    if let StepSpec::Run { inv, .. } = &mut spec.steps[0] {
        inv.mutating = false;
    }
    let (s, _) = ended(ENVELOPE, spec);
    assert!(matches!(
        s,
        JobState::Failed {
            maybe_applied: false,
            ..
        }
    ));
}

#[test]
fn run_exit_4_fails_auth_required() {
    let rules = r#"
[[rule]]
argv = ["cloud", "service", "start", "**"]
exit = 4
stderr = "chctl/errors/auth-required.stderr"
"#;
    let (s, _) = ended(rules, start_spec(POLL_TIMEOUT_SECS));
    match s {
        JobState::Failed {
            error,
            maybe_applied,
        } => {
            assert!(error.is_auth());
            assert!(!maybe_applied);
        }
        s => panic!("{s:?}"),
    }
}

#[test]
fn run_timeout_cancel_or_crash_of_a_write_is_unknown() {
    for body in ["hang = true", "exit = 3", "exit = 137"] {
        let rules =
            format!("[[rule]]\nargv = [\"cloud\", \"service\", \"start\", \"**\"]\n{body}\n");
        let (s, f) = ended(&rules, start_spec(POLL_TIMEOUT_SECS));
        match s {
            JobState::Unknown { reason } => {
                assert!(
                    reason.contains("we don't know if it applied"),
                    "{body}: {reason}"
                );
            }
            s => panic!("{body}: {s:?}"),
        }
        assert_eq!(f.calls().len(), 1, "{body}: never retried");
    }
}

#[test]
fn chctl_timeout_or_transport_envelope_on_a_write_is_unknown() {
    // FU-07: chctl's own `timeout`/`transport` envelope (exit 1) is "we don't know", like the
    // runner's own deadline; any other envelope code stays a failure.
    for (body, unknown) in [
        ("stderr = \"chctl/errors/timeout.stderr\"", true),
        ("stderr = \"chctl/errors/transport.stderr\"", true),
        ("stderr = \"chctl/errors/rate-limited.stderr\"", false),
    ] {
        let rules = format!(
            "[[rule]]\nargv = [\"cloud\", \"service\", \"start\", \"**\"]\nexit = 1\n{body}\n"
        );
        let (s, f) = ended(&rules, start_spec(POLL_TIMEOUT_SECS));
        assert_eq!(
            matches!(s, JobState::Unknown { .. }),
            unknown,
            "{body}: {s:?}"
        );
        assert!(s.can_recheck(), "{body}");
        assert_eq!(f.calls().len(), 1, "{body}: never retried, never polled");

        // The same envelope on a read is an ordinary failure: nothing may have applied.
        let mut read = start_spec(POLL_TIMEOUT_SECS);
        if let StepSpec::Run { inv, .. } = &mut read.steps[0] {
            inv.mutating = false;
        }
        let (s, _) = ended(&rules, read);
        assert!(
            matches!(
                s,
                JobState::Failed {
                    maybe_applied: false,
                    ..
                }
            ),
            "{body}: {s:?}"
        );
    }
}

#[test]
fn unknown_outcome_branches_on_the_envelope_code_only() {
    let runtime = |code: &str| ChctlError::Runtime {
        code: code.to_owned(),
        message: "timeout".to_owned(),
        details: None,
        raw: serde_json::Value::Null,
    };
    assert!(unknown_outcome(&runtime("timeout")));
    assert!(unknown_outcome(&runtime("transport")));
    assert!(!unknown_outcome(&runtime("http_5xx")));
    assert!(!unknown_outcome(&ChctlError::Timeout), "handled as a kill");
}

#[test]
fn poll_value_in_failed_names_the_state() {
    let (s, _) = ended(
        &format!(
            "{START_OK}{}",
            get_rule(r#"stdout_inline = '{"state":"failed"}'"#)
        ),
        start_spec(POLL_TIMEOUT_SECS),
    );
    match s {
        JobState::Failed { error, .. } => {
            assert_eq!(error.code, "state");
            assert!(error.message.contains("`failed`"), "{}", error.message);
        }
        s => panic!("{s:?}"),
    }
}

fn transport() -> &'static str {
    r#"{ exit = 1, stderr_inline = '{"error":{"code":"transport","message":"connection reset"}}' }"#
}

#[test]
fn transient_poll_errors_keep_polling_and_five_in_a_row_are_unknown() {
    let four = r#"sequence = [ { exit = 1, stderr_inline = '{"error":{"code":"rate_limited","message":"slow down"}}', times = 4 }, { stdout_inline = '{"state":"running"}' } ]"#;
    let (s, f) = ended(
        &format!("{START_OK}{}", get_rule(four)),
        start_spec(POLL_TIMEOUT_SECS),
    );
    assert_eq!(s, JobState::Succeeded);
    assert_eq!(count(&f, &get_args()), 5);

    let five = format!("sequence = [ {} ]", transport());
    let (s, f) = ended(
        &format!("{START_OK}{}", get_rule(&five)),
        start_spec(POLL_TIMEOUT_SECS),
    );
    match s {
        JobState::Unknown { reason } => assert!(reason.contains("transport"), "{reason}"),
        s => panic!("{s:?}"),
    }
    assert_eq!(count(&f, &get_args()), 5);
    // A timed-out read counts as transient too.
    let (s, f) = ended(
        &format!("{START_OK}{}", get_rule("hang = true")),
        start_spec(POLL_TIMEOUT_SECS),
    );
    assert!(matches!(s, JobState::Unknown { .. }));
    assert_eq!(count(&f, &get_args()), 5);
}

#[test]
fn resource_not_found_follows_the_check() {
    // `resource_not_found`, after debug lines.
    let gone = get_rule("exit = 1\nstderr = \"chctl/errors/debug-then-envelope.stderr\"");
    let mut delete = start_spec(POLL_TIMEOUT_SECS);
    if let StepSpec::PollUntil { check, .. } = &mut delete.steps[1] {
        check.not_found = NotFound::Done;
    }
    let (s, _) = ended(&format!("{START_OK}{gone}"), delete);
    assert_eq!(s, JobState::Succeeded);
    let (s, _) = ended(&format!("{START_OK}{gone}"), start_spec(POLL_TIMEOUT_SECS));
    assert!(matches!(s, JobState::Failed { .. }), "{s:?}");
}

#[test]
fn recheck_on_unknown_issues_exactly_one_read() {
    let f = fake(&format!(
        "[[rule]]\nargv = [\"cloud\", \"service\", \"start\", \"**\"]\nhang = true\n{}",
        get_rule(r#"stdout_inline = '{"state":"running"}'"#)
    ));
    let mut d = InlineDriver::new(f.clone());
    let mut r = JobRunner::default();
    let id = r.start(start_spec(POLL_TIMEOUT_SECS));
    run(&mut r, &mut d, &f, 0.0, 10.0, 1.0);
    assert!(matches!(state(&r, id), JobState::Unknown { .. }));
    let before = args_of(&f);
    r.recheck(id);
    let (events, _) = run(&mut r, &mut d, &f, 11.0, 60.0, 1.0);
    let after = args_of(&f);
    assert_eq!(after.len(), before.len() + 1, "{after:?}");
    assert_eq!(after.last(), Some(&get_args()));
    assert_eq!(count(&f, &start_args()), 1, "no mutating command");
    assert_eq!(state(&r, id), JobState::Succeeded);
    assert_eq!(events.len(), 1);

    // Re-check that still sees a transition stays Unknown, after one read.
    let f = fake(&format!(
        "[[rule]]\nargv = [\"cloud\", \"service\", \"start\", \"**\"]\nhang = true\n{}",
        get_rule(r#"stdout_inline = '{"state":"starting"}'"#)
    ));
    let mut d = InlineDriver::new(f.clone());
    let mut r = JobRunner::default();
    let id = r.start(start_spec(POLL_TIMEOUT_SECS));
    run(&mut r, &mut d, &f, 0.0, 1.0, 1.0);
    r.recheck(id);
    run(&mut r, &mut d, &f, 2.0, 60.0, 1.0);
    assert_eq!(f.calls().len(), 2);
    assert!(matches!(state(&r, id), JobState::Unknown { reason } if reason.contains("starting")));
}

#[test]
fn cancel_before_during_run_and_during_poll() {
    let f = fake(&format!(
        "{START_OK}{}",
        get_rule(r#"stdout_inline = '{"state":"starting"}'"#)
    ));
    // Before the Run started.
    let mut r = JobRunner::default();
    let id = r.start(start_spec(POLL_TIMEOUT_SECS));
    r.cancel(id);
    assert_eq!(state(&r, id), JobState::Cancelled);
    assert!(f.calls().is_empty());

    // During the mutating Run: Unknown, and its late result is dropped.
    let mut d = Held::new(f.clone());
    let mut r = JobRunner::default();
    let id = r.start(start_spec(POLL_TIMEOUT_SECS));
    r.tick(0.0, wall(0), &mut d);
    let req = d.held.first().map(|c| c.id).unwrap();
    r.cancel(id);
    assert!(matches!(state(&r, id), JobState::Unknown { .. }));
    assert!(d.cancelled.is_empty(), "cancel waits for the next tick");
    r.tick(0.5, wall(0), &mut d);
    assert_eq!(d.cancelled, [req], "the in-flight run is killed");
    d.release();
    assert!(r.tick(1.0, wall(1), &mut d).is_empty());
    assert!(matches!(state(&r, id), JobState::Unknown { .. }));
    assert_eq!(f.calls().len(), 1);

    // During polling: Cancelled, and it says the change goes on.
    let mut d = InlineDriver::new(f.clone());
    let mut r = JobRunner::default();
    let id = r.start(start_spec(POLL_TIMEOUT_SECS));
    run(&mut r, &mut d, &f, 0.0, 3.0, 1.0);
    assert!(matches!(state(&r, id), JobState::Running { step: 1, .. }));
    r.cancel(id);
    assert_eq!(state(&r, id), JobState::Cancelled);
    assert!(
        r.job(id)
            .unwrap()
            .note
            .as_deref()
            .unwrap()
            .contains("goes on")
    );
    let n = f.calls().len();
    run(&mut r, &mut d, &f, 4.0, 60.0, 1.0);
    assert_eq!(f.calls().len(), n, "no polls after cancel");
}

#[test]
fn restart_mid_poll_resumes_with_the_remaining_timeout() {
    let f = fake(&format!(
        "{START_OK}{}",
        get_rule(r#"stdout_inline = '{"state":"starting"}'"#)
    ));
    let store = Arc::new(MemoryStore::default());
    let mut d = InlineDriver::new(f.clone());
    let mut r = JobRunner::load(Some(store.clone()), wall(0));
    let id = r.start(start_spec(POLL_TIMEOUT_SECS));
    run(&mut r, &mut d, &f, 0.0, 3.0, 1.0);
    drop(r);

    // The app comes back 100 s (wall clock) after the step started.
    let mut r = JobRunner::load(Some(store.clone()), wall(100));
    assert!(matches!(state(&r, id), JobState::Running { step: 1, .. }));
    let before = f.calls().len();
    let (events, times) = run(&mut r, &mut d, &f, 0.0, 600.0, 0.5);
    assert_eq!(times[0], 0.0, "polls at once");
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].0, 500.0,
        "600 s timeout less the 100 s already spent"
    );
    assert!(f.calls().len() > before);
    assert_eq!(count(&f, &start_args()), 1, "the start is never re-issued");
    // A new job after the restart gets a fresh id.
    assert_ne!(r.start(start_spec(60)), id);
}

#[test]
fn restart_mid_run_is_unknown_and_never_reissues() {
    let f = fake(&format!(
        "{START_OK}{}",
        get_rule(r#"stdout_inline = '{"state":"running"}'"#)
    ));
    let store = Arc::new(MemoryStore::default());
    let mut d = Held::new(f.clone());
    let mut r = JobRunner::load(Some(store.clone()), wall(0));
    let running = r.start(start_spec(POLL_TIMEOUT_SECS));
    r.tick(0.0, wall(0), &mut d);
    let queued = r.start(start_spec(POLL_TIMEOUT_SECS));
    drop(r);
    assert_eq!(count(&f, &start_args()), 1);

    let mut r = JobRunner::load(Some(store), wall(5));
    match state(&r, running) {
        JobState::Unknown { reason } => assert!(reason.contains("quit during this step")),
        s => panic!("{s:?}"),
    }
    assert_eq!(state(&r, queued), JobState::Cancelled);
    let mut d = InlineDriver::new(f.clone());
    run(&mut r, &mut d, &f, 0.0, 30.0, 1.0);
    assert_eq!(count(&f, &start_args()), 1, "{:?}", args_of(&f));
    assert_eq!(r.running(), 0);
}

#[test]
fn finished_jobs_are_kept_up_to_twenty() {
    let f = fake(&format!(
        "{START_OK}{}",
        get_rule(r#"stdout_inline = '{"state":"running"}'"#)
    ));
    let store = Arc::new(MemoryStore::default());
    let mut d = InlineDriver::new(f.clone());
    let mut r = JobRunner::load(Some(store.clone()), wall(0));
    for _ in 0..25 {
        r.start(start_spec(POLL_TIMEOUT_SECS));
    }
    run(&mut r, &mut d, &f, 0.0, 1.0, 1.0);
    assert_eq!(r.jobs().count(), KEEP_FINISHED);
    let r = JobRunner::load(Some(store.clone()), wall(10));
    assert_eq!(r.jobs().count(), KEEP_FINISHED);
    assert!(r.jobs().all(|j| j.state == JobState::Succeeded));
    let text = String::from_utf8(store.read(FileKind::Jobs).unwrap().unwrap()).unwrap();
    assert!(text.contains("\"version\": 1"));
    assert!(!text.to_lowercase().contains("secret"));
}

#[test]
fn a_running_job_boosts_its_targets_refresh_kind_until_it_ends() {
    let f = fake(&format!(
        "{START_OK}{}",
        get_rule(
            r#"sequence = [ { stdout = "chctl/cloud-service-get.starting.json", times = 2 }, { stdout = "chctl/cloud-service-get.running.json" } ]"#
        )
    ));
    let mut inv = Inventory::default();
    let kind = RefreshKind::CloudServices { org: ORG.into() };
    inv.scheduler.watch(kind.clone());
    let lane = Lane {
        kind: kind.clone(),
        engine: None,
    };
    assert_eq!(inv.scheduler.interval(&lane, 0.0), Some(30.0));

    let mut d = InlineDriver::new(f.clone());
    let mut r = JobRunner::default();
    r.start(start_spec(POLL_TIMEOUT_SECS));
    r.tick(0.0, wall(0), &mut d);
    assert!(
        r.sync_inventory(&mut inv, 0.0),
        "the first get lands in the store"
    );
    assert_eq!(inv.scheduler.interval(&lane, 0.0), Some(2.0));
    let id = TargetId::from_key(&target()).unwrap();
    assert_eq!(inv.store.get(&id).unwrap().status, crate::Status::Starting);

    for now in [2.0, 5.0] {
        r.tick(now, wall(now as u64), &mut d);
        r.sync_inventory(&mut inv, now);
    }
    assert_eq!(r.running(), 0);
    assert_eq!(inv.store.get(&id).unwrap().status, crate::Status::Running);
    assert_eq!(inv.scheduler.interval(&lane, 6.0), Some(30.0));
}

#[test]
fn next_wake_follows_polls_and_deadlines() {
    let f = fake(&format!(
        "{START_OK}{}",
        get_rule(r#"stdout_inline = '{"state":"starting"}'"#)
    ));
    let mut d = InlineDriver::new(f.clone());
    let mut r = JobRunner::default();
    assert_eq!(r.next_wake(0.0), None);
    r.start(start_spec(1));
    assert_eq!(r.next_wake(0.0), Some(0.0));
    r.tick(0.0, wall(0), &mut d);
    assert_eq!(
        r.next_wake(0.0),
        Some(1.0),
        "the 1 s deadline before the 2 s poll"
    );
}

#[test]
fn a_corrupt_jobs_json_is_moved_aside_and_raises_a_recovery() {
    let store = Arc::new(MemoryStore::with(FileKind::Jobs, "{ not json"));
    let mut r = JobRunner::load(Some(store.clone()), wall(0));
    assert_eq!(r.jobs().count(), 0);
    assert!(!r.file_read_only());
    let rec = r.take_recovery().unwrap();
    assert!(rec.file.ends_with("jobs.json"), "{rec:?}");
    assert!(r.take_recovery().is_none(), "raised once");
    assert_eq!(store.corrupt(FileKind::Jobs).len(), 1);
    r.start(start_spec(POLL_TIMEOUT_SECS));
    let text = String::from_utf8(store.read(FileKind::Jobs).unwrap().unwrap()).unwrap();
    assert!(text.contains("\"version\": 1"), "{text}");
}

#[test]
fn a_newer_jobs_json_is_read_only_and_unknown_keys_are_kept() {
    let newer = r#"{"version": 2, "jobs": [], "future": true}"#;
    let store = Arc::new(MemoryStore::with(FileKind::Jobs, newer));
    let mut r = JobRunner::load(Some(store.clone()), wall(0));
    assert!(r.file_read_only());
    assert!(r.take_recovery().is_none());
    r.start(start_spec(POLL_TIMEOUT_SECS));
    assert_eq!(store.writes(), 0, "a newer file is never written");
    assert_eq!(
        store.read(FileKind::Jobs).unwrap().unwrap(),
        newer.as_bytes()
    );

    let store = Arc::new(MemoryStore::with(
        FileKind::Jobs,
        r#"{"version": 1, "jobs": [], "future": {"a": 1}}"#,
    ));
    let mut r = JobRunner::load(Some(store.clone()), wall(0));
    assert!(!r.file_read_only());
    r.start(start_spec(POLL_TIMEOUT_SECS));
    let text = String::from_utf8(store.read(FileKind::Jobs).unwrap().unwrap()).unwrap();
    assert!(text.contains("\"future\""), "{text}");
}

#[test]
fn pending_jobs_survive_a_restart_on_the_disk_store() {
    let f = fake(&format!(
        "{START_OK}{}",
        get_rule(r#"stdout_inline = '{"state":"starting"}'"#)
    ));
    let dir = tempfile::tempdir().unwrap();
    let paths = || crate::persist::Paths {
        root: dir.path().join("wb"),
    };
    let disk = Arc::new(crate::persist::DiskStore::open(paths()));
    let mut d = InlineDriver::new(f.clone());
    let mut r = JobRunner::load(Some(disk.clone()), wall(0));
    let id = r.start(start_spec(POLL_TIMEOUT_SECS));
    run(&mut r, &mut d, &f, 0.0, 3.0, 1.0);
    drop(r);
    disk.flush();
    drop(disk);

    let disk = Arc::new(crate::persist::DiskStore::open(paths()));
    let r = JobRunner::load(Some(disk), wall(10));
    assert!(matches!(state(&r, id), JobState::Running { step: 1, .. }));
    assert_eq!(r.running(), 1);
}
