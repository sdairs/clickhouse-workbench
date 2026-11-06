//! `--tree` assertions on the results grid's scenes (WB-026), through the built `chwb` binary.
//! The `rune::Runtime` tests (paging, copy, re-sort, the cell cursor and expand) live beside the
//! feature in `src/features/results/tests.rs`.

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
fn multi_has_three_entries_and_the_error_opens_on_messages() {
    let rows = all("results-multi");
    let mut entries = keys_with(&rows, "results/entry/");
    entries.sort();
    assert_eq!(
        entries,
        ["results/entry/0", "results/entry/1", "results/entry/2"]
    );
    assert!(
        keyed(&rows, "results/messages").is_some(),
        "entry 3 opens on Messages"
    );
    assert!(keyed(&rows, "results/pane/messages").is_some());
    let code = keyed(&rows, "results/messages/code").unwrap_or_else(|| panic!("no code"));
    assert!(
        code["text"].as_str().is_some_and(|t| t.contains("60")),
        "{code}"
    );
}

#[test]
fn capped_shows_the_notice_with_the_row_count() {
    let rows = all("results-capped");
    assert!(keyed(&rows, "results/cap-notice").is_some());
    let t = keyed(&rows, "results/cap-notice/text").unwrap_or_else(|| panic!("no text"));
    assert!(
        t["text"].as_str().is_some_and(|t| t.contains("100 000")),
        "{t}"
    );
    assert!(keyed(&rows, "results/grid").is_some());
}

#[test]
fn the_other_scenes_show_their_state() {
    let types = all("results-types");
    assert!(keyed(&types, "results/grid").is_some());
    assert!(types.iter().any(|e| e["role"] == "grid"));
    assert!(keyed(&all("results-empty"), "results/empty-rows").is_some());
    assert!(keyed(&all("results-raw"), "results/raw").is_some());
    assert!(keyed(&all("results-expand"), "results/expand").is_some());
    assert!(keyed(&all("results-loading"), "results/loading").is_some());
    let big = all("results-100k");
    assert!(
        keyed(&big, "results/cell/50000-0").is_some(),
        "the 100k scene is scrolled to row 50 000"
    );
    assert!(
        keyed(&big, "results/cell/0-0").is_none(),
        "only rows near the viewport are built"
    );
}
