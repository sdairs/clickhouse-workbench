#![allow(clippy::expect_used)]
//! UX v2 Projects through the built `chwb` binary: opening billing then acme and switching back
//! to billing via the sidebar refreshes billing at once, and the New/Open Project dialog shows
//! recent folders with missing ones marked and removable.

use std::path::Path;
use std::process::Command;

use wb_core::projects::project_id;

fn workbench() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn temp_home(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("chwb-projects-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap_or_else(|e| panic!("mkdir: {e}"));
    d
}

fn tree(tag: &str, scene: &str, script: Option<(&str, &str)>) -> serde_json::Value {
    let home = temp_home(tag);
    let out = home.join("tree.json");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_chwb"));
    cmd.current_dir(workbench())
        .env("WB_HOME", &home)
        .env_remove("WB_FAKE_CHCTL")
        .args(["--scene", scene, "--size", "1280x800"]);
    if let Some((s, mark)) = script {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/scripts")
            .join(s);
        cmd.arg("--script")
            .arg(path)
            .args(["--at", &format!("mark:{mark}")]);
    }
    cmd.arg("--tree").arg(&out);
    let run = cmd.output().unwrap_or_else(|e| panic!("spawn chwb: {e}"));
    assert!(run.status.success(), "chwb failed: {run:?}");
    let text = std::fs::read_to_string(&out).unwrap_or_else(|e| panic!("read tree: {e}"));
    let _ = std::fs::remove_dir_all(&home);
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("tree: {e}"))
}

fn label(tree: &serde_json::Value, key: &str) -> Option<String> {
    tree["elements"]
        .as_array()?
        .iter()
        .find(|e| e["key"] == key)
        .and_then(|e| e["label"].as_str().or(e["text"].as_str()))
        .map(str::to_owned)
}

fn has(tree: &serde_json::Value, key: &str) -> bool {
    tree["elements"]
        .as_array()
        .is_some_and(|els| els.iter().any(|e| e["key"] == key))
}

fn project_row(path: &str) -> String {
    format!("sidebar-v2/project/{}", project_id(Path::new(path)))
}

fn server_row(path: &str, name: &str) -> String {
    let id = wb_core::TargetId::LocalClickHouse {
        project: path.into(),
        name: name.into(),
    };
    format!("sidebar-v2/local/{}", id.key())
}

#[test]
fn switching_project_refreshes_it_at_once() {
    let reports = server_row("/fixture/billing", "reports");
    let before = tree(
        "two",
        "projects-none",
        Some(("projects-switch.json", "two-open")),
    );
    assert!(!has(&before, "projects/picker"));
    assert!(label(&before, &server_row("/fixture/acme", "default")).is_some());
    assert!(label(&before, &server_row("/fixture/acme", "dev")).is_some());
    assert!(label(&before, &server_row("/fixture/billing", "billing")).is_some());
    assert!(label(&before, &reports).is_none());

    let after = tree(
        "switch",
        "projects-none",
        Some(("projects-switch.json", "end")),
    );
    assert!(
        label(&after, &reports).is_some(),
        "billing was not refreshed on switch"
    );
    assert!(has(&after, &project_row("/fixture/billing")));
    assert!(has(&after, &project_row("/fixture/acme")));
}

#[test]
fn a_missing_recent_renders_removable_in_the_new_project_dialog() {
    let t = tree("recents", "projects-three-open-with-recents", None);
    let missing_id = project_id(Path::new("/fixture/old-demo"));
    let missing_key = format!("sidebar-v2/new-project/recent/{missing_id}");
    assert!(has(&t, &missing_key), "no {missing_key}");
    assert!(has(&t, &format!("{missing_key}/remove")));

    let archive_id = project_id(Path::new("/fixture/archive"));
    let archive_key = format!("sidebar-v2/new-project/recent/{archive_id}");
    assert!(has(&t, &archive_key), "no {archive_key}");

    for p in ["/fixture/acme", "/fixture/billing", "/fixture/scratch"] {
        assert!(has(&t, &project_row(p)), "no project row for {p}");
    }
}
