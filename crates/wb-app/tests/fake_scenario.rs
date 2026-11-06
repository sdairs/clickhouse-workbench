//! `WB_FAKE_CHCTL=fixtures/scenarios/m0-demo.toml chwb --tree t.json` exits 0 (WB-005).

use std::path::Path;
use std::process::Command;

#[test]
fn m0_demo_scenario_renders_a_tree() {
    let workbench = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = std::env::temp_dir().join(format!("chwb-m0-tree-{}.json", std::process::id()));
    let run = Command::new(env!("CARGO_BIN_EXE_chwb"))
        .current_dir(&workbench)
        .env("WB_FAKE_CHCTL", "fixtures/scenarios/m0-demo.toml")
        .arg("--tree")
        .arg(&out)
        .output()
        .unwrap_or_else(|e| panic!("spawn chwb: {e}"));
    let tree = std::fs::read_to_string(&out);
    let _ = std::fs::remove_file(&out);
    assert!(
        run.status.success(),
        "chwb --tree on m0-demo failed: {run:?}"
    );
    assert!(tree.is_ok_and(|t| !t.is_empty()), "no tree written");
}
