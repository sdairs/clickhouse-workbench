//! `--tree` assertions on the export scenes (WB-032), through the built `chwb` binary. The
//! `rune::Runtime` tests (Save dialog, job, cancel) live beside the feature in
//! `src/features/export/tests.rs`.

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
fn the_menu_lists_four_formats() {
    let rows = all("export-menu");
    let mut f = keys_with(&rows, "export/format/");
    f.sort();
    assert_eq!(
        f,
        [
            "export/format/csv",
            "export/format/jsonl",
            "export/format/parquet",
            "export/format/tsv"
        ]
    );
    assert!(keyed(&rows, "export/menu-button").is_some());
}

#[test]
fn parquet_is_disabled_on_the_query_api_with_its_reason() {
    let rows = all("export-parquet-disabled");
    let p = keyed(&rows, "export/format/parquet").unwrap_or_else(|| panic!("no parquet"));
    assert!(
        p.to_string().contains("direct connection"),
        "the reason is its tooltip: {p}"
    );
    let csv = keyed(&rows, "export/format/csv").unwrap_or_else(|| panic!("no csv"));
    assert!(!csv.to_string().contains("direct connection"));
}

#[test]
fn the_exports_tab_shows_running_and_finished_jobs() {
    let rows = all("export-job-running");
    assert!(keyed(&rows, "export/job/1").is_some());
    assert!(keyed(&rows, "export/job/2").is_some());
    assert!(
        keyed(&rows, "export/job/2/cancel").is_some(),
        "a running export can be cancelled"
    );
    assert!(
        keyed(&rows, "export/job/1/reveal").is_some(),
        "a finished export can be revealed"
    );
    let rows = all("export-done-toast");
    assert!(keyed(&rows, "toast/export-1").is_some());
}
