//! `WB_FAKE_CHCTL` through the built `chwb` binary (WB-005, WB-006): a scenario's inventory lands
//! in the headless tree, the default is `empty.toml`, and an invalid scenario exits 2.

use std::path::Path;
use std::process::{Command, Output};

fn workbench() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Runs `chwb --tree` with `WB_FAKE_CHCTL` set to `scenario` (or removed), returning the run and
/// the tree.
fn tree(tag: &str, scenario: Option<&str>) -> (Output, String) {
    let out = std::env::temp_dir().join(format!("chwb-{tag}-tree-{}.json", std::process::id()));
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_chwb"));
    cmd.current_dir(workbench()).arg("--tree").arg(&out);
    match scenario {
        Some(s) => cmd.env("WB_FAKE_CHCTL", s),
        None => cmd.env_remove("WB_FAKE_CHCTL"),
    };
    let run = cmd.output().unwrap_or_else(|e| panic!("spawn chwb: {e}"));
    let tree = std::fs::read_to_string(&out).unwrap_or_default();
    let _ = std::fs::remove_file(&out);
    (run, tree)
}

/// The `services/status` element's label in a `--tree` dump.
fn status_label(tree: &str) -> String {
    let v: serde_json::Value = serde_json::from_str(tree).unwrap_or_else(|e| panic!("tree: {e}"));
    let els = v["elements"].as_array().cloned().unwrap_or_default();
    els.iter()
        .find(|e| e["key"] == "services/status")
        .and_then(|e| e["label"].as_str())
        .unwrap_or_else(|| panic!("no services/status label in the tree"))
        .to_owned()
}

#[test]
fn m0_demo_scenario_lands_in_the_tree() {
    let (run, tree) = tree("m0", Some("fixtures/scenarios/m0-demo.toml"));
    assert!(
        run.status.success(),
        "chwb --tree on m0-demo failed: {run:?}"
    );
    let label = status_label(&tree);
    // The watched project is chwb's cwd, so acme's running `default` from the global list is a
    // seventh target next to the cwd's two ClickHouse servers, Postgres and three services.
    assert_eq!(
        label, "Inventory: 7 targets, 4 running · Cloud: Acme Example",
        "{label}"
    );
}

#[test]
fn headless_default_is_the_empty_scenario() {
    let (run, tree) = tree("empty", None);
    assert!(run.status.success(), "chwb --tree failed: {run:?}");
    assert_eq!(status_label(&tree), "Inventory: 0 targets, 0 running");
}

#[test]
fn an_invalid_scenario_exits_2() {
    let dir = std::env::temp_dir().join(format!("chwb-bad-scenario-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("mkdir: {e}"));
    let bad = dir.join("bad.toml");
    std::fs::write(
        &bad,
        "name = \"bad\"\n[[rule]]\nargv = [\"x\"]\nstdout = \"missing.json\"\n",
    )
    .unwrap_or_else(|e| panic!("write: {e}"));
    for scenario in [bad.display().to_string(), "no-such-scenario".to_owned()] {
        let (run, _) = tree("bad", Some(&scenario));
        assert_eq!(run.status.code(), Some(2), "{scenario}: {run:?}");
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert!(stderr.contains("WB_FAKE_CHCTL"), "{stderr}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
