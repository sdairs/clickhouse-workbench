//! The palette through the built `chwb` binary (WB-009): `--tree` on `palette-targets`, and
//! `--script` runs whose keys carry physical codes, as a window sends them.

use std::path::Path;
use std::process::Command;

/// One `--tree` dump of `scene` (after `script`, at `at` seconds), as JSON.
fn tree(scene: &str, script: Option<&str>, at: Option<&str>) -> serde_json::Value {
    let tag = script.map_or(scene, |s| s.trim_end_matches(".json"));
    let out = std::env::temp_dir().join(format!("chwb-{tag}-tree-{}.json", std::process::id()));
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_chwb"));
    cmd.args(["--scene", scene, "--theme", "dark", "--size", "1280x800"]);
    if let Some(script) = script {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/scripts")
            .join(script);
        cmd.arg("--script").arg(path);
    }
    if let Some(at) = at {
        cmd.args(["--at", at]);
    }
    let run = cmd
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

fn all(v: &serde_json::Value) -> Vec<serde_json::Value> {
    let mut out = Vec::new();
    rows(v, &mut out);
    out
}

fn key(e: &serde_json::Value) -> &str {
    e.get("key").and_then(|k| k.as_str()).unwrap_or("")
}

/// An element's presented `[x, y, w, h]`.
fn rect(els: &[serde_json::Value], k: &str) -> Vec<f64> {
    let e = els
        .iter()
        .find(|e| key(e) == k)
        .unwrap_or_else(|| panic!("no {k}"));
    let r = e.get("rect").or_else(|| e.get("presented"));
    r.and_then(|r| r.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_f64()).collect())
        .unwrap_or_default()
}

#[test]
fn palette_targets_lists_the_three_m0_demo_services() {
    let els = all(&tree("palette-targets", None, None));
    let items: Vec<&str> = els
        .iter()
        .map(key)
        .filter(|k| k.starts_with("palette/item/"))
        .filter(|k| k.matches('/').count() == 3)
        .collect();
    let cloud: Vec<&&str> = items
        .iter()
        .filter(|k| k.starts_with("palette/item/targets/cloud-service:"))
        .collect();
    assert_eq!(cloud.len(), 3, "cloud rows: {items:?}");
    for name in ["analytics", "etl", "events"] {
        assert!(
            els.iter()
                .any(|e| e.get("role").and_then(|r| r.as_str()) == Some("option")
                    && e.get("label").and_then(|l| l.as_str()) == Some(name)),
            "no row for {name}"
        );
    }
    assert!(
        items.iter().all(|k| k.starts_with("palette/item/targets/")),
        "{items:?}"
    );
    for k in ["palette/root", "palette/input", "palette/list"] {
        assert!(els.iter().any(|e| key(e) == k), "no {k}");
    }
}

#[test]
fn every_palette_scene_shows_its_state() {
    let has = |scene: &str, k: &str| all(&tree(scene, None, None)).iter().any(|e| key(e) == k);
    assert!(has(
        "palette-open-empty",
        "palette/item/actions/shell.toggle-dock"
    ));
    assert!(has(
        "palette-actions",
        "palette/item/actions/shell.toggle-dock"
    ));
    assert!(has("palette-no-results", "palette/empty"));
    assert!(!has("palette-actions", "palette/empty"));
}

#[test]
fn a_script_opens_the_palette_and_toggles_the_dock() {
    let els = all(&tree(
        "shell-tabs",
        Some("palette-toggle-dock.json"),
        Some("2.0"),
    ));
    assert!(
        !els.iter().any(|e| key(e) == "palette/root"),
        "the palette stayed open"
    );
    let dock = rect(&els, "shell/dock");
    assert_eq!(dock.get(3).copied(), Some(240.0), "dock: {dock:?}");
}

#[test]
fn shift_cmd_b_toggles_the_sidebar_by_its_physical_key() {
    let before = all(&tree("shell-tabs", None, None));
    assert_eq!(rect(&before, "sidebar-pane").get(2).copied(), Some(260.0));
    let after = all(&tree(
        "shell-tabs",
        Some("sidebar-physical-key.json"),
        Some("1.5"),
    ));
    assert_eq!(rect(&after, "sidebar-pane").get(2).copied(), Some(0.0));
}

#[test]
fn typing_jobs_lists_the_job_actions() {
    let els = all(&tree("shell-tabs", Some("palette-jobs.json"), Some("1.0")));
    let mut items: Vec<&str> = els
        .iter()
        .map(key)
        .filter(|k| k.starts_with("palette/item/"))
        .filter(|k| k.matches('/').count() == 3)
        .collect();
    items.sort();
    assert_eq!(
        items,
        [
            "palette/item/actions/jobs.cancel-selected",
            "palette/item/actions/jobs.demo",
            "palette/item/actions/jobs.recheck",
            "palette/item/actions/jobs.show",
        ]
    );
}
