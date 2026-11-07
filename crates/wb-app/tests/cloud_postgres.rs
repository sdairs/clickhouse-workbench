#![allow(clippy::expect_used)]
//! WB-020's `--tree` assertions through the built `chwb` binary: Postgres rows after the org's
//! ClickHouse rows with the replica under "Read replicas", every write disabled with the API-key
//! tooltip under OAuth, and the scripted `cloud-pg-create-ok` walkthrough (the reveal dialog, the
//! job to running) with the connection string in no log.

use std::path::{Path, PathBuf};
use std::process::Command;

const ORG: &str = "00000000-0000-4000-8000-000000000001";
const PROD: &str = "00000000-0000-4000-8000-000000000201";
const REPLICA: &str = "00000000-0000-4000-8000-000000000202";
const NEW: &str = "00000000-0000-4000-8000-000000000205";
const NEEDS_KEY: &str = "Needs an API key — OAuth is read-only";

fn workbench() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn out_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("chwb-cloud-pg-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap_or_else(|e| panic!("mkdir: {e}"));
    d
}

fn tree(
    scene: &str,
    script: Option<&str>,
    at: &str,
    home: &Path,
    dir: &Path,
) -> Vec<serde_json::Value> {
    let out = dir.join(format!("{scene}-{}.json", at.replace([':', '+', '.'], "-")));
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_chwb"));
    cmd.current_dir(workbench())
        .env_remove("WB_FAKE_CHCTL")
        .env("WB_HOME", home)
        .args(["--scene", scene, "--size", "1280x800"]);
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
    assert!(
        !text.contains("postgresql://"),
        "a connection string in the tree"
    );
    let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}"));
    v["elements"].as_array().cloned().unwrap_or_default()
}

fn find<'a>(els: &'a [serde_json::Value], key: &str) -> Option<&'a serde_json::Value> {
    els.iter().find(|e| e["key"] == key)
}

fn shown(els: &[serde_json::Value], key: &str) -> Option<String> {
    let path = find(els, key)?["path"].as_str()?.to_owned();
    let words: Vec<String> = els
        .iter()
        .filter(|e| {
            e["path"]
                .as_str()
                .is_some_and(|p| p == path || p.starts_with(&format!("{path}/")))
        })
        .flat_map(|e| {
            [
                e["label"].as_str(),
                e["text"].as_str(),
                e["description"].as_str(),
            ]
        })
        .flatten()
        .map(str::to_owned)
        .collect();
    Some(words.join(" "))
}

fn row(id: &str) -> String {
    format!("cloud_postgres/row/cloud-postgres:{ORG}:{id}")
}

#[test]
fn postgres_rows_follow_clickhouse_and_the_replica_is_apart() {
    let dir = out_dir("rows");
    let els = tree("cloud-pg-rows", None, "0.3", &dir.join("home"), &dir);
    let order: Vec<&str> = els
        .iter()
        .filter_map(|e| e["key"].as_str())
        .filter(|k| {
            (k.starts_with("cloud_services/row/") || k.starts_with("cloud_postgres/row/"))
                && !k.contains("/env")
                || (k.starts_with("cloud_postgres/replicas/") && !k.ends_with("/group"))
        })
        .collect();
    let first_pg = order
        .iter()
        .position(|k| k.starts_with("cloud_postgres/"))
        .expect("a Postgres row");
    assert!(first_pg > 0, "{order:?}");
    assert!(
        order[..first_pg]
            .iter()
            .all(|k| k.starts_with("cloud_services/"))
    );
    let replicas = format!("cloud_postgres/replicas/{ORG}");
    let at = order.iter().position(|k| *k == replicas).expect("group");
    assert_eq!(order[at + 1], row(REPLICA));
    assert_eq!(order.len(), at + 2, "the group is last: {order:?}");
    // The unlinked replica keeps its whole name and, like the primary, its version as the one
    // Postgres marker (FU-08, FU-11 item 4, FU-12).
    let r = shown(&els, &row(REPLICA)).unwrap_or_default();
    assert!(
        r.contains("pg-prod-replica") && !r.contains("PG") && r.contains("pg17"),
        "{r}"
    );
    let p = shown(&els, &row(PROD)).unwrap_or_default();
    // One Postgres marker (FU-11 item 4): the whole `pg17` detail, so no PG chip beside it.
    assert!(p.contains("pg17") && !p.contains("PG"), "{p}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn oauth_disables_every_postgres_write() {
    let dir = out_dir("readonly");
    let els = tree("cloud-pg-readonly", None, "0.5", &dir.join("home"), &dir);
    for k in [
        "cloud_postgres/restart",
        "cloud_postgres/delete",
        "cloud_postgres/reset-password",
        "cloud_postgres/inspector/restart",
        "cloud_postgres/inspector/delete",
        "cloud_postgres/inspector/reset-password",
    ] {
        let b = find(&els, k).unwrap_or_else(|| panic!("no {k}"));
        assert_eq!(b["help"], NEEDS_KEY, "{k}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn create_walkthrough_reveal_then_running_and_no_connection_string_logged() {
    let dir = out_dir("create");
    let home = dir.join("home");
    let script = Some("cloud-pg-create-ok.json");
    let els = tree(
        "cloud-pg-create",
        script,
        "mark:dialog",
        &home.join("dialog"),
        &dir,
    );
    let cmd = shown(&els, "cloud_postgres/create/preview").unwrap_or_default();
    assert!(
        cmd.contains("cloud postgres create --name pg-analytics --region us-east-1"),
        "{cmd}"
    );
    assert!(find(&els, &row(NEW)).is_none());

    let els = tree(
        "cloud-pg-create",
        script,
        "mark:created",
        &home.join("created"),
        &dir,
    );
    assert!(
        find(&els, "cloud_postgres/create").is_none(),
        "the dialog closed"
    );
    assert!(find(&els, &row(NEW)).is_some(), "the row is there at once");
    let dialog = shown(&els, "secret_reveal-dialog").unwrap_or_default();
    assert!(
        dialog.contains("Save the password for pg-analytics"),
        "{dialog}"
    );
    assert!(find(&els, "secret_reveal/copy-also").is_some());

    let els = tree(
        "cloud-pg-create",
        script,
        "mark:creating",
        &home.join("creating"),
        &dir,
    );
    assert!(find(&els, "secret_reveal").is_none(), "Done closed it");
    // The row keeps its whole name (FU-08: no word of "provisioning" fits beside it and the
    // spinner); the selected row's inspector says the state.
    assert!(find(&els, &row(NEW)).is_some());
    assert!(
        shown(&els, "cloud_postgres/inspector/status")
            .unwrap_or_default()
            .contains("provisioning")
    );

    let els = tree(
        "cloud-pg-create",
        script,
        "mark:running",
        &home.join("running"),
        &dir,
    );
    let r = shown(&els, &row(NEW)).unwrap_or_default();
    assert!(r.contains("pg18"), "{r}");
    // Any job toast (the id is the runner's).
    let key = els
        .iter()
        .filter_map(|e| e["key"].as_str())
        .find(|k| k.starts_with("toast/job-") && !k.ends_with("/close"))
        .unwrap_or_default()
        .to_owned();
    let toast = shown(&els, &key).unwrap_or_default();
    assert!(toast.contains("pg-analytics is running"), "{toast}");

    // Every file the runs wrote (the command log mirror among them): no connection string.
    let mut stack = vec![home.clone()];
    let mut seen = 0;
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                seen += 1;
                let text = std::fs::read_to_string(&p).unwrap_or_default();
                assert!(!text.contains("postgresql://"), "{}", p.display());
            }
        }
    }
    assert!(seen > 0, "the runs wrote no files to check");
    let _ = std::fs::remove_dir_all(&dir);
}
