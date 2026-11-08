#![allow(clippy::expect_used, clippy::unwrap_used)]
//! WB-014's unit and `rune::Runtime` tests, on the `versions-*` scenarios with the inline driver.

use std::sync::Arc;

use rune::{Env, Runtime};
use wb_chctl::fake::{Scenario, fixtures_dir};
use wb_chctl::{FakeChctl, VecSink};
use wb_core::jobs::{InvocationSpec, StepSpec};
use wb_core::{InlineDriver, JobSpec, TargetId};

use super::jobs::{install_args, remove_args, use_args, use_timeout};
use super::*;

const DT: f64 = 1.0 / 60.0;

fn runtime(scenario: &str, flags: &[&str]) -> (Runtime<AppState>, Arc<FakeChctl>) {
    let mut s = AppState::default();
    let fake = scenes::start(&mut s, scenario, flags).expect("scenario");
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    rt.frame(DT);
    (rt, fake)
}

fn calls(fake: &FakeChctl, prefix: &[&str]) -> Vec<Vec<String>> {
    fake.calls()
        .into_iter()
        .map(|c| c.args)
        .filter(|a| a.len() >= prefix.len() && a[..prefix.len()] == *prefix)
        .collect()
}

fn click(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(DT);
    rt.frame(DT);
}

fn text_of(rt: &Runtime<AppState>, key: &str) -> Option<String> {
    let els = rt.elements();
    let e = els.iter().find(|e| e.key.as_deref() == Some(key))?;
    Some(
        e.label
            .clone()
            .or_else(|| e.text.clone())
            .unwrap_or_default(),
    )
}

#[test]
fn argv_builders_follow_the_contract() {
    assert_eq!(
        install_args("26.10", false),
        ["local", "install", "26.10", "--json"]
    );
    assert_eq!(
        install_args("26.9.1.1312", true),
        ["local", "install", "26.9.1.1312", "--force", "--json"]
    );
    assert_eq!(use_args("26.10", true), ["local", "use", "26.10", "--json"]);
    assert_eq!(
        use_args("26.10", false),
        ["local", "use", "26.10", "--no-global", "--json"]
    );
    assert_eq!(
        remove_args("26.8.1.1760", true),
        ["local", "remove", "26.8.1.1760", "--force", "--json"]
    );
    assert_eq!(use_timeout(true), 60);
    assert_eq!(use_timeout(false), 15 * 60);
}

const PREFIX_SCENARIO: &str = r#"
name = "versions-prefix"
chctl_version = "0.5.0"

[[rule]]
argv = ["local", "clickhouse", "list", "--global", "--json"]
stdout_inline = '''
{"servers":[
 {"name":"a","running":true,"pid":1,"version":"26.9.1.585","project":"/fixture/one","engine":"clickhouse"},
 {"name":"b","running":true,"pid":2,"version":"26.9.1.5","project":"/fixture/two","engine":"clickhouse"},
 {"name":"c","running":false,"version":"26.9.1.585","project":"/fixture/three","engine":"clickhouse"}],
 "total_servers":3,"total_running_servers":2}
'''
"#;

#[test]
fn in_use_by_matches_exact_strings_of_running_servers_only() {
    let sc = Scenario::parse(PREFIX_SCENARIO, &fixtures_dir()).unwrap();
    let fake = Arc::new(FakeChctl::new(sc, VecSink::new()));
    let mut inv = wb_core::Inventory::default();
    inv.scheduler.watch(wb_core::RefreshKind::LocalGlobal);
    inv.tick(0.0, &mut InlineDriver::new(fake));
    let a = TargetId::LocalClickHouse {
        project: "/fixture/one".into(),
        name: "a".into(),
    };
    assert_eq!(
        in_use_by("26.9.1.585", &inv.store),
        std::slice::from_ref(&a)
    );
    assert_eq!(in_use_by("26.9.1.5", &inv.store).len(), 1);
    assert!(in_use_by("26.9.1", &inv.store).is_empty());
    assert!(in_use_by("26.9", &inv.store).is_empty());
    assert_eq!(server_label(&a, &inv.store), "a · /fixture/one");
}

#[test]
fn paths_are_shortened_for_display() {
    assert_eq!(
        short_binary_path("/fixture/home/.clickhouse/versions/26.9.1.1312/clickhouse"),
        "~/.clickhouse/versions/26.9.1.1312/clickhouse"
    );
    assert_eq!(tilde("/fixture/acme"), "/fixture/acme");
    assert!(matches_spec("26.10.1.1023", "26.10") && !matches_spec("26.100.1.1", "26.10"));
}

#[test]
fn opening_reads_the_three_lists_once_and_shows_the_default() {
    let (mut rt, fake) = runtime("versions-basic", &[]);
    assert_eq!(calls(&fake, &["local", "which"]).len(), 1);
    assert_eq!(calls(&fake, &["local", "list", "--json"]).len(), 1);
    assert_eq!(calls(&fake, &["local", "list", "--remote"]).len(), 1);
    assert_eq!(
        text_of(&rt, "versions/default").as_deref(),
        Some("Default: 26.9 (26.9.1.1312)")
    );
    assert_eq!(
        text_of(&rt, "versions/installed/26.9.1.1312/in-use").as_deref(),
        Some("default · /fixture/acme")
    );
    assert!(
        rt.find("versions/installed/26.9.1.1312/default-badge")
            .is_some()
    );
    assert!(
        rt.find("versions/installed/26.9.1.585/default-badge")
            .is_none()
    );
    // Idle frames read nothing more (no timer polling).
    for _ in 0..120 {
        rt.frame(DT);
    }
    assert_eq!(calls(&fake, &["local", "list", "--json"]).len(), 1);
    // Re-opening the open tab re-focuses it and reads nothing.
    rt.update(|s: &mut AppState, _| {
        open_page(s);
    });
    rt.frame(DT);
    assert_eq!(
        rt.state
            .shell
            .tabs
            .iter()
            .filter(|t| t.kind == KIND)
            .count(),
        1
    );
    // Focus coming back re-reads installed and the default, not the remote list.
    rt.state
        .inventory
        .scheduler
        .set_visibility(Visibility::Visible, 0.0);
    rt.frame(DT);
    rt.state
        .inventory
        .scheduler
        .set_visibility(Visibility::Focused, 0.0);
    rt.frame(DT);
    rt.frame(DT);
    assert_eq!(calls(&fake, &["local", "list", "--json"]).len(), 2);
    assert_eq!(calls(&fake, &["local", "which"]).len(), 2);
    assert_eq!(calls(&fake, &["local", "list", "--remote"]).len(), 1);
    assert!(fake.unmatched().iter().all(|c| c.args[0] == "cloud"));
}

#[test]
fn install_from_available_runs_the_job_with_a_spinner_then_rereads() {
    let (mut rt, fake) = runtime("versions-install-ok", &[]);
    rt.state.versions.reads.pace = Some(2.0);
    rt.frame(DT);
    click(&mut rt, "versions/available/26.10/install");
    let installs = calls(&fake, &["local", "install"]);
    assert_eq!(installs, [install_args("26.10", false)]);
    assert!(
        rt.find("versions/available/26.10/spinner").is_some(),
        "the row shows a spinner while the job runs"
    );
    assert!(rt.find("versions/installed/26.10.1.1023").is_none());
    let lists = calls(&fake, &["local", "list", "--json"]).len();
    for _ in 0..(2.5 / DT) as usize {
        rt.frame(DT);
    }
    assert!(rt.find("versions/available/26.10/spinner").is_none());
    assert_eq!(calls(&fake, &["local", "list", "--json"]).len(), lists + 1);
    assert!(rt.find("versions/installed/26.10.1.1023").is_some());
    assert_eq!(
        text_of(&rt, "toast/job-1").as_deref(),
        Some("Installed 26.10.1.1023")
    );
    let job = rt.state.jobs.runner.job(wb_core::JobId(1)).unwrap();
    assert_eq!(job.commands, ["clickhousectl local install 26.10 --json"]);
}

#[test]
fn unchecking_the_symlink_option_adds_no_global() {
    let (mut rt, fake) = runtime("versions-basic", &[]);
    click(&mut rt, "versions/installed/26.9.1.585/use");
    assert!(rt.find("versions/use-popover").is_some());
    click(&mut rt, "versions/use-popover/global");
    assert!(!rt.state.versions.use_global);
    click(&mut rt, "versions/use-popover/confirm");
    assert_eq!(
        calls(&fake, &["local", "use"]),
        [use_args("26.9.1.585", false)]
    );
    assert!(rt.find("versions/use-popover").is_none());
    let job = rt.state.jobs.runner.job(wb_core::JobId(1)).unwrap();
    let StepSpec::Run { inv, .. } = &job.spec.steps[0] else {
        panic!("a Run step")
    };
    assert_eq!(inv.timeout_secs, Some(60), "installed: the short timeout");
}

#[test]
fn server_running_opens_the_in_use_step_and_only_the_explicit_button_forces() {
    let (mut rt, fake) = runtime("versions-remove-in-use", &[]);
    click(&mut rt, "versions/installed/26.8.1.1760/remove");
    assert!(rt.find("versions/remove-dialog").is_some());
    // The in-use list shows before the first attempt.
    assert!(rt.find("versions/remove-dialog/in-use").is_some());
    click(&mut rt, "versions/remove-dialog/confirm");
    assert_eq!(
        calls(&fake, &["local", "remove"]),
        [remove_args("26.8.1.1760", false)]
    );
    let d = rt.state.versions.remove.clone().expect("dialog stays open");
    assert!(matches!(d.guard, Some(remove::Guard::InUse { .. })));
    assert!(rt.find("versions/remove-dialog/force").is_some());
    assert!(rt.find("versions/remove-dialog/confirm").is_none());
    assert!(
        rt.find("toast/job-1").is_none(),
        "the dialog explains it; no failure toast"
    );
    click(&mut rt, "versions/remove-dialog/force");
    assert_eq!(
        calls(&fake, &["local", "remove"]),
        [
            remove_args("26.8.1.1760", false),
            remove_args("26.8.1.1760", true)
        ]
    );
    assert!(rt.state.versions.remove.is_none(), "closed once removed");
    assert_eq!(
        text_of(&rt, "toast/job-2").as_deref(),
        Some("Removed 26.8.1.1760")
    );
}

#[test]
fn version_is_default_offers_remove_anyway_and_never_forces_without_it() {
    let (mut rt, fake) = runtime("versions-remove-default", &[]);
    click(&mut rt, "versions/installed/26.9.1.1312/remove");
    click(&mut rt, "versions/remove-dialog/confirm");
    let d = rt.state.versions.remove.clone().expect("dialog");
    assert!(matches!(d.guard, Some(remove::Guard::IsDefault { .. })));
    assert!(rt.find("versions/remove-dialog/force").is_some());
    assert!(rt.find("versions/remove-dialog/choose-default").is_some());
    // FU-18 20: `default · /fixture/acme` runs it, so the in-use block and its action show.
    assert_eq!(
        text_of(&rt, "versions/remove-dialog/in-use-reason").as_deref(),
        Some("Servers are running this version:")
    );
    assert!(rt.find("versions/remove-dialog/in-use").is_some());
    let force_label = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("versions/remove-dialog/force"))
        .and_then(|e| e.label);
    assert_eq!(force_label.as_deref(), Some("Stop them and remove"));
    // "Choose another default" closes it and selects the row; nothing forced.
    click(&mut rt, "versions/remove-dialog/choose-default");
    assert!(rt.state.versions.remove.is_none());
    assert!(
        rt.state
            .versions
            .installed_table
            .is_selected("versions/installed/26.9.1.1312")
    );
    for _ in 0..30 {
        rt.frame(DT);
    }
    let removes = calls(&fake, &["local", "remove"]);
    assert_eq!(removes, [remove_args("26.9.1.1312", false)]);
    assert!(removes.iter().all(|a| !a.contains(&"--force".to_owned())));
}

#[test]
fn a_version_job_started_elsewhere_triggers_a_reread() {
    let (mut rt, fake) = runtime("versions-basic", &[]);
    let before = calls(&fake, &["local", "list", "--json"]).len();
    // WB-013's Start dialog installs the version in its own job.
    rt.update(|s: &mut AppState, _| {
        s.jobs.runner.start(JobSpec {
            title: "Start test".into(),
            target: None,
            steps: vec![StepSpec::Run {
                label: "Install the version".into(),
                inv: InvocationSpec::mutating(install_args("26.10", false)),
            }],
        });
    });
    for _ in 0..4 {
        rt.frame(DT);
    }
    assert_eq!(
        rt.state.jobs.runner.running(),
        0,
        "the outside job finished"
    );
    assert_eq!(calls(&fake, &["local", "list", "--json"]).len(), before + 1);
    assert_eq!(calls(&fake, &["local", "which"]).len(), 2);
    // Not this page's job: its generic toast stands.
    assert_eq!(
        text_of(&rt, "toast/job-1").as_deref(),
        Some("Start test done")
    );
}

#[test]
fn already_installed_is_an_info_toast_and_invalid_typed_input_goes_inline() {
    const SCENARIO: &str = r#"
name = "versions-errors"
chctl_version = "0.5.0"

[[rule]]
argv = ["local", "install", "26.9", "--json"]
exit = 1
stderr_inline = '{"error":{"code":"version_already_installed","message":"Version 26.9.1.1312 is already installed"}}'

[[rule]]
argv = ["local", "install", "nope", "--json"]
exit = 1
stderr_inline = '{"error":{"code":"invalid_version","message":"Invalid version: nope"}}'
"#;
    let sc = Scenario::parse(SCENARIO, &fixtures_dir()).unwrap();
    let fake = Arc::new(FakeChctl::new(sc, VecSink::new()));
    let mut s = AppState::default();
    crate::services::start_inline(&mut s, fake);
    open_page(&mut s);
    settle(&mut s);
    jobs::install(&mut s, "26.9", false, false);
    s.versions.exact = rune::TextEdit::new("nope");
    page::install_exact(&mut s);
    scenes::run_jobs(&mut s, 0.0);
    assert!(s.versions.tracked.is_empty());
    assert_eq!(
        s.versions.exact_error.as_deref(),
        Some("Invalid version: nope")
    );
    assert_eq!(s.toasts.len(), 1, "only the info toast");
}

#[test]
fn the_available_list_shows_whole_rows() {
    let (rt, _) = runtime("versions-basic", &[]);
    let rect = |key: &str| rt.presented(key).unwrap_or_else(|| panic!("no {key}")).0;
    let panel = rect("versions/available-panel");
    let first = rect(&page::available_row_id("26.10"));
    // The panel's 12 pt padding ends the list's viewport.
    let shown = panel[1] + panel[3] - 12.0 - first[1];
    let rows = shown / first[3];
    assert!(
        (rows - rows.round()).abs() < 0.05,
        "{rows:.2} rows of {} pt in {shown} pt",
        first[3]
    );
}

/// FU-18 19: `versions-install-ok` runs the install to its end: 26.10 installed, the toast, and
/// one more build.
#[test]
fn the_install_ok_scene_shows_the_finished_install() {
    let mut before = AppState::default();
    super::scenes::populated(&mut before);
    let mut s = AppState::default();
    super::scenes::install_ok(&mut s);
    let n = |s: &AppState| {
        s.versions
            .installed
            .data
            .as_ref()
            .map_or(0, |l| l.versions.len())
    };
    assert_eq!(n(&s), n(&before) + 1, "the build count updates");
    let env = rune::Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.poll = Some(crate::shell::poll);
    for _ in 0..20 {
        rt.frame(DT);
    }
    assert!(rt.find("versions/installed/26.10.1.1023").is_some());
    assert!(rt.find("versions/available/26.10/spinner").is_none());
    let toast = text_of(&rt, "toast/job-1").unwrap_or_default();
    assert!(toast.starts_with("Installed 26.10"), "{toast}");
}
