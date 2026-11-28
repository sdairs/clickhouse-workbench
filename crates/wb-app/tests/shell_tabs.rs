//! `--tree` assertions on the `shell-tabs` scene (WB-003), through the built `chwb` binary.

use std::process::Command;

/// One `--tree` dump of `scene`, as JSON.
fn tree(scene: &str) -> serde_json::Value {
    let out = std::env::temp_dir().join(format!("chwb-{scene}-tree-{}.json", std::process::id()));
    let run = Command::new(env!("CARGO_BIN_EXE_chwb"))
        .args(["--scene", scene, "--theme", "dark", "--size", "1280x800"])
        .arg("--tree")
        .arg(&out)
        .output()
        .unwrap_or_else(|e| panic!("spawn chwb: {e}"));
    assert!(run.status.success(), "chwb --tree failed: {run:?}");
    let text = std::fs::read_to_string(&out).unwrap_or_else(|e| panic!("read tree: {e}"));
    let _ = std::fs::remove_file(&out);
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("parse tree: {e}"))
}

/// Every element row in the tree, wherever the dump nests them.
fn rows(v: &serde_json::Value, out: &mut Vec<serde_json::Value>) {
    match v {
        serde_json::Value::Object(m) => {
            if m.contains_key("path") && m.contains_key("role") {
                out.push(v.clone());
            }
            m.values().for_each(|c| rows(c, out));
        }
        serde_json::Value::Array(a) => a.iter().for_each(|c| rows(c, out)),
        _ => {}
    }
}

fn key(e: &serde_json::Value) -> &str {
    e.get("key").and_then(|k| k.as_str()).unwrap_or("")
}

#[test]
fn shell_tabs_has_three_tabs_and_the_second_is_selected() {
    let mut all = Vec::new();
    rows(&tree("shell-tabs"), &mut all);
    let tabs: Vec<_> = all
        .iter()
        .filter(|e| {
            let k = key(e);
            k.strip_prefix("shell/tab/")
                .is_some_and(|id| !id.is_empty() && !id.contains('/'))
        })
        .collect();
    assert_eq!(
        tabs.len(),
        3,
        "tabs: {:?}",
        tabs.iter().map(|e| key(e)).collect::<Vec<_>>()
    );
    let selected: Vec<bool> = tabs
        .iter()
        .map(|e| {
            e.get("itemSelected")
                .and_then(|s| s.as_bool())
                .unwrap_or(false)
        })
        .collect();
    assert_eq!(selected, [false, true, false]);
    assert!(
        tabs.iter()
            .all(|e| e.get("role").and_then(|r| r.as_str()) == Some("tab"))
    );
    for k in [
        "shell/tabs",
        "shell/main",
        "shell/sidebar",
        "shell/dock",
        "shell/status-bar",
        "shell/status-bar/commands",
        "shell/status-bar/jobs",
        "shell/status-bar/terminal",
        "shell/inspector-toggle",
    ] {
        assert!(all.iter().any(|e| key(e) == k), "no {k}");
    }
    // UX v2: no permanent right inspector pane; detail overlay is closed by default.
    assert!(!all.iter().any(|e| key(e) == "inspector-pane"));
    assert!(!all.iter().any(|e| key(e) == "shell/inspector"));
}

#[test]
fn shell_empty_shows_every_empty_state() {
    let mut all = Vec::new();
    rows(&tree("shell-empty"), &mut all);
    for k in [
        // With no project open, UX v2's "New or open a project…" row is the sidebar's empty state.
        "sidebar-v2/projects/empty",
        "shell/main/empty",
        // UX v2: slim bottom status bar with live indicator, commands, jobs, and terminal toggle.
        "shell/status-bar",
        "live/indicator",
        "shell/status-bar/commands",
        "shell/status-bar/jobs",
        "shell/status-bar/terminal",
    ] {
        assert!(all.iter().any(|e| key(e) == k), "no {k}");
    }
    assert!(!all.iter().any(|e| key(e).starts_with("shell/tab/")));
    assert!(!all.iter().any(|e| key(e).starts_with("shell/dock/tab/")));
    assert!(!all.iter().any(|e| key(e) == "shell/inspector"));
}
