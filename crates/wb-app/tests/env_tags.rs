//! WB-022's scripted walkthrough through the built `chwb` binary: on `env-tags-basic`, choosing
//! prod from `orders-prod`'s "Set environment…" menu tags it, its row shows the red badge, and
//! `env-tags.toml` is written under `WB_HOME`. Also: the env-tags scenes render with no
//! tags written.

use std::path::Path;
use std::process::Command;

const ORDERS_PROD: &str =
    "cloud-service:00000000-0000-4000-8000-000000000001:00000000-0000-4000-8000-000000000012";

fn workbench() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn elements(tree: &str) -> Vec<serde_json::Value> {
    let v: serde_json::Value = serde_json::from_str(tree).unwrap_or_else(|e| panic!("tree: {e}"));
    v["elements"].as_array().cloned().unwrap_or_default()
}

fn find<'a>(els: &'a [serde_json::Value], key: &str) -> Option<&'a serde_json::Value> {
    els.iter().find(|e| e["key"] == key)
}

/// Runs `chwb --scene SCENE [--script S] --tree OUT` with `WB_HOME` = `home`.
fn run(scene: &str, script: Option<&Path>, home: &Path) -> Vec<serde_json::Value> {
    let out = home.join("tree.json");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_chwb"));
    cmd.current_dir(workbench())
        .env("WB_HOME", home)
        .env_remove("WB_FAKE_CHCTL")
        .args(["--scene", scene, "--size", "1280x800"]);
    if let Some(s) = script {
        cmd.arg("--script").arg(s).args(["--at", "mark:end"]);
    }
    cmd.arg("--tree").arg(&out);
    let run = cmd.output().unwrap_or_else(|e| panic!("spawn chwb: {e}"));
    assert!(run.status.success(), "chwb failed: {run:?}");
    let text = std::fs::read_to_string(&out).unwrap_or_else(|e| panic!("read tree: {e}"));
    elements(&text)
}

fn temp_home(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("chwb-env-tags-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap_or_else(|e| panic!("mkdir: {e}"));
    d
}

#[test]
fn choosing_prod_from_the_menu_tags_the_row_and_writes_the_file() {
    let home = temp_home("walk");
    let row = format!("env_tags/row/{ORDERS_PROD}");
    // Before: a suggestion, no badge, no file.
    let before = run("env-tags-basic", None, &home);
    assert!(find(&before, &format!("{row}/env-suggest")).is_some());
    assert!(find(&before, &format!("{row}/env")).is_none());
    assert!(!home.join("env-tags.toml").exists());

    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/scripts/env-tags-set-prod.json");
    let after = run("env-tags-basic", Some(&script), &home);
    let badge = find(&after, &format!("{row}/env")).unwrap_or_else(|| panic!("no {row}/env"));
    assert_eq!(badge["label"], "prod");
    // WB-002's prod badge fill.
    let prod_fill = badge["fill"].as_str().unwrap_or_default().to_owned();
    assert!(!prod_fill.is_empty());
    assert!(find(&after, &format!("{row}/env-suggest")).is_none());
    assert!(find(&after, "env_tags/menu").is_none(), "the menu closed");
    let text = std::fs::read_to_string(home.join("env-tags.toml"))
        .unwrap_or_else(|e| panic!("env-tags.toml: {e}"));
    assert!(
        text.contains(&format!("\"{ORDERS_PROD}\" = \"prod\"")),
        "{text}"
    );
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn the_scenes_render_and_write_nothing() {
    for scene in [
        "env-tags-badges",
        "env-tags-menu",
        "env-tags-confirm-typed",
        "env-tags-remove-prod",
        "env-tags-empty",
        "env-tags-error",
    ] {
        let home = temp_home(scene);
        let els = run(scene, None, &home);
        assert!(find(&els, "env_tags/page").is_some(), "{scene}: no page");
        let want = match scene {
            "env-tags-menu" => "env_tags/menu",
            "env-tags-confirm-typed" => "env_tags/confirm/typed",
            "env-tags-remove-prod" => "env_tags/confirm",
            "env-tags-empty" => "env_tags/empty",
            "env-tags-error" => "env_tags/error",
            _ => "env_tags/group/cloud",
        };
        assert!(find(&els, want).is_some(), "{scene}: no {want}");
        assert!(!home.join("env-tags.toml").exists(), "{scene} wrote tags");
        let _ = std::fs::remove_dir_all(&home);
    }
}
