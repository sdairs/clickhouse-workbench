#![allow(clippy::expect_used, clippy::unwrap_used)]
//! `rune::Runtime` tests of the jobs feature on `m0-demo.toml` with the inline driver.

use std::cell::RefCell;
use std::sync::Arc;

use rune::{Env, Runtime};
use wb_chctl::fake::{Scenario, scenarios_dir};
use wb_chctl::{FakeChctl, VecSink};

use super::*;
use crate::services;

const DT: f64 = 1.0 / 60.0;

thread_local! {
    /// Each frame's time and what the root `poll` returned.
    static POLLS: RefCell<Vec<(f64, bool)>> = const { RefCell::new(Vec::new()) };
}

fn recording_poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    let changed = crate::shell::poll(s, now, tx);
    POLLS.with(|p| p.borrow_mut().push((now, changed)));
    changed
}

fn demo_runtime() -> (Runtime<AppState>, Arc<FakeChctl>) {
    POLLS.with(|p| p.borrow_mut().clear());
    let sc = Scenario::load(&scenarios_dir().join("m0-demo.toml")).expect("scenario");
    let fake = Arc::new(FakeChctl::new(sc, VecSink::new()));
    let mut s = AppState::default();
    services::start_inline(&mut s, fake.clone());
    crate::features::projects::fixture(&mut s, "/home/user/acme");
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(recording_poll);
    rt.frame(0.0);
    (rt, fake)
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

fn click(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
}

fn frames_until(rt: &mut Runtime<AppState>, t: f64) {
    while POLLS.with(|p| p.borrow().last().map_or(0.0, |x| x.0)) < t {
        rt.frame(DT);
    }
}

#[test]
fn demo_job_shows_the_indicator_then_a_toast_that_dismisses_itself() {
    let (mut rt, fake) = demo_runtime();
    assert!(
        text_of(&rt, "jobs/indicator").is_none(),
        "hidden with no jobs"
    );
    rt.update(demo);
    rt.frame(DT);
    // The job started in this frame's poll.
    let started = POLLS.with(|p| p.borrow().last().map_or(0.0, |x| x.0));
    assert_eq!(
        text_of(&rt, "jobs/indicator").as_deref(),
        Some("1 job in progress")
    );
    assert_eq!(rt.state.jobs.runner.running(), 1);

    // starting ×2 → running: polls at +0, +2 and +5 s on the virtual clock.
    frames_until(&mut rt, started + 5.5);
    assert_eq!(rt.state.jobs.runner.running(), 0);
    assert!(text_of(&rt, "jobs/indicator").is_none());
    let toast = text_of(&rt, "toast/job-1").expect("a success toast");
    assert_eq!(toast, "Start events done");
    let calls: Vec<Vec<String>> = fake.calls().into_iter().map(|c| c.args).collect();
    let starts = calls
        .iter()
        .filter(|a| a[..3] == ["cloud", "service", "start"]);
    assert_eq!(starts.count(), 1);
    let gets = calls
        .iter()
        .filter(|a| a[..3] == ["cloud", "service", "get"]);
    assert_eq!(gets.count(), 3);

    // Gone 6 s after it showed.
    frames_until(&mut rt, started + 10.5);
    assert!(text_of(&rt, "toast/job-1").is_some(), "still up before 6 s");
    frames_until(&mut rt, started + 11.5);
    assert!(text_of(&rt, "toast/job-1").is_none(), "dismissed after 6 s");

    // `poll` was true only around the job's own moments: the start, each poll, the end and
    // the toast's expiry. Every other frame (the inventory's unchanged refreshes) was false.
    let moments = [0.0, 2.0, 5.0, 11.0].map(|m| started + m);
    let noisy: Vec<f64> = POLLS.with(|p| {
        p.borrow()
            .iter()
            .filter(|(t, changed)| {
                *changed && *t > started && !moments.iter().any(|m| (t - m).abs() < 3.5 * DT)
            })
            .map(|(t, _)| *t)
            .collect()
    });
    assert!(noisy.is_empty(), "poll returned true at {noisy:?}");
    let quiet = POLLS.with(|p| {
        p.borrow()
            .iter()
            .filter(|(t, _)| *t > started + 0.2 && *t < started + 1.8)
            .all(|(_, c)| !c)
    });
    assert!(quiet, "poll is false between polls");
}

#[test]
fn demo_is_disabled_off_a_fake_and_the_indicator_opens_jobs() {
    let s = AppState::default();
    assert!(demo_enabled(&s).is_err());
    let (mut rt, _) = demo_runtime();
    assert!(demo_enabled(&rt.state).is_ok());
    rt.update(demo);
    rt.frame(DT);
    assert!(!rt.state.shell.dock.open);
    click(&mut rt, "jobs/indicator");
    rt.frame(DT);
    assert!(rt.state.shell.dock.open);
    assert_eq!(rt.state.shell.dock.active.as_deref(), Some(DOCK_ID));
    assert!(rt.find("jobs/row/1").is_some());
    assert!(rt.find("jobs/row/1/cancel").is_some());

    // Cancel during polling: Cancelled, and the badge goes.
    frames_until(&mut rt, 1.0);
    click(&mut rt, "jobs/row/1/cancel");
    rt.frame(DT);
    assert_eq!(
        rt.state.jobs.runner.job(JobId(1)).unwrap().state,
        JobState::Cancelled
    );
    assert!(rt.find("jobs/row/1/cancel").is_none());
}

#[test]
fn toasts_fold_into_more_and_close() {
    let mut t = Toasts::default();
    for i in 0..5 {
        t.push(ToastSpec {
            key: format!("k{i}"),
            title: format!("t{i}"),
            body: None,
            kind: if i % 2 == 0 {
                ToastKind::Failure
            } else {
                ToastKind::Success
            },
            action: None,
        });
    }
    t.poll(10.0);
    assert_eq!(t.next_deadline(), Some(16.0));
    t.poll(16.0);
    assert_eq!(t.len(), 3, "the two successes went; failures stay");
    t.close("k0");
    assert_eq!(t.len(), 2);
    assert_eq!(indicator::label(1), "1 job");
    assert_eq!(indicator::label(3), "3 jobs");
    assert_eq!(elapsed(65.0), "1m 05s");
}

#[test]
fn actions_are_sorted_and_enabled_as_documented() {
    let actions = [&CANCEL_SELECTED, &DEMO, &RECHECK, &SHOW];
    let ids: Vec<&str> = actions.iter().map(|a| a.id).collect();
    assert_eq!(
        ids,
        [
            "jobs.cancel-selected",
            "jobs.demo",
            "jobs.recheck",
            "jobs.show"
        ]
    );
    for a in actions {
        assert!(
            crate::action::find(a.id).is_some_and(|r| std::ptr::eq(r, a)),
            "{} is not registered",
            a.id
        );
    }
    let s = AppState::default();
    let enabled: Vec<bool> = actions.iter().map(|a| (a.enabled)(&s).is_ok()).collect();
    assert_eq!(enabled, [false, false, false, true]);
}

fn scene_runtime(name: &str) -> Runtime<AppState> {
    let (_, scene) = crate::scenes::SCENES
        .iter()
        .find(|(n, _)| *n == name)
        .unwrap_or_else(|| panic!("the {name} scene"));
    let mut s = AppState::default();
    scene(&mut s);
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    for _ in 0..90 {
        rt.frame(DT);
    }
    rt
}

fn overlaps(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[0] + b[2] - 0.5
        && b[0] < a[0] + a[2] - 0.5
        && a[1] < b[1] + b[3] - 0.5
        && b[1] < a[1] + a[3] - 0.5
}

/// FU-19 item 15: at 1280×800, in every scene that showed a toast over what it reports on, the
/// stack sits in the main column above the dock: it covers no button (dock rows' copy, close and
/// reveal, the inspector's cards) and nothing of the inspector; nor, in the migration tab, its
/// results hint and status line, nor any text of the restarted service's page.
#[test]
fn toasts_never_cover_a_button_or_the_inspector() {
    for name in [
        "bridge-action-toast",
        "cloud-job-unknown",
        "cloud-pg-restart-done",
        "export-done-toast",
        "export-failed",
        "jobs-toasts",
        "migration-query-tab",
        "migration-query-tab-prod",
    ] {
        let rt = scene_runtime(name);
        let els = rt.elements();
        let region = els
            .iter()
            .find(|e| e.key.as_deref() == Some("toast-region") && !e.exiting)
            .unwrap_or_else(|| panic!("{name}: no toast"));
        let (rpath, r) = (region.path.clone(), region.rect);
        assert!(r[2] > 0.0 && r[3] > 0.0, "{name}: {r:?}");
        for e in els.iter().filter(|e| {
            e.role == "button"
                && !e.exiting
                && e.opacity > 0.0
                && e.rect[2] > 0.0
                && !e.path.starts_with(&rpath)
        }) {
            assert!(
                !overlaps(r, e.rect),
                "{name}: the toast {r:?} covers button {:?} {:?} at {:?}",
                e.key,
                e.label,
                e.rect
            );
        }
        let s = &rt.state.shell;
        if s.inspector.is_open() {
            assert!(
                r[0] + r[2] <= 1280.0 - s.inspector.width() + 0.5,
                "{name}: over the inspector"
            );
        }
        let dock_top =
            800.0 - crate::shell::STATUS_BAR_HEIGHT - if s.dock.open { s.dock.height } else { 0.0 };
        assert!(r[1] + r[3] <= dock_top + 0.5, "{name}: over the dock");
        // The text these scenes named as cut: the query tab's results hint and editor status
        // line, and every text of the restarted service's page.
        let named: &[&str] = match name {
            "migration-query-tab" | "migration-query-tab-prod" => {
                &["results/empty", "query/status-text"]
            }
            _ => &[],
        };
        for key in named {
            let (t, _) = rt
                .presented(key)
                .unwrap_or_else(|| panic!("{name}: no {key}"));
            assert!(
                !overlaps(r, t),
                "{name}: the toast {r:?} covers {key} at {t:?}"
            );
        }
        if name == "cloud-pg-restart-done" {
            for e in els.iter().filter(|e| {
                e.role == "text"
                    && !e.exiting
                    && e.opacity > 0.0
                    && e.rect[2] > 0.0
                    && !e.path.starts_with(&rpath)
            }) {
                assert!(
                    !overlaps(r, e.rect),
                    "{name}: the toast {r:?} covers text {:?} at {:?}",
                    e.text,
                    e.rect
                );
            }
        }
    }
}
