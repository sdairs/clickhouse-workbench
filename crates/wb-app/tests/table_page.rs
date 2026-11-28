//! `--tree` assertions on the Table page's scenes (WB-033), through the built `chwb` binary. The
//! `rune::Runtime` tests of filters, paging, server-side sort and ⌘E live beside the feature
//! (`src/features/table/tests.rs`), the SQL goldens in `src/features/table/sql_tests.rs`.

mod common;

use std::process::Command;

fn tree(scene: &str) -> serde_json::Value {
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
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("parse tree: {e}"))
}

fn rows(v: &serde_json::Value, out: &mut Vec<serde_json::Value>) {
    match v {
        serde_json::Value::Object(m) => {
            if m.contains_key("path") && m.contains_key("role") {
                out.push(v.clone());
            }
            m.values().for_each(|c| rows(c, out));
        }
        serde_json::Value::Array(a) => a.iter().for_each(|c| rows(c, out)),
        _ => {}
    }
}

fn all(scene: &str) -> Vec<serde_json::Value> {
    let mut out = Vec::new();
    rows(&tree(scene), &mut out);
    out
}

fn at<'a>(rows: &'a [serde_json::Value], suffix: &str) -> Option<&'a serde_json::Value> {
    let tail = format!("/{suffix}");
    rows.iter().find(|e| {
        e["path"].as_str().is_some_and(|p| {
            let d = common::decode_path(p);
            d.ends_with(&tail) || d == suffix
        })
    })
}

/// Whether some element's decoded path ends with `/<suffix>`.
fn has(rows: &[serde_json::Value], suffix: &str) -> bool {
    at(rows, suffix).is_some()
}

fn text_at(rows: &[serde_json::Value], suffix: &str) -> Option<String> {
    at(rows, suffix).and_then(|e| e["text"].as_str().map(str::to_owned))
}

#[test]
fn a_kafka_table_is_not_read() {
    let rows = all("table-kafka");
    assert!(has(&rows, "table/data/disabled"), "no disabled state");
    assert!(!has(&rows, "results/grid"), "a grid on a stream engine");
    assert!(has(&rows, "table/header"), "no header");
}

#[test]
fn the_parts_scene_lists_merges_above_the_parts() {
    let rows = all("table-parts");
    assert!(has(&rows, "table/merges"), "no merges row");
    assert!(has(&rows, "table/merges/merge/1"), "two merges");
    assert!(has(&rows, "table/merges/mutation/0"), "the mutation");
    assert!(has(&rows, "table/parts/grid"), "no parts grid");
    assert!(
        has(&rows, "table/header/merges"),
        "the header's merges link"
    );
}

#[test]
fn the_data_scenes_show_the_grid_the_range_and_the_sql() {
    let rows = all("table-data");
    assert!(has(&rows, "results/grid"), "no grid");
    assert_eq!(
        text_at(&rows, "table/data/page").as_deref(),
        Some("rows 1–200 of 4 800")
    );
    assert!(
        text_at(&rows, "table/data/sql/text")
            .is_some_and(|t| t.ends_with("ORDER BY kind, user_id, ts LIMIT 200 OFFSET 0")),
        "the generated SQL"
    );
    let rows = all("table-data-filtered");
    assert!(has(&rows, "table/data/filter/0"), "the chip");
    assert_eq!(
        text_at(&rows, "table/data/page").as_deref(),
        Some("rows 201–400 of 1 600")
    );
    let rows = all("table-view");
    assert!(has(&rows, "table/data/banner"), "the view banner");
}

#[test]
fn the_other_states_have_their_keys() {
    assert!(has(&all("table-gone"), "table/gone"));
    assert!(has(&all("table-loading"), "table/loading"));
    assert!(has(&all("table-error"), "table/retry"));
    assert!(has(&all("table-columns"), "table/columns"));
    assert!(has(&all("table-ddl"), "table/ddl"));
    assert!(has(&all("table-parts-grouped"), "table/parts/group"));
}
