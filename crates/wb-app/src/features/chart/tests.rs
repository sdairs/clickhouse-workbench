//! `rune::Runtime` tests of the Chart pane (WB-032) on its scenes: hover inside one X bucket is
//! live-only (no commit), crossing to the next bucket re-renders the card; the kind control and
//! the legend change the drawing; Esc hides the card.

use rune::{Env, Key, KeyEvent, Mods, Runtime};

use super::{ChartKind, scenes};
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

fn runtime(scene: fn(&mut AppState)) -> Runtime<AppState> {
    let mut s = AppState::default();
    scene(&mut s);
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    for _ in 0..12 {
        rt.frame(DT);
    }
    rt
}

fn chart(rt: &Runtime<AppState>) -> &super::EntryChart {
    rt.state
        .chart
        .entries
        .values()
        .next()
        .unwrap_or_else(|| panic!("no chart state"))
}

fn drawn(rt: &Runtime<AppState>) -> &super::draw::Drawn {
    chart(rt)
        .cache
        .as_ref()
        .unwrap_or_else(|| panic!("the chart was not drawn"))
}

fn text_of(rt: &Runtime<AppState>, key: &str) -> Option<String> {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key))
        .and_then(|e| e.text)
}

fn click(rt: &mut Runtime<AppState>, k: &str) {
    let (x, y) = rt.find(k).unwrap_or_else(|| panic!("no {k}"));
    rt.pointer_move(x, y);
    rt.frame(DT);
    rt.pointer_down(x, y);
    rt.frame(DT);
    rt.pointer_up(x, y);
    rt.frame(DT);
}

#[test]
fn the_time_line_is_drawn_with_labels_and_one_series() {
    let rt = runtime(scenes::time_line);
    assert_eq!(
        chart(&rt).size,
        Some(scenes::SNAP_SIZE),
        "the scenes' preset size is the laid-out one"
    );
    let d = drawn(&rt);
    assert_eq!(d.key.spec.kind, ChartKind::Line);
    assert_eq!(d.series.len(), 1);
    assert_eq!(d.buckets.len(), 24);
    assert_eq!(d.x_title, "h (Europe/Berlin)");
    for k in [
        "chart/pane",
        "chart/plot",
        "chart/canvas",
        "chart/legend/0",
        "chart/y-tick/0",
        "chart/x-tick/0",
    ] {
        assert!(rt.find(k).is_some(), "{k}");
    }
    assert!(rt.find("chart/card").is_none(), "no card until hover");
    // Labels never overlap.
    let mut xs: Vec<[f32; 4]> = (0..d.x_ticks.len())
        .filter_map(|i| rt.presented(&format!("chart/x-tick/{i}")).map(|p| p.0))
        .collect();
    xs.sort_by(|a, b| a[0].total_cmp(&b[0]));
    assert!(
        xs.windows(2).all(|w| w[0][0] + w[0][2] <= w[1][0] + 0.5),
        "{xs:?}"
    );
}

#[test]
fn hover_within_a_bucket_is_live_only_and_the_next_bucket_updates_the_card() {
    let mut rt = runtime(scenes::time_line);
    rt.check_live_only(false);
    let plot = rt
        .presented("chart/plot")
        .unwrap_or_else(|| panic!("no plot"))
        .0;
    let d = drawn(&rt);
    let (b3, b4) = (d.bucket_px[3], d.bucket_px[4]);
    let y = plot[1] + d.rect[1] + d.rect[3] / 2.0;
    rt.pointer_move(plot[0] + b3, y);
    rt.frame(DT);
    assert_eq!(chart(&rt).hover, Some(3));
    assert_eq!(
        text_of(&rt, "chart/card/x").as_deref(),
        Some("2026-11-06 03:00:00")
    );
    assert!(rt.find("chart/crosshair").is_some());

    let (commits, live) = (rt.stats.commits, rt.live_only_events());
    let quarter = (b4 - b3) / 4.0;
    for i in 1..=4 {
        rt.pointer_move(plot[0] + b3 + quarter * i as f32 * 0.4, y);
        rt.frame(DT);
    }
    assert_eq!(chart(&rt).hover, Some(3));
    assert_eq!(
        rt.stats.commits, commits,
        "a move inside the bucket committed"
    );
    assert!(
        rt.live_only_events() > live,
        "live-only events did not rise"
    );

    rt.pointer_move(plot[0] + b4, y);
    rt.frame(DT);
    assert_eq!(chart(&rt).hover, Some(4));
    assert!(rt.stats.commits > commits, "crossing a bucket commits");
    assert_eq!(
        text_of(&rt, "chart/card/x").as_deref(),
        Some("2026-11-06 04:00:00")
    );

    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods::default(),
    });
    rt.frame(DT);
    assert_eq!(chart(&rt).hover, None, "Esc hides the card");
    assert!(rt.find("chart/card").is_none());
}

#[test]
fn the_kind_control_and_the_legend_redraw() {
    let mut rt = runtime(scenes::category_bar);
    assert_eq!(drawn(&rt).key.spec.kind, ChartKind::Bar);
    assert_eq!(drawn(&rt).series.len(), 2);
    let (x, y) = rt.find("chart/kind").unwrap_or_else(|| panic!("no kind"));
    // The third segment: Area.
    let r = rt
        .presented("chart/kind")
        .unwrap_or_else(|| panic!("kind"))
        .0;
    let ax = r[0] + r[2] * 5.0 / 6.0;
    let _ = x;
    rt.pointer_move(ax, y);
    rt.frame(DT);
    rt.pointer_down(ax, y);
    rt.frame(DT);
    rt.pointer_up(ax, y);
    for _ in 0..3 {
        rt.frame(DT);
    }
    assert_eq!(drawn(&rt).key.spec.kind, ChartKind::Area);
    click(&mut rt, "chart/legend/1");
    for _ in 0..3 {
        rt.frame(DT);
    }
    assert!(
        drawn(&rt).key.hidden.contains(&1),
        "the legend hid series 2"
    );
}

#[test]
fn the_long_format_scene_pivots_and_none_shows_the_empty_state() {
    let rt = runtime(scenes::long_format);
    assert_eq!(drawn(&rt).series.len(), 4);
    let rt = runtime(scenes::none);
    assert!(rt.find("chart/none").is_some());
    assert!(rt.find("chart/plot").is_none());
    // FU-11 item 16: the Chart sub-tab stays while its pane is active, so the switcher keeps
    // its selection.
    let t = rt
        .state
        .query
        .tabs
        .values()
        .next()
        .unwrap_or_else(|| panic!("no tab"));
    let e = t
        .results
        .active_entry()
        .unwrap_or_else(|| panic!("no entry"));
    let tabs = crate::features::results::panes::tabs(e);
    assert!(tabs.iter().any(|t| t.0 == super::PANE.id), "{tabs:?}");
    assert_eq!(e.pane_id(), super::PANE.id);
}

#[test]
fn the_hover_scene_opens_the_card_at_six() {
    let rt = runtime(scenes::hover);
    assert_eq!(
        text_of(&rt, "chart/card/x").as_deref(),
        Some("2026-11-06 06:00:00")
    );
}

/// FU-11 item 11: the hover scene marks the point and its card stays off the line.
#[test]
fn the_hover_card_marks_the_point_and_avoids_the_line() {
    let rt = runtime(scenes::hover);
    assert!(rt.find("chart/marker/0").is_some(), "no point marker");
    let d = drawn(&rt);
    let c = chart(&rt);
    let b = c.hover.unwrap_or_else(|| panic!("no hover"));
    let (_, my) = super::hover::markers(d, &c.hidden, b)[0];
    let card = rt
        .presented("chart/card")
        .unwrap_or_else(|| panic!("no card"))
        .0;
    let plot = rt
        .presented("chart/plot")
        .unwrap_or_else(|| panic!("no plot"))
        .0;
    let (top, bottom) = (card[1] - plot[1], card[1] - plot[1] + card[3]);
    assert!(
        my < top || my > bottom,
        "card {top}..{bottom} covers the point at {my}"
    );
}
