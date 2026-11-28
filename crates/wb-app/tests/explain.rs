//! `--tree` assertions on the Explain and Stats scenes (WB-031), through the built `chwb`
//! binary. The `rune::Runtime` tests (one EXPLAIN per open, none for Indexes, Re-run, the flush
//! before a local lookup, Find by text) live in `src/features/explain/tests.rs`.

mod common;

use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Tests render the same scene in parallel: each run gets its own tree file.
static RUN: AtomicUsize = AtomicUsize::new(0);

fn all(scene: &str) -> Vec<serde_json::Value> {
    let out = std::env::temp_dir().join(format!(
        "chwb-{scene}-explain-tree-{}-{}.json",
        std::process::id(),
        RUN.fetch_add(1, Ordering::Relaxed)
    ));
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

/// The keys of the body `row`s under `parent`'s path (not the header row), in tree order.
fn rows_under(rows: &[serde_json::Value], parent: &str) -> Vec<String> {
    rows.iter()
        .filter(|e| e["role"].as_str() == Some("row"))
        .filter(|e| {
            e["path"]
                .as_str()
                .is_some_and(|p| common::decode_path(p).contains(parent))
        })
        .filter_map(|e| e["key"].as_str().map(str::to_owned))
        .filter(|k| k != "header")
        .collect()
}

#[test]
fn stats_waiting_shows_the_waiting_line() {
    let rows = all("stats-waiting");
    assert!(keyed(&rows, "explain/stats").is_some());
    assert!(keyed(&rows, "explain/stats/waiting").is_some());
    assert!(keyed(&rows, "explain/stats/events").is_none());
}

#[test]
fn stats_done_lists_the_pinned_events_first() {
    let rows = all("stats-done");
    assert!(keyed(&rows, "explain/stats/facts").is_some());
    assert!(keyed(&rows, "explain/stats/events").is_some());
    let ev = rows_under(&rows, "explain/stats/events");
    assert!(ev.len() >= 7, "{ev:?}");
    assert_eq!(
        &ev[..7],
        [
            "SelectedParts",
            "ReadCompressedBytes",
            "MarkCacheHits",
            "RealTimeMicroseconds",
            "UserTimeMicroseconds",
            "SystemTimeMicroseconds",
            "NetworkSendBytes",
        ]
    );
    assert!(keyed(&rows, "explain/stats/matched").is_none());
}

#[test]
fn stats_matched_by_text_says_so() {
    let rows = all("stats-matched-by-text");
    assert!(keyed(&rows, "explain/stats/matched").is_some());
    assert!(keyed(&rows, "explain/stats/events").is_some());
}

#[test]
fn explain_scenes_show_their_view() {
    for (scene, key) in [
        ("explain-plan", "explain/plan-tree"),
        ("explain-indexes", "explain/indexes"),
        ("explain-pipeline", "explain/pipeline-tree"),
        ("explain-estimate", "explain/estimate"),
        ("explain-error", "explain/error"),
        ("explain-loading", "explain/loading"),
    ] {
        let rows = all(scene);
        assert!(keyed(&rows, "explain/pane").is_some(), "{scene}");
        assert!(keyed(&rows, key).is_some(), "{scene}: no {key}");
    }
    // One table row per index, and the plan view sums them up under its tree.
    assert_eq!(
        rows_under(&all("explain-indexes"), "explain/indexes").len(),
        4
    );
    assert!(keyed(&all("explain-plan"), "explain/plan-indexes").is_some());
}

/// An element's `[x, y, w, h]`.
fn rect(e: &serde_json::Value) -> [f64; 4] {
    let r = e["rect"].as_array().cloned().unwrap_or_default();
    std::array::from_fn(|i| r.get(i).and_then(serde_json::Value::as_f64).unwrap_or(0.0))
}

fn inside(outer: [f64; 4], inner: [f64; 4]) -> bool {
    inner[2] > 0.0 && inner[0] >= outer[0] - 0.5 && inner[0] + inner[2] <= outer[0] + outer[2] + 0.5
}

#[test]
fn estimate_lays_out_all_five_columns_inside_its_border() {
    let rows = all("explain-estimate");
    let table =
        rect(keyed(&rows, "explain/estimate").unwrap_or_else(|| panic!("no explain/estimate")));
    let under = |role: &str| -> Vec<&serde_json::Value> {
        rows.iter()
            .filter(|e| e["role"].as_str() == Some(role))
            .filter(|e| {
                e["path"]
                    .as_str()
                    .is_some_and(|p| common::decode_path(p).contains("explain/estimate"))
            })
            .collect()
    };
    let heads = under("columnheader");
    let labels: Vec<&str> = heads.iter().filter_map(|e| e["label"].as_str()).collect();
    assert_eq!(labels, ["Database", "Table", "Parts", "Rows", "Marks"]);
    for h in &heads {
        assert!(inside(table, rect(h)), "{h} outside {table:?}");
    }
    let cells = under("gridcell");
    assert_eq!(cells.len(), 5, "{cells:?}");
    for c in &cells {
        assert!(inside(table, rect(c)), "{c} outside {table:?}");
    }
}

#[test]
fn indexes_skipped_labels_stay_inside_the_table() {
    let rows = all("explain-indexes");
    // The table itself (`explain-indexes`), which scrolls sideways inside `explain/indexes`
    // beside the side pane so Condition keeps a readable width (FU-11 item 12); the fade says so.
    let table =
        rect(keyed(&rows, "explain-indexes").unwrap_or_else(|| panic!("no explain-indexes")));
    let grid =
        rect(keyed(&rows, "explain/indexes/grid").unwrap_or_else(|| panic!("no indexes grid")));
    // UX v2 removes the permanent 300px Inspector column, so at 1280px the index table now fits
    // cleanly inside its grid without horizontal overflow; when narrower, the scroll fade appears.
    if table[2] > grid[2] {
        assert!(
            rows.iter()
                .any(|e| e["key"].as_str() == Some("results/grid-more")
                    && e["path"]
                        .as_str()
                        .is_some_and(|p| common::decode_path(p).contains("explain/indexes/grid"))),
            "no scroll fade over the index table"
        );
    } else {
        assert!(inside(grid, table), "{table:?} outside {grid:?}");
    }
    for pct in ["52", "0", "92", "100"] {
        let k = format!("explain/indexes/skipped/{pct}");
        let e = keyed(&rows, &k).unwrap_or_else(|| panic!("no {k}"));
        assert!(
            inside(table, rect(e)),
            "{k} {:?} outside {table:?}",
            rect(e)
        );
    }
}

#[test]
fn stats_retry_keeps_its_natural_width() {
    let rows = all("stats-not-found");
    let pane = rect(keyed(&rows, "explain/stats").unwrap_or_else(|| panic!("no explain/stats")));
    let retry = rect(keyed(&rows, "explain/stats/retry").unwrap_or_else(|| panic!("no retry")));
    assert!(
        retry[2] > 0.0 && retry[2] < pane[2] / 2.0,
        "{retry:?} in {pane:?}"
    );
}

#[test]
fn not_logged_and_not_found_states() {
    assert!(keyed(&all("stats-not-found"), "explain/stats/retry").is_some());
    // The shared empty state (FU-11 item 13).
    assert!(keyed(&all("stats-not-logged"), "explain/stats/empty/state").is_some());
    assert!(keyed(&all("stats-no-query-log"), "explain/stats/empty/state").is_some());
}
