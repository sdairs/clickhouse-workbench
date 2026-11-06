//! The jobs scenes (WB-010): `jobs-empty`, `jobs-running` (the demo job mid-poll),
//! `jobs-finished` (one succeeded, one failed with an envelope, one unknown) and `jobs-toasts`
//! (three toasts and "+2 more"). Jobs run on the virtual clock before time 0, so the elapsed
//! column and the tree are the same on every run.

use std::path::PathBuf;
use std::sync::Arc;

use wb_chctl::fake::{Scenario, fixtures_dir};
use wb_chctl::{FakeChctl, VecSink};
use wb_core::jobs::{
    Check, InvocationSpec, LOCAL_START_TIMEOUT_SECS, POLL_TIMEOUT_SECS, Select, StepSpec,
};
use wb_core::{InlineDriver, JobSpec, TargetId};

use crate::features::jobs::{self, DEMO_ORG, ToastKind, ToastSpec};
use crate::services;
use crate::state::AppState;

const PROJECT: &str = "/home/user/acme";

/// The m0-demo inventory, so jobs show their targets' names.
fn prime(s: &mut AppState) {
    if let Err(e) = services::prime(s, "m0-demo.toml", PROJECT) {
        s.services.error = Some(e.to_string());
    }
}

/// The dock open on Jobs at a height that shows a few rows.
fn dock(s: &mut AppState) {
    jobs::open_dock(s);
    s.shell.dock.height = 280.0;
}

/// No jobs: the Jobs tab's empty state.
pub fn empty(s: &mut AppState) {
    prime(s);
    dock(s);
}

/// The demo job polling `service get` (second read, `starting`), selected in the inspector.
pub fn running(s: &mut AppState) {
    prime(s);
    let id = s.jobs.runner.start(jobs::demo_spec(None));
    if let Some(mut d) = s.services.jobs_driver.take() {
        for now in [-2.0, 0.0] {
            jobs::step(s, now, d.as_mut());
        }
        s.services.jobs_driver = Some(d);
    }
    jobs::select(s, id);
    dock(s);
}

fn local_start(name: &str) -> JobSpec {
    let project = PathBuf::from(PROJECT);
    let target = TargetId::LocalClickHouse {
        project: project.clone(),
        name: name.into(),
    };
    JobSpec {
        title: format!("Start {name}"),
        target: Some(target.key()),
        steps: vec![
            StepSpec::Run {
                label: "Start the server".into(),
                inv: InvocationSpec::mutating(["local", "clickhouse", "start", name, "--json"])
                    .cwd(Some(project.clone())),
            },
            StepSpec::PollUntil {
                label: "Wait for it to run".into(),
                inv: InvocationSpec::read(["local", "clickhouse", "list", "--json"])
                    .cwd(Some(project)),
                check: Check {
                    pointer: "/running".into(),
                    done: vec!["true".into()],
                    select: Some(Select {
                        array_pointer: "/servers".into(),
                        key: "name".into(),
                        equals: name.into(),
                    }),
                    ..Check::default()
                },
                timeout_secs: LOCAL_START_TIMEOUT_SECS,
            },
        ],
    }
}

fn cloud_stop(id: &str, name: &str) -> JobSpec {
    let args = |verb: &str| {
        ["cloud", "service", verb, id, "--org-id", DEMO_ORG, "--json"].map(String::from)
    };
    JobSpec {
        title: format!("Stop {name}"),
        target: Some(
            TargetId::CloudService {
                org: DEMO_ORG.into(),
                id: id.into(),
            }
            .key(),
        ),
        steps: vec![
            StepSpec::Run {
                label: "Stop the service".into(),
                inv: InvocationSpec::mutating(args("stop")),
            },
            StepSpec::PollUntil {
                label: "Wait for stopped".into(),
                inv: InvocationSpec::read(args("get")),
                check: Check::state(&["stopped", "idle"], &["failed"]),
                timeout_secs: POLL_TIMEOUT_SECS,
            },
        ],
    }
}

/// Jobs (WB-010): one job of each ending, for the `jobs-finished` scene and tests.
///
/// - `cloud service start` on `events` is accepted and `get` answers running: Succeeded.
/// - `local clickhouse start dev` exits 1 with a `startup_exit` envelope (details and guidance):
///   Failed, and it may have partly applied.
/// - `cloud service stop` on `etl` never answers: the write timed out, so the job is Unknown.
///
/// The envelope is hand-written from chctl 0.5.0's local error shape (`code`, `message`,
/// `details`, `guidance[]`).
const JOBS_SCENARIO: &str = r#"
name = "jobs"
chctl_version = "0.5.0"

[[rule]]
argv = ["--version"]
stdout = "chctl/version.stdout"

[[rule]]
argv = ["cloud", "service", "start", "00000000-0000-4000-8000-000000000004", "**"]
stdout = "chctl/cloud-service-get.starting.json"

[[rule]]
argv = ["cloud", "service", "get", "00000000-0000-4000-8000-000000000004", "**"]
stdout = "chctl/cloud-service-get.running.json"

[[rule]]
argv = ["local", "clickhouse", "start", "dev", "--json"]
exit = 1
stderr = "chctl/errors/startup-exit.stderr"

[[rule]]
argv = ["cloud", "service", "stop", "00000000-0000-4000-8000-000000000003", "**"]
hang = true
"#;

/// Runs the three `JOBS_SCENARIO` jobs to their ends: Start events (succeeded), Start dev (failed
/// with `startup_exit`), Stop etl (unknown: the write timed out). Returns the failed job.
fn run_finished(s: &mut AppState) -> Option<wb_core::JobId> {
    let sc = Scenario::parse(JOBS_SCENARIO, &fixtures_dir()).ok()?;
    let fake = Arc::new(FakeChctl::new(sc, VecSink::new()));
    let mut d = InlineDriver::new(fake);
    s.jobs.runner.start(jobs::demo_spec(None));
    jobs::step(s, -95.0, &mut d);
    let failed = s.jobs.runner.start(local_start("dev"));
    jobs::step(s, -64.0, &mut d);
    s.jobs
        .runner
        .start(cloud_stop("00000000-0000-4000-8000-000000000003", "etl"));
    jobs::step(s, -12.0, &mut d);
    Some(failed)
}

/// One job of each ending; the failed one selected, its details open.
pub fn finished(s: &mut AppState) {
    prime(s);
    if let Some(failed) = run_finished(s) {
        jobs::select(s, failed);
        s.jobs.details_open.push(failed);
    }
    s.toasts = Default::default();
    dock(s);
}

/// The three finished jobs' toasts over two older ones folded into "+2 more".
pub fn toasts(s: &mut AppState) {
    prime(s);
    for (key, title) in [
        ("older-1", "Install 25.10 done"),
        ("older-2", "Stop default done"),
    ] {
        s.toasts.push(ToastSpec {
            key: key.into(),
            title: title.into(),
            body: None,
            kind: ToastKind::Success,
            action: None,
        });
    }
    run_finished(s);
}
