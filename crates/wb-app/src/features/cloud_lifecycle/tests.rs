#![allow(clippy::expect_used, clippy::unwrap_used)]
//! WB-019's pure tests: every row of the job table, the scale and update flag builders, the
//! scale mismatch warning and the enabled-state table.

use rune::TextEdit;
use wb_chctl::models::cloud_services::{CloudState, IpAccessEntry, Service, Tag};
use wb_core::jobs::{Check, NotFound, StepSpec};

use super::jobs::{self, Lifecycle, job_for};
use super::scale::{
    Mode, ScaleForm, ScaleRequest, before_after, scale_args, scale_flags, scale_mismatch,
};
use super::update::{UpdateForm, empties_allow_list, update_args, update_flags};

const ORG: &str = "o-1";

fn svc(state: CloudState) -> Service {
    Service {
        id: "s-1".into(),
        name: "prod-eu".into(),
        state,
        ..Service::default()
    }
}

fn fixture(name: &str) -> Service {
    let p = wb_chctl::fake::fixtures_dir().join("chctl").join(name);
    wb_chctl::decode(&std::fs::read_to_string(p).unwrap()).unwrap()
}

fn strs(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| (*s).to_owned()).collect()
}

fn cmd(verb: &str) -> Vec<String> {
    strs(&["cloud", "service", verb, "s-1", "--org-id", ORG, "--json"])
}

/// `(label, args, mutating)` for a Run; `(label, args, check, timeout)` for a poll.
fn run_of(s: &StepSpec) -> (Vec<String>, bool) {
    match s {
        StepSpec::Run { inv, .. } => (inv.args.clone(), inv.mutating),
        StepSpec::PollUntil { .. } => panic!("not a Run: {s:?}"),
    }
}

fn poll_of(s: &StepSpec) -> (Vec<String>, Check, u64) {
    match s {
        StepSpec::PollUntil {
            inv,
            check,
            timeout_secs,
            ..
        } => {
            assert!(!inv.mutating);
            (inv.args.clone(), check.clone(), *timeout_secs)
        }
        StepSpec::Run { .. } => panic!("not a poll: {s:?}"),
    }
}

/// `(op, state, done, failed, timeout)`.
type Row = (
    Lifecycle,
    CloudState,
    &'static [&'static str],
    &'static [&'static str],
    u64,
);

#[test]
fn job_for_builds_every_row_of_the_table() {
    let cwd = Some(std::path::PathBuf::from("/fixture/acme"));
    // (op, state, done, failed, timeout)
    let rows: [Row; 4] = [
        (
            Lifecycle::Start,
            CloudState::Stopped,
            &["running"],
            &["failed", "terminated"],
            900,
        ),
        (
            Lifecycle::Stop,
            CloudState::Running,
            &["stopped", "idle"],
            &["failed", "terminated"],
            900,
        ),
        (
            Lifecycle::Wake,
            CloudState::Idle,
            &["running"],
            &["failed", "stopped"],
            600,
        ),
        (
            Lifecycle::Scale,
            CloudState::Running,
            &["running", "idle", "stopped"],
            &["failed"],
            900,
        ),
    ];
    for (op, state, done, failed, timeout) in rows {
        let flags = if op == Lifecycle::Scale {
            strs(&["--num-replicas", "3"])
        } else {
            Vec::new()
        };
        let spec = job_for(op, ORG, &svc(state), &flags, cwd.clone()).expect("a job");
        assert_eq!(spec.target.as_deref(), Some("cloud-service:o-1:s-1"));
        assert!(spec.title.ends_with("prod-eu"), "{}", spec.title);
        assert_eq!(spec.steps.len(), 2, "{op:?}");
        let (args, mutating) = run_of(&spec.steps[0]);
        let mut want = cmd(op.verb());
        if op == Lifecycle::Scale {
            want.splice(4..4, flags.clone());
        }
        assert_eq!(args, want, "{op:?}");
        assert!(mutating);
        let (get, check, t) = poll_of(&spec.steps[1]);
        assert_eq!(get, cmd("get"));
        assert_eq!(check.pointer, "/state");
        assert_eq!(check.done, strs(done), "{op:?}");
        assert_eq!(check.failed, strs(failed), "{op:?}");
        assert_eq!(check.not_found, NotFound::Failed);
        assert_eq!(t, timeout, "{op:?}");
        assert_eq!(spec.steps[1].inv().cwd, cwd);
    }
    // Update: one Run of 60 s; its output is the service.
    let u = job_for(
        Lifecycle::Update,
        ORG,
        &svc(CloudState::Running),
        &strs(&["--new-name", "x"]),
        None,
    )
    .unwrap();
    assert_eq!(u.steps.len(), 1);
    let (args, _) = run_of(&u.steps[0]);
    assert_eq!(
        args,
        strs(&[
            "cloud",
            "service",
            "update",
            "s-1",
            "--new-name",
            "x",
            "--org-id",
            ORG,
            "--json"
        ])
    );
    assert_eq!(u.steps[0].inv().timeout_secs, Some(60));
    // Reset password is not a job.
    assert!(
        job_for(
            Lifecycle::ResetPassword,
            ORG,
            &svc(CloudState::Running),
            &[],
            None
        )
        .is_none()
    );
}

#[test]
fn delete_stops_a_running_service_first_and_never_forces() {
    for (state, stops) in [
        (CloudState::Running, true),
        (CloudState::Idle, true),
        (CloudState::Starting, true),
        (CloudState::Stopped, false),
        (CloudState::Failed, false),
    ] {
        let spec = job_for(Lifecycle::Delete, ORG, &svc(state.clone()), &[], None).unwrap();
        let all: Vec<String> = spec
            .steps
            .iter()
            .flat_map(|s| s.inv().args.clone())
            .collect();
        assert!(!all.iter().any(|a| a == "--force"), "{state:?}");
        let n = if stops { 4 } else { 2 };
        assert_eq!(spec.steps.len(), n, "{state:?}");
        if stops {
            assert_eq!(run_of(&spec.steps[0]).0, cmd("stop"));
            let (_, c, t) = poll_of(&spec.steps[1]);
            assert_eq!(c.done, strs(&["stopped", "idle"]));
            assert_eq!(t, 900);
        }
        assert_eq!(run_of(&spec.steps[n - 2]).0, cmd("delete"));
        let (get, c, t) = poll_of(&spec.steps[n - 1]);
        assert_eq!(get, cmd("get"));
        assert_eq!(c.done, strs(&["terminated", "softdeleted"]));
        assert_eq!(c.failed, strs(&["failed"]));
        assert_eq!(c.not_found, NotFound::Done);
        assert_eq!(t, 1200);
    }
}

#[test]
fn actions_apply_per_the_state_table() {
    use Lifecycle::*;
    let on = |op: Lifecycle| -> Vec<&str> {
        [
            "running",
            "idle",
            "stopped",
            "starting",
            "stopping",
            "awaking",
            "degraded",
            "partially_running",
            "provisioning",
            "terminating",
            "softdeleting",
            "failed",
        ]
        .into_iter()
        .filter(|s| op.applies(s))
        .collect()
    };
    assert_eq!(on(Start), ["stopped"]);
    assert_eq!(
        on(Stop),
        ["running", "idle", "degraded", "partially_running"]
    );
    assert_eq!(on(Wake), ["idle"]);
    assert_eq!(on(Scale), ["running", "idle", "stopped"]);
    assert_eq!(on(ResetPassword), ["running", "idle", "stopped"]);
    for op in [Update, Delete] {
        assert!(!op.applies("terminating") && !op.applies("softdeleting"));
        assert!(op.applies("running") && op.applies("failed") && op.applies("provisioning"));
    }
    let destructive: Vec<Lifecycle> = Lifecycle::ALL
        .into_iter()
        .filter(|o| o.destructive())
        .collect();
    assert_eq!(destructive, [Stop, ResetPassword, Delete]);
    // A re-check that sees the change accepted keeps watching.
    assert!(jobs::accepted(Start, "starting") && !jobs::accepted(Start, "stopped"));
    assert!(jobs::accepted(Wake, "awaking") && jobs::accepted(Stop, "stopping"));
}

fn form(svc: &Service) -> ScaleForm {
    ScaleForm::from_service(svc)
}

#[test]
fn scale_emits_only_changed_flags() {
    let cur = fixture("cloud-service-get.prod-eu.json"); // vertical, 3 × 16–32 GiB, idle off, 15 min
    let f = form(&cur);
    assert_eq!(f.mode, Mode::Vertical);
    assert_eq!(
        (f.min_mem.text.as_str(), f.max_mem.text.as_str()),
        ("16", "32")
    );
    assert_eq!(
        scale_flags(&cur, &f).unwrap(),
        Vec::<String>::new(),
        "no change, no flags"
    );
    let mut f2 = f.clone();
    f2.min_mem = TextEdit::new("32");
    assert_eq!(
        scale_flags(&cur, &f2).unwrap(),
        strs(&["--min-replica-memory-gb", "32"])
    );
    let a = scale_args(ORG, &cur, &f2).unwrap();
    assert_eq!(&a[..4], ["cloud", "service", "scale", cur.id.as_str()]);
    assert_eq!(&a[a.len() - 3..], ["--org-id", ORG, "--json"]);
    // Replicas, idle and its timeout.
    let mut f3 = f.clone();
    f3.replicas = TextEdit::new("2");
    f3.idle = true;
    f3.idle_timeout = TextEdit::new("10");
    assert_eq!(
        scale_flags(&cur, &f3).unwrap(),
        strs(&[
            "--num-replicas",
            "2",
            "--idle-scaling",
            "true",
            "--idle-timeout-minutes",
            "10"
        ])
    );
    // A mode change adds --autoscaling-mode; horizontal pairs its flags.
    let mut h = f.clone();
    h.mode = Mode::Horizontal;
    h.min_replicas = TextEdit::new("2");
    h.max_replicas = TextEdit::new("6");
    h.h_mem = TextEdit::new("16");
    assert_eq!(
        scale_flags(&cur, &h).unwrap(),
        strs(&[
            "--autoscaling-mode",
            "horizontal",
            "--min-replicas",
            "2",
            "--max-replicas",
            "6",
            "--min-replica-memory-gb",
            "16",
            "--max-replica-memory-gb",
            "16",
        ])
    );
}

#[test]
fn invalid_scale_values_are_field_errors() {
    let cur = fixture("cloud-service-get.prod-eu.json");
    let errs = |edit: fn(&mut ScaleForm)| -> Vec<&'static str> {
        let mut f = form(&cur);
        edit(&mut f);
        scale_flags(&cur, &f)
            .err()
            .unwrap_or_default()
            .into_iter()
            .map(|e| e.field)
            .collect()
    };
    assert_eq!(errs(|f| f.min_mem = TextEdit::new("6")), ["min-mem"]);
    assert_eq!(errs(|f| f.min_mem = TextEdit::new("10")), ["min-mem"]);
    assert_eq!(errs(|f| f.max_mem = TextEdit::new("400")), ["max-mem"]);
    assert_eq!(
        errs(|f| f.min_mem = TextEdit::new("64")),
        ["max-mem"],
        "min > max"
    );
    assert_eq!(errs(|f| f.replicas = TextEdit::new("51")), ["replicas"]);
    assert_eq!(errs(|f| f.replicas = TextEdit::new("two")), ["replicas"]);
    assert_eq!(
        errs(|f| {
            f.idle = true;
            f.idle_timeout = TextEdit::new("3");
        }),
        ["idle-timeout"]
    );
    // With scale-to-zero off the timeout is disabled and never checked or sent.
    let mut off = form(&cur);
    off.idle = false;
    off.idle_timeout = TextEdit::new("3");
    assert_eq!(scale_flags(&cur, &off), Ok(Vec::new()));
}

#[test]
fn a_scale_that_lands_short_is_a_warning() {
    let req = ScaleRequest::from_flags(&strs(&[
        "--min-replica-memory-gb",
        "32",
        "--num-replicas",
        "3",
    ]));
    assert_eq!(req.min_mem, Some(32));
    let scaled = fixture("cloud-service-get.scaled.json");
    assert_eq!(scale_mismatch(&req, &scaled), None);
    let before = fixture("cloud-service-get.prod-eu.json");
    let w = scale_mismatch(&req, &before).expect("a warning");
    assert!(
        w.contains("Requested 32 GiB") && w.contains("16–32 GiB"),
        "{w}"
    );
    let lines = before_after(&before, &req);
    assert!(
        lines.iter().any(|l| l.contains("16–32 GiB → 32 GiB")),
        "{lines:?}"
    );
}

fn staging() -> Service {
    let mut s = fixture("cloud-service-get.staging-idle.json");
    s.tags = vec![Tag {
        key: "team".into(),
        value: "data".into(),
        ..Tag::default()
    }];
    s
}

#[test]
fn update_emits_changed_flags_and_rejects_add_and_remove_tags_together() {
    let cur = staging();
    let f = UpdateForm::from_service(&cur);
    assert_eq!(update_flags(&cur, &f).unwrap(), Vec::<String>::new());
    let mut f2 = f.clone();
    f2.name = TextEdit::new(" staging-eu ");
    f2.ip_add = TextEdit::new("198.51.100.0/24");
    f2.ip_add_description = TextEdit::new("VPN");
    f2.ip_remove = vec![true];
    f2.channel = Some("fast".into());
    f2.tag_add = TextEdit::new("env=staging, owner");
    f2.mysql = true;
    assert_eq!(
        update_flags(&cur, &f2).unwrap(),
        strs(&[
            "--new-name",
            "staging-eu",
            "--add-ip-allow",
            "198.51.100.0/24=VPN",
            "--remove-ip-allow",
            "203.0.113.0/24",
            "--release-channel",
            "fast",
            "--add-tag",
            "env=staging",
            "--add-tag",
            "owner",
            "--enable-endpoint",
            "mysql",
        ])
    );
    let a = update_args(ORG, &cur, &f2).unwrap();
    assert_eq!(&a[..4], ["cloud", "service", "update", cur.id.as_str()]);
    // Add and remove tags together: refused, as chctl would.
    let mut both = f.clone();
    both.tag_add = TextEdit::new("env=staging");
    both.tag_remove = vec![true];
    let errs = update_flags(&cur, &both).unwrap_err();
    assert_eq!(errs[0].field, "tag-add");
    assert_eq!(errs[0].message, super::update::TAGS_BOTH);
    let mut rm = f.clone();
    rm.tag_remove = vec![true];
    assert_eq!(
        update_flags(&cur, &rm).unwrap(),
        strs(&["--remove-tag", "team=data"])
    );
    // A bad CIDR and an empty name.
    let mut bad = f.clone();
    bad.ip_add = TextEdit::new("not-an-ip");
    bad.name = TextEdit::new("  ");
    let fields: Vec<&str> = update_flags(&cur, &bad)
        .unwrap_err()
        .into_iter()
        .map(|e| e.field)
        .collect();
    assert_eq!(fields, ["name", "ip-add"]);
}

#[test]
fn removing_every_allow_entry_warns() {
    let mut cur = staging();
    cur.ip_access_list.push(IpAccessEntry {
        source: "192.0.2.0/24".into(),
        ..IpAccessEntry::default()
    });
    let mut f = UpdateForm::from_service(&cur);
    f.ip_remove = vec![true, false];
    assert!(!empties_allow_list(&cur, &f));
    f.ip_remove = vec![true, true];
    assert!(empties_allow_list(&cur, &f));
    f.ip_add = TextEdit::new("198.51.100.7");
    assert!(!empties_allow_list(&cur, &f));
}

/// FU-18 5: in `cloud-job-unknown`, while the start's outcome is unknown every lifecycle action
/// on `events` is disabled with "Re-check first"; Re-check is the only action.
#[test]
fn an_unknown_outcome_disables_every_lifecycle_action_until_rechecked() {
    let mut s = crate::state::AppState::default();
    super::scenes::job_unknown(&mut s);
    for (a, _) in super::actions::ORDER {
        assert_eq!(
            (a.enabled)(&s),
            Err(super::actions::RECHECK_FIRST),
            "{}",
            a.title
        );
    }
    assert_eq!(super::actions::RECHECK_FIRST, "Re-check first");
}
