//! `--tree` assertions on the completion popup's scenes (WB-030), through the built `chwb`
//! binary. The `rune::Runtime` tests of typing, keys and focus live beside the feature
//! (`src/features/completion/tests.rs`).

mod common;

use std::process::Command;

fn tree(scene: &str) -> Vec<serde_json::Value> {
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
    let mut found = Vec::new();
    walk(&v, &mut found);
    found
}

fn walk(v: &serde_json::Value, out: &mut Vec<serde_json::Value>) {
    match v {
        serde_json::Value::Object(m) => {
            if m.contains_key("path") && m.contains_key("role") {
                out.push(v.clone());
            }
            m.values().for_each(|c| walk(c, out));
        }
        serde_json::Value::Array(a) => a.iter().for_each(|c| walk(c, out)),
        _ => {}
    }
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

fn rect(e: &serde_json::Value) -> [f64; 4] {
    let r = e["rect"].as_array().cloned().unwrap_or_default();
    std::array::from_fn(|i| r.get(i).and_then(serde_json::Value::as_f64).unwrap_or(0.0))
}

#[test]
fn the_from_scene_lists_tables_first_below_the_caret_line() {
    let rows = tree("completion-from");
    let first = at(&rows, "completion/popup-option-0").unwrap_or_else(|| panic!("no item 0"));
    assert_eq!(first["role"], "option");
    assert_eq!(first["label"].as_str(), Some("events"));
    let popup = at(&rows, "completion/popup-content").unwrap_or_else(|| panic!("no popup"));
    let caret = at(&rows, "completion/caret").unwrap_or_else(|| panic!("no caret marker"));
    let (p, c) = (rect(popup), rect(caret));
    assert!(
        p[1] >= c[1] + c[3] || p[1] + p[3] <= c[1],
        "the popup covers the caret line: {p:?} {c:?}"
    );
}

#[test]
fn the_functions_scene_shows_the_signature() {
    let rows = tree("completion-functions");
    let first = at(&rows, "completion/popup-option-0").unwrap_or_else(|| panic!("no item 0"));
    assert_eq!(first["label"].as_str(), Some("toStartOfHour"));
    let d = at(&rows, "completion/popup-option-0/description")
        .and_then(|e| e["text"].as_str())
        .unwrap_or_default();
    assert!(d.starts_with("toStartOfHour(datetime)"), "{d}");
}

#[test]
fn the_columns_loading_and_empty_scenes() {
    let rows = tree("completion-columns");
    assert_eq!(
        at(&rows, "completion/popup-option-0").and_then(|e| e["label"].as_str()),
        Some("ts")
    );
    let rows = tree("completion-loading");
    assert!(
        at(&rows, "completion/popup-option-loading").is_some(),
        "the loading row"
    );
    let rows = tree("completion-empty");
    assert!(at(&rows, "completion/popup-content").is_some());
    assert!(at(&rows, "completion/popup-option-0").is_none());
}
