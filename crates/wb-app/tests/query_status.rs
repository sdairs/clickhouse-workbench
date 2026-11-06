//! `--tree` assertions on WB-027's status-line scenes, through the built `chwb` binary. The
//! `rune::Runtime` tests of the live timer, commit counts and ⌘. live beside the feature
//! (`src/features/query/status_tests.rs`): `chwb` is a binary crate, so only it can reach its state.

use std::process::Command;

fn tree(scene: &str) -> serde_json::Value {
    // Tests run in parallel in one process and share scenes: a counter keeps each file apart.
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let out =
        std::env::temp_dir().join(format!("chwb-{scene}-tree-{}-{n}.json", std::process::id()));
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

fn text<'a>(rows: &'a [serde_json::Value], key: &str) -> Option<&'a str> {
    rows.iter()
        .find(|e| e["key"].as_str() == Some(key))
        .and_then(|e| e["text"].as_str().or(e["label"].as_str()))
}

fn has(rows: &[serde_json::Value], key: &str) -> bool {
    rows.iter().any(|e| e["key"].as_str() == Some(key))
}

#[test]
fn in_band_progress_shows_counters_a_bar_and_cancel() {
    let r = all("query-running-inband");
    assert!(has(&r, "query/status"));
    assert_eq!(text(&r, "query/status/elapsed"), Some("4.2 s"));
    assert_eq!(text(&r, "query/status/rows"), Some("310M rows read"));
    assert_eq!(text(&r, "query/status/pct"), Some("(41%)"));
    assert!(has(&r, "query/status/bar"));
    assert!(has(&r, "query/cancel"));
}

fn rect(rows: &[serde_json::Value], key: &str) -> [f64; 4] {
    let e = rows
        .iter()
        .find(|e| e["key"].as_str() == Some(key) && e["rect"].is_array())
        .unwrap_or_else(|| panic!("no {key}"));
    let r: Vec<f64> = e["rect"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_f64()).collect())
        .unwrap_or_default();
    [r[0], r[1], r[2], r[3]]
}

#[test]
fn the_running_line_fits_the_default_window_beside_cancel() {
    // 1280x800 with the schema pane and the inspector open: what does not fit is dropped
    // (memory, then bytes), never the result rows, and nothing runs under Cancel.
    for scene in ["query-running-inband", "query-running-poll"] {
        let r = all(scene);
        let line = rect(&r, "query/status");
        let live = rect(&r, "query/status/live");
        let cancel = rect(&r, "query/cancel");
        for key in [
            "query/status/glyph",
            "query/status/elapsed",
            "query/status/rows",
            "query/status/result",
        ] {
            let b = rect(&r, key);
            assert!(
                b[0] >= line[0] && b[0] + b[2] <= line[0] + line[2],
                "{scene}: {key} {b:?} outside query/status {line:?}"
            );
            assert!(
                b[0] + b[2] <= live[0] + live[2] && b[0] + b[2] <= cancel[0],
                "{scene}: {key} {b:?} clipped or under Cancel {cancel:?}"
            );
        }
        if has(&r, "query/status/mem") {
            assert!(
                has(&r, "query/status/bytes"),
                "{scene}: bytes go before memory"
            );
        }
    }
}

#[test]
fn polled_progress_has_no_percentage_and_the_api_only_a_clock() {
    let r = all("query-running-poll");
    assert_eq!(text(&r, "query/status/rows"), Some("1.2M rows read"));
    assert!(!has(&r, "query/status/pct"));
    let r = all("query-running-api");
    assert_eq!(text(&r, "query/status/elapsed"), Some("3.4 s"));
    assert!(!has(&r, "query/status/rows"));
    assert!(!has(&r, "query/status/bar"));
    assert!(has(&r, "query/cancel"));
}

#[test]
fn before_the_first_byte_an_idle_service_is_waking() {
    let r = all("query-waking");
    assert_eq!(text(&r, "query/status/text"), Some("waking etl…"));
}

#[test]
fn the_final_line_and_a_midstream_error() {
    let r = all("query-done");
    let line = text(&r, "query/status/text").unwrap_or_default();
    assert_eq!(
        line,
        "24 rows · 1.2M rows read · 38 MiB · 0.041 s · 112 MiB mem"
    );
    assert!(!has(&r, "query/cancel"));
    let r = all("query-error-midstream");
    let line = text(&r, "query/status/text").unwrap_or_default();
    assert!(
        line.starts_with("Code 241 MEMORY_LIMIT_EXCEEDED · after 1.2 s"),
        "{line}"
    );
    assert!(line.ends_with("40 000 rows received"), "{line}");
}

#[test]
fn each_cancel_outcome_says_what_happened() {
    let r = all("query-cancelled");
    let n = text(&r, "query/cancel-notice").unwrap_or_default();
    assert!(n.contains("gone from system.processes"), "{n}");
    assert!(!has(&r, "query/cancel-retry"));
    let r = all("query-still-running");
    assert!(has(&r, "query/cancel-retry") && has(&r, "query/cancel-sync"));
    let r = all("query-abandoned");
    let n = text(&r, "query/cancel-notice").unwrap_or_default();
    assert!(n.contains("may still complete"), "{n}");
    assert!(has(&r, "query/show-running"));
}
