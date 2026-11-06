#![allow(clippy::expect_used)]
//! WB-018's `--tree` assertions through the built `chwb` binary: the Profile field lists the
//! fixture's two profiles and hides without any, the OAuth banner over a disabled Create, and the
//! scripted `cloud-create-ok` walkthrough (the row at once, the password dialog, the job to
//! running with the row green).

use std::path::{Path, PathBuf};
use std::process::Command;

const ORG: &str = "00000000-0000-4000-8000-000000000001";
const NEW: &str = "00000000-0000-4000-8000-000000000018";

fn workbench() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn out_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("chwb-cloud-create-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap_or_else(|e| panic!("mkdir: {e}"));
    d
}

fn tree(scene: &str, script: Option<&str>, at: &str, dir: &Path) -> Vec<serde_json::Value> {
    let out = dir.join(format!("{scene}-{}.json", at.replace([':', '+', '.'], "-")));
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_chwb"));
    cmd.current_dir(workbench())
        .env_remove("WB_FAKE_CHCTL")
        .env(
            "WB_HOME",
            dir.join(format!("home-{scene}-{at}").replace(':', "-")),
        )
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
    let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}"));
    v["elements"].as_array().cloned().unwrap_or_default()
}

fn find<'a>(els: &'a [serde_json::Value], key: &str) -> Option<&'a serde_json::Value> {
    els.iter().find(|e| e["key"] == key)
}

/// Every label and text at or under `key`.
fn shown(els: &[serde_json::Value], key: &str) -> Option<String> {
    let path = find(els, key)?["path"].as_str()?.to_owned();
    let words: Vec<String> = els
        .iter()
        .filter(|e| {
            e["path"]
                .as_str()
                .is_some_and(|p| p == path || p.starts_with(&format!("{path}/")))
        })
        .flat_map(|e| [e["label"].as_str(), e["text"].as_str()])
        .flatten()
        .map(str::to_owned)
        .collect();
    Some(words.join(" "))
}

fn option_labels(els: &[serde_json::Value]) -> Vec<String> {
    els.iter()
        .filter(|e| e["role"] == "option")
        .filter_map(|e| e["label"].as_str().map(str::to_owned))
        .collect()
}

#[test]
fn profiles_list_the_fixture_and_hide_without_any() {
    let dir = out_dir("profiles");
    let els = tree("cloud-create-size-profiles", None, "0.3", &dir);
    assert!(find(&els, "cloud_create/profile").is_some());
    assert_eq!(
        option_labels(&els),
        ["No profile", "v1-default", "v1-highmem-xs"]
    );
    let els = tree("cloud-create-size-horizontal", None, "0.3", &dir);
    assert!(find(&els, "cloud_create/step/size").is_some());
    assert!(find(&els, "cloud_create/mem").is_some());
    assert!(find(&els, "cloud_create/profile").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn oauth_shows_the_banner_and_create_is_disabled() {
    let dir = out_dir("readonly");
    let els = tree("cloud-create-readonly", None, "0.3", &dir);
    let banner = shown(&els, "cloud_create/readonly-banner").unwrap_or_default();
    assert!(banner.contains("needs an API key"), "{banner}");
    assert!(find(&els, "cloud_create/readonly-banner/use-key").is_some());
    let create = find(&els, "cloud_create/create").expect("Create");
    assert_eq!(create["help"], "Creating a service needs an API key");
    // The enabled Create (API key) carries no reason; pressing the disabled one issues nothing
    // (the Runtime test in `features/cloud_create/tests.rs`).
    let ok = tree("cloud-create-review", None, "0.3", &dir);
    let enabled = find(&ok, "cloud_create/create").expect("Create");
    assert!(enabled.get("help").is_none_or(serde_json::Value::is_null));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn create_walkthrough_row_then_password_then_running() {
    let dir = out_dir("ok");
    let script = Some("cloud-create-ok.json");
    let row = format!("cloud_services/row/cloud-service:{ORG}:{NEW}");
    let dot = |els: &[serde_json::Value]| {
        let path = find(els, &row).expect("row")["path"]
            .as_str()
            .expect("path")
            .to_owned();
        els.iter()
            .find(|e| {
                e["role"] == "image"
                    && e["path"]
                        .as_str()
                        .is_some_and(|p| p.starts_with(&format!("{path}/")))
            })
            .and_then(|e| e["label"].as_str().map(str::to_owned))
            .unwrap_or_default()
    };

    let els = tree("cloud-create-review", script, "mark:review", &dir);
    assert!(find(&els, &row).is_none());
    let cmd = shown(&els, "cloud_create/preview").unwrap_or_default();
    assert!(
        cmd.contains("cloud service create --name analytics-staging"),
        "{cmd}"
    );

    let els = tree("cloud-create-review", script, "mark:created", &dir);
    assert!(
        find(&els, "cloud_create/wizard").is_none(),
        "the wizard closed"
    );
    assert_eq!(dot(&els), "transition", "provisioning");
    let dialog = shown(&els, "secret_reveal-dialog").unwrap_or_default();
    assert!(
        dialog.contains("Save the password for analytics-staging"),
        "{dialog}"
    );
    assert_eq!(
        find(&els, "secret_reveal/value").and_then(|e| e["label"].as_str()),
        Some("Password hidden")
    );

    let els = tree("cloud-create-review", script, "mark:saved", &dir);
    assert!(shown(&els, "secret_reveal/saved").is_some_and(|s| s.contains("Saved")));

    let els = tree("cloud-create-review", script, "mark:provisioning", &dir);
    assert!(find(&els, "secret_reveal").is_none(), "Done closed it");
    assert_eq!(dot(&els), "transition");

    let els = tree("cloud-create-review", script, "mark:running", &dir);
    assert_eq!(dot(&els), "running");
    let toast = shown(&els, "toast/job-1").unwrap_or_default();
    assert!(toast.contains("analytics-staging is running"), "{toast}");
    assert!(find(&els, "toast/job-1/action").is_some());
    let _ = std::fs::remove_dir_all(&dir);
}
