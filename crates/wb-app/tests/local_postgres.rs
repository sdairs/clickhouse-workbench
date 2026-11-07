#![allow(clippy::expect_used)]
//! WB-015 through the built `chwb` binary: `--tree` of the local Postgres scenes (`/fixture/acme`
//! open, fake folders).

use std::path::Path;
use std::process::Command;

use wb_core::TargetId;
use wb_core::projects::project_id;

fn workbench() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// `chwb --scene SCENE --tree OUT`, with `WB_HOME` = a temp dir.
fn tree(scene: &str) -> serde_json::Value {
    let home = std::env::temp_dir().join(format!(
        "chwb-local-postgres-{scene}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap_or_else(|e| panic!("mkdir: {e}"));
    let out = home.join("tree.json");
    let run = Command::new(env!("CARGO_BIN_EXE_chwb"))
        .current_dir(workbench())
        .env("WB_HOME", &home)
        .env_remove("WB_FAKE_CHCTL")
        .args(["--scene", scene, "--size", "1280x800", "--tree"])
        .arg(&out)
        .output()
        .unwrap_or_else(|e| panic!("spawn chwb: {e}"));
    assert!(run.status.success(), "chwb failed: {run:?}");
    let text = std::fs::read_to_string(&out).unwrap_or_else(|e| panic!("read tree: {e}"));
    let _ = std::fs::remove_dir_all(&home);
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("tree: {e}"))
}

fn element<'a>(t: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
    t["elements"].as_array()?.iter().find(|e| e["key"] == key)
}

fn label(t: &serde_json::Value, key: &str) -> String {
    let e = element(t, key).unwrap_or_else(|| panic!("no {key}"));
    e["label"]
        .as_str()
        .or(e["text"].as_str())
        .unwrap_or_default()
        .to_owned()
}

fn texts(t: &serde_json::Value) -> Vec<String> {
    t["elements"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| e["text"].as_str().map(str::to_owned))
        .collect()
}

fn pg(key: &str) -> String {
    let id = TargetId::LocalPostgres {
        project: "/fixture/acme".into(),
        key: key.into(),
    };
    format!("local_postgres/row/{}", id.key())
}

fn ch(name: &str) -> String {
    let id = TargetId::LocalClickHouse {
        project: "/fixture/acme".into(),
        name: name.into(),
    };
    format!("local_servers/row/{}", id.key())
}

#[test]
fn mixed_shows_one_name_on_two_majors_with_their_details() {
    let t = tree("local-pg-mixed");
    assert_eq!(label(&t, &format!("{}/dot", pg("default-pg18"))), "running");
    assert_eq!(label(&t, &format!("{}/dot", pg("default-pg17"))), "stopped");
    let all = texts(&t);
    assert!(all.iter().any(|x| x == "pg18 · :5433"), "{all:?}");
    assert!(all.iter().any(|x| x == "pg17"), "{all:?}");
    assert_eq!(label(&t, &format!("{}/dot", ch("default"))), "running");
}

#[test]
fn docker_down_keeps_clickhouse_running_and_says_docker() {
    let t = tree("local-pg-docker-down");
    for k in ["default-pg18", "default-pg17"] {
        assert_eq!(label(&t, &format!("{}/dot", pg(k))), "unknown");
    }
    let docker = format!(
        "local_postgres/docker/{}",
        project_id(Path::new("/fixture/acme"))
    );
    assert_eq!(label(&t, &docker), "Docker isn't running");
    assert_eq!(label(&t, &format!("{}/dot", ch("default"))), "running");
    assert!(label(&t, "local_postgres/inspector/message").contains("docker context show"));
}

#[test]
fn the_password_is_masked_in_the_tree() {
    let t = tree("local-pg-password-once");
    assert_eq!(
        label(&t, "local_postgres/password/value"),
        "Password hidden"
    );
    assert!(element(&t, "local_postgres/password/keychain").is_some());
    let all = serde_json::to_string(&t).expect("json");
    assert!(!all.contains("wb-sentinel-secret"));
}
