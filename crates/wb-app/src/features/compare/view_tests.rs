//! `rune::Runtime` tests of the Compare header and inspector on the scenes (FU-10): the inspector
//! shows the selected object (item 20), "Compare again" waits for an idle side to wake (item 18),
//! and the right database picker stays off until a right target is chosen (item 19).

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design

use rune::{Env, Runtime};

use super::{AWAKING, Side, SideState, scenes};
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

fn runtime(scene: fn(&mut AppState)) -> Runtime<AppState> {
    let mut s = AppState::default();
    scene(&mut s);
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1600.0, 1000.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    frames(&mut rt, 20);
    rt
}

fn frames(rt: &mut Runtime<AppState>, n: usize) {
    rt.invalidate();
    for _ in 0..n {
        rt.frame(DT);
    }
}

fn click(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.frame(DT);
    rt.pointer_up(x, y);
    frames(rt, 10);
}

fn text_of(rt: &Runtime<AppState>, key: &str) -> Option<String> {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
        .and_then(|e| e.text.or(e.label))
}

#[test]
fn the_inspector_shows_the_selected_object() {
    let mut rt = runtime(scenes::local_vs_cloud);
    assert!(
        rt.find("shell/inspector/empty").is_none(),
        "not 'Nothing selected'"
    );
    assert!(rt.find("inspector/compare").is_some());
    assert_eq!(
        text_of(&rt, "shell/inspector/title").as_deref(),
        Some("events")
    );
    assert!(rt.find("inspector/compare/left").is_some());
    assert!(rt.find("inspector/compare/right").is_some());
    assert!(rt.find("inspector/compare/sql/left").is_some());

    // Another summary row fills it with that object.
    click(&mut rt, "compare/summary/row/geo");
    assert_eq!(
        text_of(&rt, "shell/inspector/title").as_deref(),
        Some("geo")
    );
}

#[test]
fn compare_again_waits_until_both_sides_are_awake() {
    let mut rt = runtime(scenes::wake);
    let run_id = rt.state.compare.run.as_ref().unwrap().run_id;
    assert!(super::waiting_for_wake(&rt.state));
    assert_eq!(
        text_of(&rt, "compare/run").as_deref(),
        Some("Compare again")
    );
    // Disabled: a press starts nothing, and the idle side still waits.
    click(&mut rt, "compare/run");
    let r = rt.state.compare.run.as_ref().unwrap();
    assert_eq!(r.run_id, run_id, "no new run");
    assert_eq!(r.sides[Side::Right.i()], SideState::NeedsWake);
    // One Wake button, in the page's message.
    assert!(rt.find("compare/side/right/wake").is_some());
    assert_eq!(
        text_of(&rt, "compare/side/right/wake").as_deref(),
        Some("Wake")
    );

    // While it is awaking, still disabled.
    rt.state.compare.run.as_mut().unwrap().sides[Side::Right.i()] = SideState::Loading {
        step: 0,
        what: AWAKING,
    };
    frames(&mut rt, 5);
    assert!(super::waiting_for_wake(&rt.state));
    click(&mut rt, "compare/run");
    assert_eq!(rt.state.compare.run.as_ref().unwrap().run_id, run_id);

    // Awake: the side has loaded, so Compare again is on.
    let r = scenes::find(&rt.state, "staging-eu").unwrap();
    super::land_side(
        &mut rt.state,
        Side::Right,
        Ok(scenes::seed("cloud-seed.json", r)),
    );
    frames(&mut rt, 5);
    assert!(!super::waiting_for_wake(&rt.state));
}

#[test]
fn the_right_database_picker_waits_for_a_right_target() {
    let mut rt = runtime(scenes::pairs);
    assert!(rt.state.compare.draft.right.is_none());
    let right_db = rune::path_segment("compare/right-db");
    let right_db: &str = &right_db;
    let dash = rt
        .elements()
        .into_iter()
        .any(|e| e.path.contains(right_db) && e.text.as_deref() == Some("—"));
    assert!(dash, "the right picker reads —");
    click(&mut rt, "compare/right-db/box");
    assert_eq!(rt.state.compare.db_open, None, "disabled: it doesn't open");
    // The left one, with its target chosen, is on.
    let left_db = rune::path_segment("compare/left-db");
    let left_db: &str = &left_db;
    let on = rt
        .elements()
        .into_iter()
        .any(|e| e.path.contains(left_db) && e.text.as_deref() == Some("default"));
    assert!(on, "the left picker shows its database");
}

#[test]
fn build_compare_staged_item_produces_rich_diff_and_button_reflects_comparison_state() {
    let rt = runtime(scenes::local_vs_cloud);
    let btn = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some("compare/send-to-agent"))
        .expect("compare/send-to-agent button");
    assert!(btn.focusable, "Send to agent is enabled once compared");

    let item = super::build_compare_staged_item(&rt.state).expect("staged compare diff");
    let wb_bridge::StagedItem::CompareDiff {
        ref left_target,
        ref right_target,
        ref summary,
        ref diff_text,
    } = item
    else {
        panic!("expected CompareDiff, got {item:?}");
    };
    assert!(left_target.contains("default"), "{left_target}");
    assert!(right_target.contains("prod-eu"), "{right_target}");
    assert!(summary.contains("events"), "{summary}");
    assert!(diff_text.contains("raw.events"), "{diff_text}");
    assert!(
        diff_text.contains('-') || diff_text.contains('+'),
        "expected unified diff hunks: {diff_text}"
    );
    let md = wb_bridge::staged_context::render_markdown(&item);
    assert!(md.contains("# Schema Comparison Diff"), "{md}");
    assert!(md.contains("raw.events"), "{md}");

    // When one side failed, no comparison exists and the button is disabled.
    let rt_err = runtime(scenes::one_side_error);
    assert!(super::build_compare_staged_item(&rt_err.state).is_none());
    let btn_err = rt_err
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some("compare/send-to-agent"))
        .expect("compare/send-to-agent button when error");
    assert!(!btn_err.focusable, "Send to agent is disabled on error");
}
