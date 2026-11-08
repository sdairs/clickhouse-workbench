#![allow(clippy::expect_used)]
//! WB-046's `--tree` assertions through the built `chwb` binary: the scripted walkthrough (the
//! agent's journal `local client` run and the `CREATE TABLE` it ran on `default` are one linked
//! event, and the inspector shows the statement) and the degraded-sources scene (journal missing,
//! Cloud exit 4, `prod-eu` without `query_log` access, all as chips).

use std::path::{Path, PathBuf};
use std::process::Command;

const ROW: &str = "activity/row/journal:00000000-0000-4000-8000-00000000e001";
const CHILD: &str = "activity/row/ddl:local-clickhouse:%2Ffixture%2Facme:default:00000000-0000-4000-8000-0000000dd101";

fn workbench() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn tree(scene: &str, script: Option<&str>, at: &str) -> Vec<serde_json::Value> {
    let dir = std::env::temp_dir().join(format!("chwb-activity-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("mkdir: {e}"));
    let out = dir.join(format!("{scene}-{}.json", at.replace([':', '+', '.'], "-")));
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_chwb"));
    cmd.current_dir(workbench())
        .env_remove("WB_FAKE_CHCTL")
        .env("WB_HOME", dir.join("home"))
        .args(["--scene", scene, "--size", "1440x900"]);
    if let Some(s) = script {
        cmd.arg("--script").arg(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/scripts")
                .join(s),
        );
    }
    let run = cmd
        .args(["--at", at, "--tree"])
        .arg(&out)
        .output()
        .unwrap_or_else(|e| panic!("spawn chwb: {e}"));
    assert!(run.status.success(), "chwb failed: {run:?}");
    let text = std::fs::read_to_string(&out).unwrap_or_else(|e| panic!("read tree: {e}"));
    let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}"));
    v["elements"].as_array().cloned().unwrap_or_default()
}

fn find<'a>(els: &'a [serde_json::Value], key: &str) -> Option<&'a serde_json::Value> {
    els.iter().find(|e| e["key"] == key)
}

fn texts_under(els: &[serde_json::Value], key: &str) -> String {
    let path = find(els, key).expect("element")["path"]
        .as_str()
        .expect("path")
        .to_owned();
    els.iter()
        .filter(|e| e["path"].as_str().is_some_and(|p| p.starts_with(&path)))
        .filter_map(|e| e["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_journal_run_and_its_ddl_are_one_linked_event_with_the_statement_inspected() {
    let script = Some("activity-linked-ddl.json");
    let listed = tree("activity-populated", script, "mark:listed");
    let row = find(&listed, ROW).expect("the agent's run");
    let label = row["label"].as_str().expect("label");
    // FU-17: the session as the sidebar names it, the DDL as prose (the SQL is inspected).
    assert!(label.contains("Claude Code · acme"), "{label}");
    assert!(label.contains("analytics.events_hourly"), "{label}");
    assert!(!label.contains("CREATE TABLE"), "{label}");
    assert!(find(&listed, CHILD).is_some(), "the statement under it");
    assert!(find(&listed, "activity/inspector").is_none());

    let selected = tree("activity-populated", script, "mark:selected");
    assert!(find(&selected, "activity/inspector").is_some());
    let sql = texts_under(&selected, "activity/inspector/sql");
    assert!(
        sql.contains("CREATE TABLE analytics.events_hourly"),
        "{sql}"
    );
    assert!(find(&selected, "activity/inspector/open-query").is_some());
    let inspector = texts_under(&selected, "activity/inspector");
    assert!(inspector.contains("chctl journal"), "{inspector}");
    assert!(inspector.contains("inferred"), "{inspector}");
}

#[test]
fn degraded_sources_are_chips() {
    let els = tree("activity-sources-degraded", None, "1");
    let chip = |name: &str| {
        find(&els, &format!("activity/source/{name}"))
            .and_then(|e| e["label"].as_str())
            .unwrap_or_default()
            .to_owned()
    };
    assert!(chip("journal").contains("not available (CHG-02)"));
    // FU-17: chips say what is missing (the permission, the table), not the code.
    assert!(
        chip("cloud-00000000-0000-4000-8000-000000000001")
            .contains("control-plane:organization:view-activities")
    );
    let ddl = chip(
        "ddl-cloud-service:00000000-0000-4000-8000-000000000001:00000000-0000-4000-8000-000000000011",
    );
    assert!(ddl.contains("system.query_log"), "{ddl}");
    assert!(
        find(&els, "activity/list").is_some(),
        "the other sources still list"
    );
}
