//! `--tree` assertions on the Chart pane's scenes (WB-032), through the built `chwb` binary. The
//! `rune::Runtime` tests (hover, kind, legend) live beside the feature in
//! `src/features/chart/tests.rs`.

use std::process::Command;

fn all(scene: &str) -> Vec<serde_json::Value> {
    let out = std::env::temp_dir().join(format!("chwb-{scene}-tree-{}.json", std::process::id()));
    let run = Command::new(env!("CARGO_BIN_EXE_chwb"))
        .args(["--scene", scene, "--theme", "dark", "--size", "1280x800"])
        .arg("--tree")
        .arg(&out)
        .output()
        .unwrap_or_else(|e| panic!("spawn chwb: {e}"));
    assert!(run.status.success(), "chwb --tree failed: {run:?}");
    let text = std::fs::read_to_string(&out).unwrap_or_else(|e| panic!("read tree: {e}"));
    let _ = std::fs::remove_file(&out);
    let v: serde_json::Value =
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("parse tree: {e}"));
    let mut rows = Vec::new();
    collect(&v, &mut rows);
    rows
}

fn collect(v: &serde_json::Value, out: &mut Vec<serde_json::Value>) {
    match v {
        serde_json::Value::Object(m) => {
            if m.contains_key("path") && m.contains_key("role") {
                out.push(v.clone());
            }
            m.values().for_each(|c| collect(c, out));
        }
        serde_json::Value::Array(a) => a.iter().for_each(|c| collect(c, out)),
        _ => {}
    }
}

fn keyed<'a>(rows: &'a [serde_json::Value], key: &str) -> Option<&'a serde_json::Value> {
    rows.iter().find(|e| e["key"].as_str() == Some(key))
}

fn keys_with(rows: &[serde_json::Value], prefix: &str) -> Vec<String> {
    rows.iter()
        .filter_map(|e| e["key"].as_str())
        .filter(|k| k.starts_with(prefix))
        .map(str::to_owned)
        .collect()
}

#[test]
fn every_chart_scene_draws_a_plot_with_labels_and_a_legend() {
    for scene in [
        "chart-time-line",
        "chart-category-bar",
        "chart-area-multi",
        "chart-long-format",
        "chart-gaps",
    ] {
        let rows = all(scene);
        for k in [
            "chart/pane",
            "chart/kind",
            "chart/plot",
            "chart/canvas",
            "chart/legend/0",
        ] {
            assert!(keyed(&rows, k).is_some(), "{scene}: no {k}");
        }
        assert!(
            !keys_with(&rows, "chart/x-tick/").is_empty(),
            "{scene}: no X labels"
        );
        assert!(
            !keys_with(&rows, "chart/y-tick/").is_empty(),
            "{scene}: no Y labels"
        );
    }
}

#[test]
fn series_counts_follow_the_data() {
    let legend = |scene: &str| keys_with(&all(scene), "chart/legend/").len();
    assert_eq!(legend("chart-category-bar"), 2);
    assert_eq!(legend("chart-area-multi"), 3);
    assert_eq!(legend("chart-long-format"), 4);
}

#[test]
fn hover_opens_the_card_and_none_shows_the_empty_state() {
    let rows = all("chart-hover");
    assert!(keyed(&rows, "chart/card").is_some());
    assert_eq!(
        keyed(&rows, "chart/card/x").and_then(|e| e["text"].as_str()),
        Some("2026-11-06 06:00:00")
    );
    let rows = all("chart-none");
    assert!(keyed(&rows, "chart/none").is_some());
    assert!(keyed(&rows, "chart/plot").is_none());
}
