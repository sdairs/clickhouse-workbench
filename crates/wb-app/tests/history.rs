//! `--tree` assertions on the history and saved-query scenes (WB-028), through the built `chwb`
//! binary. The `rune::Runtime` tests (⌘Y, the search, Return, Save to Cloud, pagination) live
//! beside the feature (`src/features/history/tests.rs`).

mod common;

use std::process::Command;

use serde_json::Value;

fn tree(scene: &str) -> Vec<Value> {
    let out = std::env::temp_dir().join(format!("chwb-{scene}-tree-{}.json", std::process::id()));
    let run = Command::new(env!("CARGO_BIN_EXE_chwb"))
        .args([
            "--scene", scene, "--theme", "dark", "--size", "1280x800", "--at", "0.3",
        ])
        .arg("--tree")
        .arg(&out)
        .output()
        .unwrap_or_else(|e| panic!("spawn chwb: {e}"));
    assert!(run.status.success(), "chwb --tree failed: {run:?}");
    let text = std::fs::read_to_string(&out).unwrap_or_else(|e| panic!("read tree: {e}"));
    let _ = std::fs::remove_file(&out);
    let v: Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("parse tree: {e}"));
    let mut rows = Vec::new();
    collect(&v, &mut rows);
    rows
}

fn collect(v: &Value, out: &mut Vec<Value>) {
    match v {
        Value::Object(m) => {
            if m.contains_key("path") && m.contains_key("role") {
                out.push(v.clone());
            }
            m.values().for_each(|c| collect(c, out));
        }
        Value::Array(a) => a.iter().for_each(|c| collect(c, out)),
        _ => {}
    }
}

fn keyed<'a>(rows: &'a [Value], key: &str) -> Option<&'a Value> {
    rows.iter().find(|e| e["key"].as_str() == Some(key))
}

fn keys_with<'a>(rows: &'a [Value], prefix: &str) -> Vec<&'a str> {
    rows.iter()
        .filter_map(|e| e["key"].as_str())
        .filter(|k| k.starts_with(prefix) && k[prefix.len()..].split('/').count() == 1)
        .collect()
}

#[test]
fn oauth_disables_saved_query_writes() {
    let rows = tree("history-saved-oauth");
    let save = keyed(&rows, "history/saved/save").unwrap_or_else(|| panic!("no save button"));
    assert!(
        save["help"].as_str().is_some_and(|h| !h.is_empty()),
        "a reason: {save}"
    );
    assert!(keyed(&rows, "history/saved/readonly").is_some());
    // Reading still works under OAuth.
    assert!(keyed(&rows, "history/saved/list").is_some());
    let ok = tree("history-saved");
    let enabled = keyed(&ok, "history/saved/save").unwrap_or_else(|| panic!("no save"));
    assert!(enabled.get("help").is_none_or(Value::is_null), "{enabled}");
    assert!(keyed(&ok, "history/saved/readonly").is_none());
}

#[test]
fn the_saved_list_shows_both_pages() {
    let rows = tree("history-saved");
    let items = keys_with(&rows, "history/saved/row/");
    assert_eq!(items.len(), 4, "{items:?}");
    assert!(
        keyed(
            &rows,
            "history/saved/row/00000000-0000-4000-8000-000000000101/open"
        )
        .is_some()
    );
}

#[test]
fn the_history_pane_lists_pinned_first_and_collapses_repeats() {
    let rows = tree("history-pane");
    assert!(keyed(&rows, "history/pane").is_some());
    assert!(keyed(&rows, "history/search").is_some());
    assert!(keyed(&rows, "history/scope").is_some());
    let listed = keys_with(&rows, "history/row/");
    assert!(listed.len() >= 10, "{listed:?}");
    let pin = keyed(&rows, &format!("{}/pin", listed[0])).unwrap_or_else(|| panic!("pin"));
    assert_eq!(pin["label"], "Unpin", "a pinned row leads");
    assert!(
        rows.iter()
            .any(|e| e["key"].as_str().is_some_and(|k| k.ends_with("/count")) && e["text"] == "×3"),
        "three identical runs collapse"
    );
}

#[test]
fn search_and_empty_states() {
    let rows = tree("history-search");
    assert!(
        rows.iter().any(|e| e["path"]
            .as_str()
            .is_some_and(|p| common::decode_path(p).contains("history/search"))
            && e.to_string().contains("orders")),
        "the query is in the search field"
    );
    let listed = keys_with(&rows, "history/row/");
    assert!(!listed.is_empty() && listed.len() < 10, "{listed:?}");
    let empty = tree("history-empty");
    assert!(keyed(&empty, "history/empty").is_some());
    assert!(keys_with(&empty, "history/row/").is_empty());
    let saved_empty = tree("history-saved-empty");
    assert!(keyed(&saved_empty, "history/saved/state").is_some());
    assert!(keys_with(&saved_empty, "history/saved/row/").is_empty());
    let err = tree("history-saved-error");
    assert!(keyed(&err, "history/saved/list-error").is_some());
}

#[test]
fn the_parameters_bar_and_the_save_dialog() {
    let rows = tree("history-params");
    assert!(keyed(&rows, "history/params").is_some());
    assert!(keyed(&rows, "history/params/since").is_some());
    assert!(keyed(&rows, "history/params/status").is_some());
    assert!(
        keyed(&rows, "history/params/needs-direct").is_none(),
        "HTTP route"
    );
    let dialog = tree("history-save-dialog");
    assert!(keyed(&dialog, "history/saved/dialog/name").is_some());
    assert!(keyed(&dialog, "history/saved/dialog/params").is_some());
    assert!(
        keyed(&dialog, "history/params/needs-direct").is_some(),
        "Query API route"
    );
}
