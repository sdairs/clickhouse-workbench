#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::cell::RefCell;

use rune::{Env, Runtime};
use wb_chctl::fake::{Scenario, scenarios_dir};
use wb_core::TargetId;

use super::*;

thread_local! {
    /// What each frame's root `poll` returned.
    static POLLS: RefCell<Vec<(f64, bool)>> = const { RefCell::new(Vec::new()) };
}

fn recording_poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    let changed = crate::shell::poll(s, now, tx);
    POLLS.with(|p| p.borrow_mut().push((now, changed)));
    changed
}

fn demo_state() -> (AppState, Arc<FakeChctl>) {
    let sc = Scenario::load(&scenarios_dir().join("m0-demo.toml")).expect("scenario");
    let mut s = AppState::default();
    let fake = Arc::new(FakeChctl::new(sc, sink(&s)));
    start_inline(&mut s, fake.clone());
    crate::features::projects::fixture(&mut s, "/home/user/acme");
    (s, fake)
}

fn count(f: &FakeChctl, argv: &[&str]) -> usize {
    f.calls().iter().filter(|c| c.args == argv).count()
}

#[test]
fn six_virtual_seconds_on_m0_demo() {
    POLLS.with(|p| p.borrow_mut().clear());
    let (s, fake) = demo_state();
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.poll = Some(recording_poll);
    for _ in 0..360 {
        rt.frame(1.0 / 60.0);
    }
    let polls = POLLS.with(|p| p.borrow().clone());
    let last = polls.last().map_or(0.0, |p| p.0);
    assert!(last >= 5.9, "covered {last} s");

    assert_eq!(count(&fake, &["local", "clickhouse", "list", "--json"]), 2);
    assert_eq!(count(&fake, &["local", "postgres", "list", "--json"]), 2);
    let calls = fake.calls();
    assert!(
        !calls
            .iter()
            .any(|c| c.args.starts_with(&["local".into(), "status".into()])),
        "{calls:?}"
    );
    assert!(fake.unmatched().is_empty(), "{:?}", fake.unmatched());

    // The first frame lands everything; later frames (the 5 s refresh included) bring nothing new.
    assert!(polls[0].1, "first poll lands the inventory");
    let noisy: Vec<_> = polls[1..].iter().filter(|p| p.1).collect();
    assert!(
        noisy.is_empty(),
        "poll returned true without new data: {noisy:?}"
    );

    let st = &rt.state;
    assert_eq!(st.inventory.store.len(), 6);
    let dev = TargetId::LocalClickHouse {
        project: "/home/user/acme".into(),
        name: "dev".into(),
    };
    assert_eq!(
        st.inventory.store.get(&dev).unwrap().status,
        Status::Stopped
    );
    let tree = rt.elements();
    let status = tree
        .iter()
        .find(|e| e.key.as_deref() == Some("services/status"))
        .expect("status element");
    assert_eq!(
        status.label.as_deref(),
        Some("Inventory: 6 targets, 3 running · Cloud: Acme Example")
    );
}

#[test]
fn hidden_window_runs_nothing() {
    let (mut s, fake) = demo_state();
    s.inventory
        .scheduler
        .set_visibility(Visibility::Hidden, 0.0);
    let d = s.services.driver.as_deref_mut().unwrap();
    for i in 0..600 {
        assert!(!s.inventory.tick(f64::from(i), d));
    }
    assert!(fake.calls().is_empty());
    s.inventory
        .scheduler
        .set_visibility(Visibility::Focused, 600.0);
    let d = s.services.driver.as_deref_mut().unwrap();
    assert!(s.inventory.tick(600.0, d));
    assert!(!fake.calls().is_empty());
}

#[test]
fn prime_lands_the_scenario_before_the_first_frame() {
    let mut s = AppState::default();
    prime(&mut s, "m0-demo.toml", "/home/user/acme").expect("prime");
    assert_eq!(s.inventory.store.len(), 6);
    assert!(s.services.started);
    assert!(summary(&s).contains("Acme Example"));
}

#[test]
fn summary_says_when_cloud_needs_auth() {
    let mut s = AppState::default();
    prime(&mut s, "errors.toml", "/home/user/acme").expect("prime");
    assert_eq!(
        summary(&s),
        "Inventory: 0 targets, 0 running · Cloud auth needed"
    );
}

/// FU-15: a scene's command records carry the scene clock, not the render's wall clock. The
/// `local-start-port-in-use` scene is built twice, the wall clock moving on in between: the
/// start record's `started_at` and Recent activity's time are the same both times, and are
/// the scene clock's.
#[test]
fn scene_records_use_the_scene_clock() {
    let Clock::Fixed(at) = scene_clock() else {
        panic!("the scene clock is fixed");
    };
    let hm = wb_core::command_log::utc_hms(at)[..5].to_owned();
    let run = || {
        let mut s = AppState::default();
        s.env_tags.use_store(None);
        crate::features::local_lifecycle::scenes::port_in_use(&mut s);
        let env = Env {
            system_dark: true,
            scale: 1.0,
        };
        let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
        rt.poll = Some(crate::shell::poll);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        let start = rt
            .state
            .commandlog
            .log
            .records()
            .into_iter()
            .find(|r| r.mutating && r.args.iter().any(|a| a == "start"))
            .expect("the start record");
        let row = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("fleet/activity/0"))
            .and_then(|e| e.label)
            .expect("a Recent activity row");
        (start.started_at, row)
    };
    let first = run();
    std::thread::sleep(Duration::from_millis(1100));
    let second = run();
    assert_eq!(first, second, "identical across runs");
    assert_eq!(first.0, at, "the record's time is the scene clock");
    assert!(first.1.starts_with(&hm), "{:?} shows {hm}", first.1);
}
