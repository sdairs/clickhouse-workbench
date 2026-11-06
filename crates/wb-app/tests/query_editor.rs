//! `--tree` assertions on the query tab's scenes (WB-025), through the built `chwb` binary. The
//! `rune::Runtime` tests of running, the error mark and files live beside the feature
//! (`src/features/query/tests.rs`): `chwb` is a binary crate, so only it can reach its state.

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

fn keyed<'a>(rows: &'a [serde_json::Value], key: &str) -> Option<&'a serde_json::Value> {
    rows.iter().find(|e| e["key"].as_str() == Some(key))
}

fn says(e: &serde_json::Value, words: &str) -> bool {
    e["label"].as_str() == Some(words) || e["text"].as_str() == Some(words)
}

#[test]
fn a_cloud_target_without_a_password_routes_through_the_query_api() {
    let rows = all("query-api-route");
    let route = keyed(&rows, "query/route").unwrap_or_else(|| panic!("no query/route"));
    assert!(says(route, "Query API"), "route: {route}");
    assert!(keyed(&rows, "query/run").is_some());
}

#[test]
fn a_stopped_local_target_offers_start_instead_of_run() {
    let rows = all("query-not-ready");
    assert!(keyed(&rows, "query/run").is_none(), "Run is replaced");
    assert!(keyed(&rows, "query/route").is_none());
    assert!(
        rows.iter()
            .any(|e| e["role"] == "button" && says(e, "Start server")),
        "no Start server button"
    );
}

#[test]
fn the_error_scene_shows_the_mark() {
    let rows = all("query-error-mark");
    assert!(keyed(&rows, "query/error-mark").is_some());
    assert!(keyed(&rows, "results/entry/1").is_some());
}

fn rect(e: &serde_json::Value) -> [f64; 4] {
    let r = e["rect"]
        .as_array()
        .unwrap_or_else(|| panic!("no rect: {e}"));
    let n = |i: usize| r[i].as_f64().unwrap_or_else(|| panic!("rect: {e}"));
    [n(0), n(1), n(2), n(3)]
}

fn inside(inner: [f64; 4], outer: [f64; 4]) -> bool {
    inner[0] >= outer[0] - 0.5
        && inner[1] >= outer[1] - 0.5
        && inner[0] + inner[2] <= outer[0] + outer[2] + 0.5
        && inner[1] + inner[3] <= outer[1] + outer[3] + 0.5
}

/// FU-05 fix 1: with the schema side pane open, the editor+results column shrinks to what the pane
/// leaves, so Run and Run all stay inside the main pane even over a wide grid.
#[test]
fn run_stays_inside_the_main_pane_with_the_side_pane_open() {
    for scene in [
        "results-types",
        "results-100k",
        "results-capped",
        "results-expand",
        "schema-inspector",
        "bridge-action-toast",
    ] {
        let rows = all(scene);
        assert!(
            keyed(&rows, "query/side/schema").is_some(),
            "{scene}: the side pane is open"
        );
        let pane = rows
            .iter()
            .find(|e| {
                e["path"]
                    .as_str()
                    .is_some_and(|p| p.ends_with("/main-pane"))
            })
            .map(rect)
            .unwrap_or_else(|| panic!("{scene}: no main-pane"));
        let main =
            rect(keyed(&rows, "query/main").unwrap_or_else(|| panic!("{scene}: no query/main")));
        assert!(
            inside(main, pane),
            "{scene}: query/main {main:?} in {pane:?}"
        );
        for key in ["query/run", "query/run-all"] {
            let r = rect(keyed(&rows, key).unwrap_or_else(|| panic!("{scene}: no {key}")));
            assert!(
                inside(r, main),
                "{scene}: {key} {r:?} in query/main {main:?}"
            );
        }
    }
}
