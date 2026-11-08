//! `--tree` assertions on WB-044's scenes, through the built `chwb` binary: the action toast
//! (with Undo) over an open, unrun query tab, and the settings tab's status and sessions.

use std::process::Command;

fn tree(scene: &str) -> String {
    let out = std::env::temp_dir().join(format!("chwb-{scene}-tree-{}.json", std::process::id()));
    let run = Command::new(env!("CARGO_BIN_EXE_chwb"))
        .args(["--scene", scene, "--size", "1280x800"])
        .arg("--tree")
        .arg(&out)
        .output()
        .unwrap_or_else(|e| panic!("spawn chwb: {e}"));
    assert!(run.status.success(), "chwb --tree failed: {run:?}");
    let t = std::fs::read_to_string(&out).unwrap_or_else(|e| panic!("read tree: {e}"));
    let _ = std::fs::remove_file(&out);
    t
}

#[test]
fn action_toast_shows_undo_over_an_unrun_query_tab() {
    let t = tree("bridge-action-toast");
    for needle in [
        "toast/bridge-1",
        "toast/bridge-1/action",
        // The title's last space is non-breaking, so "tab" never wraps alone (FU-19).
        "Claude Code · acme opened a query\u{a0}tab",
        "query/editor",
        "CREATE TABLE analytics.events_hourly",
        "results/empty",
    ] {
        assert!(t.contains(needle), "no {needle} in the tree");
    }
}

#[test]
fn settings_tree_has_status_sessions_and_toggles() {
    let t = tree("bridge-settings-listening");
    for needle in [
        "bridge/status",
        "Bridge: listening",
        "bridge/session/3f6c1e2a-claude",
        "bridge/prod-rows/8b0d4c7e-codex",
        "bridge/context-file",
        "/fixture/wb-home/bridge.sock",
    ] {
        assert!(t.contains(needle), "no {needle} in the tree");
    }
    let c = tree("bridge-settings-conflict");
    assert!(c.contains("Bridge: owned by another instance"));
    assert!(c.contains("bridge/sessions-empty"));
}
