//! `--tree` on the `jobs-finished` scene (WB-010): three job rows with distinct status roles and
//! labels; the unknown one offers Re-check and nothing retries.

use std::path::Path;
use std::process::Command;

fn tree(scene: &str) -> Vec<serde_json::Value> {
    let workbench = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = std::env::temp_dir().join(format!("chwb-{scene}-tree-{}.json", std::process::id()));
    let run = Command::new(env!("CARGO_BIN_EXE_chwb"))
        .current_dir(&workbench)
        .env_remove("WB_FAKE_CHCTL")
        .args(["--scene", scene, "--tree"])
        .arg(&out)
        .output()
        .unwrap_or_else(|e| panic!("spawn chwb: {e}"));
    assert!(run.status.success(), "chwb --tree failed: {run:?}");
    let text = std::fs::read_to_string(&out).unwrap_or_default();
    let _ = std::fs::remove_file(&out);
    let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("tree: {e}"));
    v["elements"].as_array().cloned().unwrap_or_default()
}

fn key(e: &serde_json::Value) -> &str {
    e["key"].as_str().unwrap_or("")
}

#[test]
fn jobs_finished_has_three_distinct_rows_and_recheck_not_retry() {
    let els = tree("jobs-finished");
    let rows: Vec<&serde_json::Value> = els
        .iter()
        .filter(|e| {
            let k = key(e);
            k.starts_with("jobs/row/") && k.matches('/').count() == 2
        })
        .collect();
    assert_eq!(
        rows.len(),
        3,
        "{:?}",
        rows.iter().map(|r| key(r)).collect::<Vec<_>>()
    );
    let mut labels: Vec<&str> = rows
        .iter()
        .map(|r| r["label"].as_str().unwrap_or(""))
        .collect();
    assert!(rows.iter().all(|r| r["role"] == "row"));
    labels.sort_unstable();
    assert_eq!(
        labels,
        [
            "Start dev: failed",
            "Start events: succeeded",
            "Stop etl: unknown"
        ]
    );
    // Each row's status glyph is named by its state.
    let mut states: Vec<&str> = els
        .iter()
        .filter(|e| e["role"] == "image")
        .filter_map(|e| e["label"].as_str())
        .filter(|l| ["succeeded", "failed", "unknown"].contains(l))
        .collect();
    states.sort_unstable();
    states.dedup();
    assert_eq!(states, ["failed", "succeeded", "unknown"]);

    let unknown = rows
        .iter()
        .find(|r| r["label"] == "Stop etl: unknown")
        .map(|r| key(r).to_owned())
        .unwrap_or_default();
    assert!(
        els.iter().any(|e| key(e) == format!("{unknown}/recheck")),
        "{unknown} has no Re-check"
    );
    let retry = els.iter().any(|e| {
        key(e).ends_with("/retry")
            || e["label"]
                .as_str()
                .is_some_and(|l| l.eq_ignore_ascii_case("retry"))
            || e["text"]
                .as_str()
                .is_some_and(|l| l.eq_ignore_ascii_case("retry"))
    });
    assert!(!retry, "no retry control anywhere");
    // The failed job's inspector shows its envelope.
    assert!(els.iter().any(|e| key(e) == "jobs/inspector/details"));
}
