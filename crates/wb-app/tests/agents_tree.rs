//! `--tree` assertions on WB-045's scenes, through the built `chwb` binary: the AGENTS rows in
//! their four states, the profile menu with detection, the skills offer and a missing harness.

mod common;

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

/// The scenes' fixed session ids (`agents::scenes::sid`).
fn row(n: u32) -> String {
    format!("agents/row/5e550000-0000-4000-8000-{n:012}")
}

#[test]
fn sidebar_rows_show_running_waiting_and_exited() {
    let t = tree("agents-sidebar-states");
    for needle in [
        "agents/section",
        "Claude Code · acme",
        "Codex · acme",
        "OpenCode · acme",
        "ClickCode · acme",
        "needs input",
        "exited 1",
    ] {
        assert!(t.contains(needle), "no {needle} in the tree");
    }
    let v: serde_json::Value =
        serde_json::from_str(&t).unwrap_or_else(|e| panic!("parse tree: {e}"));
    let paths: Vec<String> = v["elements"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| e["path"].as_str())
        .map(common::decode_path)
        .collect();
    for n in 1..=4 {
        let k = format!("{}/avatar/status", row(n));
        let tail = format!("/{k}");
        assert!(
            paths.iter().any(|p| p.ends_with(&tail) || p == &k),
            "no {k} in the tree"
        );
    }
}

#[test]
fn menu_offer_and_missing_scenes() {
    let m = tree("agents-menu-detected");
    for needle in [
        "agents/menu",
        "agents/profile/claude-code",
        "Claude Code, 2.0.14",
        "Codex, 0.46.0",
        "ClickCode, Not installed",
        "OpenCode, Not installed",
        "Install…",
        "agents/profile/login",
    ] {
        assert!(m.contains(needle), "no {needle} in the menu tree");
    }
    let o = tree("agents-skills-offer");
    for needle in [
        "agents/skills-offer/install",
        "agents/skills-offer/global",
        "clickhousectl skills --agent claude",
        "clickhousectl skills --agent claude --global",
    ] {
        assert!(o.contains(needle), "no {needle} in the offer tree");
    }
    assert!(!o.contains("--json"), "the shown command drops --json");
    let x = tree("agents-missing-binary");
    assert!(x.contains("agents/missing/codex/choose"));
    assert!(x.contains("Codex isn't installed"));
}
