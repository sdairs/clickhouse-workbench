//! WB-014 through the built `chwb` binary: `--tree` on the Versions scenes, and the scripted
//! install walkthrough (`tests/scripts/versions-install-ok.json`) asserted at its marks.
#![allow(clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::process::Command;

fn workbench() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// `chwb --scene SCENE [--script S --at mark:M] --tree OUT`, its elements.
fn tree(scene: &str, script: Option<(&str, &str)>) -> Vec<serde_json::Value> {
    let out = std::env::temp_dir().join(format!(
        "chwb-{scene}-{}-{}.json",
        script.map_or("still", |s| s.1),
        std::process::id()
    ));
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_chwb"));
    cmd.current_dir(workbench())
        .env_remove("WB_FAKE_CHCTL")
        .env_remove("WB_HOME")
        .args(["--scene", scene, "--size", "1280x800"]);
    if let Some((file, mark)) = script {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/scripts")
            .join(file);
        cmd.arg("--script")
            .arg(path)
            .args(["--at", &format!("mark:{mark}")]);
    }
    let run = cmd
        .arg("--tree")
        .arg(&out)
        .output()
        .unwrap_or_else(|e| panic!("spawn chwb: {e}"));
    assert!(run.status.success(), "chwb failed: {run:?}");
    let text = std::fs::read_to_string(&out).unwrap_or_default();
    let _ = std::fs::remove_file(&out);
    let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("tree: {e}"));
    v["elements"].as_array().cloned().unwrap_or_default()
}

fn find<'a>(els: &'a [serde_json::Value], key: &str) -> Option<&'a serde_json::Value> {
    els.iter().find(|e| e["key"] == key)
}

fn shown(e: &serde_json::Value) -> &str {
    e["label"]
        .as_str()
        .or_else(|| e["text"].as_str())
        .unwrap_or_default()
}

#[test]
fn versions_basic_badges_the_default_and_names_its_server() {
    let els = tree("versions-populated", None);
    let row = "versions/installed/26.9.1.1312";
    assert!(find(&els, row).is_some(), "no {row}");
    let badge = find(&els, &format!("{row}/default-badge")).expect("default badge");
    assert_eq!(shown(badge), "default");
    let in_use = find(&els, &format!("{row}/in-use")).expect("in use");
    assert_eq!(shown(in_use), "default · /fixture/acme");
    // Only the `default: true` row carries the badge.
    let badges = els
        .iter()
        .filter(|e| {
            e["key"]
                .as_str()
                .is_some_and(|k| k.ends_with("/default-badge"))
        })
        .count();
    assert_eq!(badges, 1);
    let default = find(&els, "versions/default").expect("header");
    assert_eq!(shown(default), "Default: 26.9 (26.9.1.1312)");
    for c in ["latest", "stable", "lts"] {
        assert!(find(&els, &format!("versions/channel/{c}/install")).is_some());
        assert!(find(&els, &format!("versions/channel/{c}/use")).is_some());
    }
    assert!(find(&els, "versions/install-exact").is_some());
    assert!(find(&els, "versions/available/26.10/install").is_some());
    assert!(find(&els, "versions/remote-error").is_none());
}

#[test]
fn versions_remote_error_shows_the_message_while_installed_renders() {
    let els = tree("versions-remote-offline", None);
    let err = find(&els, "versions/remote-error").expect("remote error");
    assert!(shown(err).contains("HTTP request failed"), "{err}");
    assert!(find(&els, "versions/remote-error/retry").is_some());
    assert!(find(&els, "versions/installed/26.9.1.1312").is_some());
    assert!(find(&els, "versions/installed/26.9.1.1312/default-badge").is_some());
}

#[test]
fn the_remove_scenes_open_the_guard_steps() {
    let els = tree("versions-remove-in-use", None);
    assert!(find(&els, "versions/remove-dialog/force").is_some());
    let list = find(&els, "versions/remove-dialog/in-use").expect("in-use list");
    assert_eq!(list["role"], "list");
    assert!(
        els.iter()
            .any(|e| e["role"] == "listitem" && shown(e) == "dev · /fixture/shop")
    );
    let els = tree("versions-remove-default", None);
    assert!(find(&els, "versions/remove-dialog/force").is_some());
    assert!(find(&els, "versions/remove-dialog/choose-default").is_some());
    let els = tree("versions-none-installed", None);
    assert!(find(&els, "versions/installed/empty").is_some());
    assert!(find(&els, "versions/default/use-latest").is_some());
    let els = tree("versions-installing", None);
    assert!(find(&els, "versions/available/26.10/spinner").is_some());
}

#[test]
fn installing_from_available_shows_the_job_then_rereads_installed() {
    let running = tree(
        "versions-install-start",
        Some(("versions-install-ok.json", "running")),
    );
    assert!(
        find(&running, "versions/available/26.10/spinner").is_some(),
        "the row spins while `local install 26.10 --json` runs"
    );
    assert!(find(&running, "versions/installed/26.10.1.1023").is_none());
    let indicator = find(&running, "jobs/indicator").expect("jobs indicator");
    assert_eq!(shown(indicator), "1 job in progress");

    let end = tree(
        "versions-install-start",
        Some(("versions-install-ok.json", "end")),
    );
    assert!(find(&end, "versions/available/26.10/spinner").is_none());
    assert!(
        find(&end, "versions/installed/26.10.1.1023").is_some(),
        "Installed was re-read"
    );
    let toast = find(&end, "toast/job-1").expect("toast");
    assert_eq!(shown(toast), "Installed 26.10.1.1023");
}
