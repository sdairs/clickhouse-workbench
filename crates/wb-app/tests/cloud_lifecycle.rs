#![allow(clippy::expect_used)]
//! WB-019's `--tree` assertions through the built `chwb` binary: the scripted `cloud-wake-ok`
//! walkthrough (the row amber while waking, green when running, the job done) and the read-only
//! scene (every action disabled with the API-key tooltip).

use std::path::{Path, PathBuf};
use std::process::Command;

const ORG: &str = "00000000-0000-4000-8000-000000000001";
const STAGING: &str = "00000000-0000-4000-8000-000000000007";
const NEEDS_KEY: &str = "Needs an API key — OAuth is read-only";

fn workbench() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn out_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("chwb-cloud-lifecycle-{tag}-{}", std::process::id()));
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

/// The status dot's label inside a row.
fn dot(els: &[serde_json::Value], row: &str) -> String {
    let path = find(els, row).expect("row")["path"]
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
}

#[test]
fn waking_walkthrough_goes_amber_then_green() {
    let dir = out_dir("wake");
    let script = Some("cloud-wake-ok.json");
    let scene = "cloud-lifecycle-actions-idle";
    let row = format!("cloud_services/row/cloud-service:{ORG}:{STAGING}");
    let job = format!("cloud_lifecycle/job/cloud-service:{ORG}:{STAGING}");

    let els = tree(scene, script, "mark:idle", &dir);
    assert_eq!(dot(&els, &row), "transition", "idle is amber ◐");
    assert!(find(&els, "cloud_lifecycle/inspector/wake").is_some());
    assert!(find(&els, &job).is_none());

    let els = tree(scene, script, "mark:waking", &dir);
    assert_eq!(dot(&els, &row), "transition");
    let status = find(&els, &format!("{job}/status")).expect("the job")["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(status == "In progress", "{status}");
    assert!(
        find(&els, &format!("{job}/cancel")).is_some(),
        "Stop watching"
    );

    let els = tree(scene, script, "mark:running", &dir);
    assert_eq!(dot(&els, &row), "running", "green ●");
    assert!(find(&els, &job).is_none(), "the job ended done");
    let toast = els
        .iter()
        .filter(|e| {
            e["key"]
                .as_str()
                .is_some_and(|k| k.starts_with("toast/job-"))
        })
        .count();
    assert!(toast > 0, "a toast says so");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn read_only_disables_every_action_with_the_key_tooltip() {
    let dir = out_dir("readonly");
    let els = tree("cloud-lifecycle-readonly", None, "0.5", &dir);
    for verb in ["stop", "scale", "update", "reset-password", "delete"] {
        let b = find(&els, &format!("cloud_lifecycle/inspector/{verb}")).expect(verb);
        assert_eq!(b["help"], NEEDS_KEY, "{verb}");
    }
    assert!(find(&els, "cloud_lifecycle/inspector/use-key").is_some());
    // Nothing enabled made it into WB-017's header row.
    assert!(!els.iter().any(|e| {
        e["key"]
            .as_str()
            .is_some_and(|k| k.starts_with("cloud_services/inspector/action/"))
    }));
    assert!(
        find(&els, "cloud_lifecycle/menu").is_some(),
        "the menu is open"
    );
    let reasons = els
        .iter()
        .filter(|e| e.to_string().contains(NEEDS_KEY))
        .count();
    // The reason once as the menu's header (FU-08), not on every item; the five buttons keep
    // it as their tooltip, and the inspector says it once by "Use API key…".
    assert!(
        (1 + 5 + 1..7 + 5).contains(&reasons),
        "the menu header, five tooltips and the note say why: {reasons}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
