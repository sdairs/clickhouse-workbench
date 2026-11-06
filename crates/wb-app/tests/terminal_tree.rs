//! `--tree` on the terminal scenes (WB-041-B): every viewport row is a `terminal/row/<n>`
//! element labelled with its text, and the rows match the replayed fixture's grid.

use std::path::{Path, PathBuf};
use std::process::Command;

use wb_term::{BackendConfig, Replay, TermSize, alacritty};

fn workbench() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn tree(scene: &str) -> Vec<serde_json::Value> {
    let out = std::env::temp_dir().join(format!("chwb-{scene}-tree-{}.json", std::process::id()));
    let run = Command::new(env!("CARGO_BIN_EXE_chwb"))
        .current_dir(workbench())
        .env_remove("WB_FAKE_CHCTL")
        .args(["--scene", scene, "--tree"])
        .arg(&out)
        .output()
        .unwrap_or_else(|e| panic!("spawn chwb: {e}"));
    assert!(run.status.success(), "chwb --tree failed: {run:?}");
    let text = std::fs::read_to_string(&out).unwrap_or_default();
    let _ = std::fs::remove_file(&out);
    let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("tree: {e}"));
    v["elements"].as_array().cloned().unwrap_or_default()
}

/// The rows' labels in order, one per line, as `GridSnapshot::text` writes them.
fn grid(scene: &str) -> String {
    let els = tree(scene);
    let mut rows: Vec<(usize, String)> = els
        .iter()
        .filter_map(|e| {
            let k = e["key"].as_str()?;
            let n = k.strip_prefix("terminal/row/")?.parse().ok()?;
            Some((n, e["label"].as_str().unwrap_or("").to_owned()))
        })
        .collect();
    rows.sort();
    rows.dedup_by_key(|r| r.0);
    rows.iter().map(|(_, t)| format!("{t}\n")).collect()
}

fn fixture(name: &str, ext: &str) -> Vec<u8> {
    let p = workbench().join(format!("fixtures/vt/{name}.{ext}"));
    std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

#[test]
fn replayed_scenes_match_their_fixture_grids() {
    for (scene, name) in [
        ("terminal-shell-prompt", "shell-prompt"),
        ("terminal-tui-altscreen", "vim-session"),
        ("terminal-claude", "claude-startup"),
        ("terminal-wide-chars", "wide-chars"),
        ("terminal-selection", "shell-prompt"),
        ("terminal-exited", "shell-prompt"),
    ] {
        let want = String::from_utf8(fixture(name, "grid.txt")).unwrap_or_default();
        assert_eq!(grid(scene), want, "{scene}");
    }
}

#[test]
fn the_colours_scene_is_the_four_sgr_fixtures_in_a_row() {
    let bytes: Vec<u8> = ["sgr-16", "sgr-attrs", "sgr-truecolor", "sgr-256"]
        .iter()
        .flat_map(|n| fixture(n, "bin"))
        .collect();
    let mut b = alacritty(TermSize::cells(80, 28), BackendConfig::default());
    let (snap, _) = Replay::run(&bytes, b.as_mut());
    assert_eq!(grid("terminal-colors"), snap.text());
}

#[test]
fn the_exited_and_empty_states() {
    let els = tree("terminal-exited");
    assert!(
        els.iter()
            .any(|e| e["key"] == "terminal/exited" && e["label"] == "Process exited with code 1")
    );
    let els = tree("terminal-empty");
    for k in ["terminal/empty", "terminal/start"] {
        assert!(els.iter().any(|e| e["key"] == k), "no {k}");
    }
    let rows = grid("terminal-box-drawing");
    assert_eq!(rows.lines().count(), 11);
    assert!(rows.starts_with("┌──────────┬"));
}

/// WB-042: restored after a restart, the agent's tab is dormant with Start (no process, no
/// grid), and the shell's tab is listed beside it.
#[test]
fn the_dormant_agent_scene_waits_for_start() {
    let els = tree("dock-dormant-agent");
    let keys: Vec<&str> = els.iter().filter_map(|e| e["key"].as_str()).collect();
    let tabs: Vec<&str> = keys
        .iter()
        .copied()
        .filter(|k| {
            k.strip_prefix("terminal/tab/")
                .is_some_and(|rest| !rest.contains('/'))
        })
        .collect();
    assert_eq!(tabs.len(), 2, "{tabs:?}");
    assert!(keys.contains(&"terminal/dormant"), "{keys:?}");
    assert!(
        keys.iter()
            .any(|k| k.starts_with("terminal/dormant/") && k.ends_with("/start")),
        "no Start button"
    );
    assert!(
        !keys.contains(&"terminal/view"),
        "a dormant agent has a grid"
    );
}

/// WB-042: the dock scenes render their parts.
#[test]
fn the_dock_scenes_show_their_states() {
    for (scene, key) in [
        ("dock-terminal-tabs", "terminal/tabs"),
        ("dock-new-menu", "terminal/new-menu/list"),
        ("dock-find", "terminal/find/highlights"),
        ("dock-link-hover", "terminal/link-hover"),
        ("dock-close-confirm", "terminal/close-dialog"),
        ("dock-spawn-failed", "terminal/spawn-failed"),
    ] {
        let els = tree(scene);
        assert!(
            els.iter().any(|e| e["key"].as_str() == Some(key)),
            "{scene}: no {key}"
        );
    }
    let els = tree("dock-find");
    let count = els
        .iter()
        .find(|e| e["key"].as_str() == Some("terminal/find/count"))
        .and_then(|e| e["label"].as_str())
        .unwrap_or_default();
    assert_eq!(count, "2 of 3");
    let els = tree("dock-link-hover");
    let help = els
        .iter()
        .find(|e| e["key"].as_str() == Some("terminal/link-hover"))
        .map(|e| e.to_string())
        .unwrap_or_default();
    assert!(
        help.contains("https://console.example.com/services"),
        "{help}"
    );
}
