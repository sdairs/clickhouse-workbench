#![allow(clippy::expect_used)]
//! WB-039's `--tree` assertions through the built `chwb` binary: `compare-local-vs-cloud` (events
//! selected: the diff, unified at 1280 pt, with the expected engine annotations on the right side
//! at the engine line) and `compare-one-side-error` (the left unreachable: the right's objects show, the diff and
//! Generate migration are off).

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

fn workbench() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn tree(scene: &str) -> Vec<Value> {
    let dir = std::env::temp_dir().join(format!("chwb-compare-{scene}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("mkdir: {e}"));
    let out = dir.join("tree.json");
    let run = Command::new(env!("CARGO_BIN_EXE_chwb"))
        .current_dir(workbench())
        .env_remove("WB_FAKE_CHCTL")
        .env("WB_HOME", dir.join("home"))
        .args(["--scene", scene, "--size", "1280x800", "--tree"])
        .arg(&out)
        .output()
        .unwrap_or_else(|e| panic!("spawn chwb: {e}"));
    assert!(run.status.success(), "chwb failed: {run:?}");
    let text = std::fs::read_to_string(&out).unwrap_or_else(|e| panic!("read tree: {e}"));
    let _ = std::fs::remove_dir_all(&dir);
    let v: Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}"));
    v["elements"].as_array().cloned().unwrap_or_default()
}

fn find<'a>(els: &'a [Value], key: &str) -> Option<&'a Value> {
    els.iter().find(|e| e["key"] == key)
}

fn rect(e: &Value) -> [f64; 4] {
    let r = e["rect"].as_array().expect("rect");
    [0, 1, 2, 3].map(|i| r[i].as_f64().unwrap_or(0.0))
}

/// Every text at or under `key`.
fn shown(els: &[Value], key: &str) -> String {
    let path = find(els, key).expect(key)["path"]
        .as_str()
        .expect("path")
        .to_owned();
    els.iter()
        .filter(|e| {
            e["path"]
                .as_str()
                .is_some_and(|p| p == path || p.starts_with(&format!("{path}/")))
        })
        .filter_map(|e| e["text"].as_str().map(str::to_owned))
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn events_shows_its_diff_annotated_on_the_engine_line() {
    let els = tree("compare-local-vs-cloud");
    let diff = rect(find(&els, "compare/diff").expect("the diff"));
    assert!(find(&els, "compare/summary/row/events").is_some());
    // The Cloud side's engine family and dropped storage policy, under the right column.
    let engine = shown(&els, "compare/note/0-r-0");
    assert!(
        engine.contains("SharedMergeTree compares as MergeTree"),
        "{engine}"
    );
    let policy = shown(&els, "compare/note/0-r-1");
    assert!(policy.contains("storage_policy"), "{policy}");
    // At 1280 a side can't hold the longest DDL line, so the diff is unified, not wrapped mid-token
    // (FU-10; the split view is checked at a wider window in `compare::tests`).
    let note = rect(find(&els, "compare/note/0-r-0").expect("note"));
    assert!(note[0] >= diff[0], "{note:?} in {diff:?}");
    // It sits right under the `ENGINE = MergeTree` line (the last line above it naming an engine).
    let engine_line = els
        .iter()
        .filter(|e| {
            e["text"]
                .as_str()
                .is_some_and(|t| t.contains("MergeTree") && !t.contains("Expected"))
        })
        .map(rect)
        .filter(|r| r[1] < note[1] && r[0] >= diff[0])
        .map(|r| r[1] + r[3])
        .fold(f64::MIN, f64::max);
    assert!(
        (note[1] - engine_line).abs() < 12.0,
        "engine line ends at {engine_line}, note at {note:?}"
    );
    // No annotation on the left: nothing was rewritten there that the right didn't mirror.
    assert!(find(&els, "compare/note/0-l-0").is_none());
    // Something differs, so Generate migration is on.
    assert_eq!(
        find(&els, "compare/generate").expect("generate")["focusable"],
        true
    );
    assert!(shown(&els, "compare/db-engine").contains("Atomic vs Replicated"));
}

#[test]
fn an_unreachable_left_keeps_the_right_and_turns_the_diff_off() {
    let els = tree("compare-one-side-error");
    assert!(shown(&els, "compare/side/left/error").contains("connection refused"));
    assert!(find(&els, "compare/side/right").is_some());
    assert!(find(&els, "compare/inventory/right/events").is_some());
    assert!(find(&els, "compare/diff").is_none());
    assert!(find(&els, "compare/diff-disabled").is_some());
    assert_eq!(
        find(&els, "compare/generate").expect("generate")["focusable"],
        false,
        "Generate migration is disabled"
    );
}
