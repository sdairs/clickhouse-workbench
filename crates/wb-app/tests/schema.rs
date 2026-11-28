//! `--tree` assertions on the schema browser's scenes (WB-029), through the built `chwb` binary.
//! The `rune::Runtime` tests of loading, search, refresh and name insertion live beside the
//! feature (`src/features/schema/tests.rs`).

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

/// The element whose decoded path ends with `/<suffix>`.
fn at<'a>(rows: &'a [serde_json::Value], suffix: &str) -> Option<&'a serde_json::Value> {
    let tail = format!("/{suffix}");
    rows.iter().find(|e| {
        e["path"].as_str().is_some_and(|p| {
            let d = common::decode_path(p);
            d.ends_with(&tail) || d == suffix
        })
    })
}

fn text_at(rows: &[serde_json::Value], suffix: &str) -> Option<String> {
    at(rows, suffix).and_then(|e| e["text"].as_str().map(str::to_owned))
}

#[test]
fn the_expanded_scene_shows_groups_badges_and_sizes() {
    let rows = all("schema-expanded");
    assert!(at(&rows, "schema/filter").is_some(), "no filter");
    for (id, label) in [
        ("grp/analytics/tables", "Tables 9"),
        ("grp/analytics/views", "Views 2"),
        ("grp/analytics/mvs", "Materialized views 3"),
        ("grp/analytics/dicts", "Dictionaries 1"),
    ] {
        let row = at(&rows, id).unwrap_or_else(|| panic!("no {id}"));
        assert_eq!(row["role"], "treeitem");
        assert_eq!(row["label"].as_str(), Some(label), "{id}");
    }
    assert_eq!(
        text_at(&rows, "obj/analytics/events/badge").as_deref(),
        Some("MT")
    );
    assert_eq!(
        text_at(&rows, "obj/analytics/events/size").as_deref(),
        Some("382 KiB")
    );
    let db = text_at(&rows, "db/analytics/size").unwrap_or_default();
    assert!(db.ends_with("KiB"), "database size: {db}");
    assert_eq!(
        text_at(&rows, "col/analytics/events/ts/type").as_deref(),
        Some("DateTime")
    );
    assert_eq!(
        text_at(&rows, "col/analytics/events/user_id/marker").as_deref(),
        Some("PK")
    );
}

#[test]
fn the_error_scene_offers_retry_and_loading_says_so() {
    let rows = all("schema-error");
    assert!(at(&rows, "load/db/logs/retry").is_some(), "no Retry");
    let rows = all("schema-loading");
    let row = at(&rows, "load/root").unwrap_or_else(|| panic!("no placeholder"));
    assert_eq!(row["label"].as_str(), Some("Loading…"));
}

#[test]
fn the_inspector_scene_shows_the_ddl() {
    let rows = all("schema-inspector");
    let ddl = at(&rows, "schema/inspector/ddl").unwrap_or_else(|| panic!("no DDL"));
    assert!(
        ddl["text"]
            .as_str()
            .is_some_and(|t| t.starts_with("CREATE TABLE analytics.events")),
        "{ddl}"
    );
    for k in [
        "schema/inspector/insert",
        "schema/inspector/select-top",
        "schema/inspector/open",
    ] {
        assert!(at(&rows, k).is_some(), "no {k}");
    }
}

#[test]
fn the_filter_scene_shows_a_server_hit_under_an_unloaded_database() {
    let rows = all("schema-filter");
    assert!(at(&rows, "obj/logs/requests").is_some(), "no hit");
    assert!(at(&rows, "obj/analytics/events").is_none(), "filtered out");
}
