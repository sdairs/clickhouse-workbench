//! FU-19's Lineage checks at the 1280×800 snapshot size: one unique header per layout column
//! (item 10), the database chips' overflow and no card above the canvas in `lineage-large`, the
//! metrics inspector's "Details ▾" and collapsed Query, and rows per refresh in words (item 14),
//! and the ClickPipes chip worded for its cause (items 2, 4).

#![allow(clippy::expect_used, clippy::unwrap_used)]

use rune::{Env, Runtime};

use super::{metrics_scenes, metrics_view, scenes};
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

fn runtime(scene: fn(&mut AppState)) -> Runtime<AppState> {
    let mut s = AppState::default();
    scene(&mut s);
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    for _ in 0..30 {
        rt.frame(DT);
    }
    rt
}

fn tab(rt: &Runtime<AppState>) -> &super::LineageTab {
    let id = super::active(&rt.state).expect("a lineage tab");
    rt.state.lineage.tabs.get(&id).expect("its state")
}

/// Item 10: in every named scene the header row holds one label per layout column, all unique.
#[test]
fn every_layout_column_has_one_unique_header() {
    for (name, scene) in [
        ("lineage-seed", scenes::seed as fn(&mut AppState)),
        ("lineage-selected", scenes::selected),
        ("lineage-search", scenes::search),
        ("lineage-filtered", scenes::filtered),
        ("lineage-metrics", metrics_scenes::traffic),
        ("lineage-metrics-kafka", metrics_scenes::kafka),
        ("lineage-cloud-pipes", scenes::cloud_pipes),
        ("lineage-cloud-pipes-signin", scenes::cloud_pipes_signin),
    ] {
        let rt = runtime(scene);
        let sh = tab(&rt).shown.clone().expect("shown");
        let columns = (0..sh.layout.ranks.len())
            .filter(|r| sh.layout.nodes.iter().any(|b| b.rank == *r))
            .count();
        let labels: Vec<String> = rt
            .elements()
            .iter()
            .filter(|e| {
                e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("lineage/header/"))
            })
            .filter_map(|e| e.text.clone())
            .collect();
        assert_eq!(labels.len(), columns, "{name}: {labels:?}");
        let mut unique = labels.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), labels.len(), "{name}: {labels:?}");
    }
}

/// Item 14 on `lineage-large`: the databases past the first five sit behind "+N more", and no card
/// starts above the canvas (none is drawn under the toolbar).
#[test]
fn the_large_graph_overflows_its_databases_and_keeps_cards_inside_the_canvas() {
    let rt = runtime(scenes::large);
    let more = rt
        .elements()
        .iter()
        .find(|e| e.key.as_deref() == Some("lineage/db/more/box") && !e.exiting)
        .map(|e| e.label.clone().unwrap_or_default());
    assert!(more.is_some(), "the More chip");
    let (canvas, _) = rt.presented("lineage/canvas").expect("the canvas");
    let cards: Vec<[f32; 4]> = rt
        .elements()
        .iter()
        .filter(|e| {
            !e.exiting
                && e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("lineage/node/") && k.matches('/').count() == 2)
        })
        .map(|e| e.visible)
        .filter(|v| v[2] > 0.0 && v[3] > 0.0)
        .collect();
    assert!(!cards.is_empty());
    // What is drawn of every card starts inside the canvas, never under the toolbar strip.
    for v in cards {
        assert!(v[1] >= canvas[1] - 0.5, "{v:?} drawn above {canvas:?}");
    }
}

/// Item 14 on `lineage-metrics-errors`: Details is the shared "Details ▾" toggle and Query a
/// collapsed SQL block; on `lineage-metrics`, rows per refresh read "rows/refresh" on one line.
#[test]
fn the_metrics_inspector_uses_disclosure_toggles_and_refresh_chips_say_rows() {
    let rt = runtime(metrics_scenes::errors);
    let label_of = |key: &str| {
        rt.elements()
            .iter()
            .find(|e| e.key.as_deref() == Some(key))
            .and_then(|e| e.label.clone().or(e.text.clone()))
    };
    assert_eq!(
        label_of("inspector/lineage/edge/exception/details-toggle").as_deref(),
        Some("Details ▾")
    );
    assert_eq!(
        label_of("inspector/lineage/edge/query/toggle").as_deref(),
        Some("Query ▾")
    );
    assert!(
        rt.find("inspector/lineage/edge/query/copy").is_none(),
        "collapsed"
    );
    let rt = runtime(metrics_scenes::traffic);
    let chips: Vec<String> = rt
        .elements()
        .iter()
        .filter(|e| {
            e.key
                .as_deref()
                .is_some_and(|k| k.starts_with("lineage/edge-label/"))
        })
        .filter_map(|e| e.label.clone())
        .collect();
    assert!(
        chips.iter().any(|c| c.contains("rows/refresh")),
        "{chips:?}"
    );
    assert!(
        !chips
            .iter()
            .any(|c| c.contains(" /refresh") || c.starts_with("2/"))
    );
    let (_, stacked) = metrics_view::chip_fit("0 refreshes", Some("1 err"), 1.0, 60.0);
    assert!(!stacked);
}

/// Items 2 and 4 on `lineage-cloud-pipes-signin` (OAuth): one neutral chip saying what's needed.
#[test]
fn the_pipes_chip_names_its_cause() {
    let rt = runtime(scenes::cloud_pipes_signin);
    let chip = rt
        .elements()
        .iter()
        .find(|e| e.key.as_deref() == Some("lineage/warning/0"))
        .cloned()
        .expect("the warning chip");
    assert_eq!(chip.label.as_deref(), Some("ClickPipes need an API key"));
    assert_eq!(
        chip.fill,
        crate::theme::kit().c.layer_02,
        "neutral, not amber"
    );
}
