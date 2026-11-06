#![allow(clippy::expect_used)]
//! WB-011 through the built `chwb` binary: on `projects-two`, opening billing then acme and
//! switching back to billing refreshes billing at once (its list's second answer shows well
//! before the 5 s cadence), and the scene with recents renders the missing one disabled.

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

/// `chwb --scene SCENE [--script S --at mark:M] --tree OUT`, with `WB_HOME` = a temp dir.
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

/// The accessibility node keyed `key`.
fn node<'a>(n: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
    if n["key"] == key {
        return Some(n);
    }
    n["children"].as_array()?.iter().find_map(|c| node(c, key))
}

fn section(path: &str) -> String {
    format!("projects/section/{}", project_id(Path::new(path)))
}

/// WB-012's row of server `name` in project `path` (`local_servers/row/<target key>`).
fn server_row(path: &str, name: &str) -> String {
    let id = wb_core::TargetId::LocalClickHouse {
        project: path.into(),
        name: name.into(),
    };
    format!("local_servers/row/{}", id.key())
}

#[test]
fn switching_project_refreshes_it_at_once() {
    // WB-012's rows: billing's first list has `billing` only, its second adds `reports`.
    let reports = server_row("/fixture/billing", "reports");
    let before = tree(
        "two",
        "projects-none",
        Some(("projects-switch.json", "two-open")),
    );
    assert_eq!(
        label(&before, "projects/picker").as_deref(),
        Some("Project")
    );
    assert!(label(&before, &server_row("/fixture/acme", "default")).is_some());
    assert!(label(&before, &server_row("/fixture/acme", "dev")).is_some());
    assert!(label(&before, &server_row("/fixture/billing", "billing")).is_some());
    assert!(label(&before, &reports).is_none());
    assert!(label(&before, &format!("{}/active", section("/fixture/acme"))).is_some());

    let after = tree(
        "switch",
        "projects-none",
        Some(("projects-switch.json", "end")),
    );
    assert!(
        label(&after, &reports).is_some(),
        "billing was not refreshed on switch"
    );
    assert!(label(&after, &format!("{}/active", section("/fixture/billing"))).is_some());
    assert!(label(&after, &format!("{}/active", section("/fixture/acme"))).is_none());
    assert!(
        label(&after, "projects/picker/list").is_none(),
        "the picker closed"
    );
    // The active project's section moved to the top.
    let y = |k: &str| {
        after["elements"]
            .as_array()
            .and_then(|els| els.iter().find(|e| e["key"] == k))
            .and_then(|e| e["rect"][1].as_f64())
            .unwrap_or_else(|| panic!("no {k}"))
    };
    assert!(y(&section("/fixture/billing")) < y(&section("/fixture/acme")));
}

#[test]
fn a_missing_recent_renders_disabled_and_removable() {
    let t = tree("recents", "projects-three-open-with-recents", None);
    let id = project_id(Path::new("/fixture/old-demo"));
    let key = format!("projects/picker/recent/{id}");
    let a11y = &t["accessibility"];
    let missing = node(a11y, &key).unwrap_or_else(|| panic!("no {key}"));
    assert_eq!(missing["name"], "/fixture/old-demo");
    assert_eq!(missing["description"], "missing");
    let states = missing["states"].as_array().cloned().unwrap_or_default();
    assert!(states.iter().any(|s| s == "disabled"), "{missing}");
    let remove = node(a11y, &format!("{key}/remove")).expect("Remove from recents");
    assert_eq!(remove["name"], "Remove from recents");
    let present = node(
        a11y,
        &format!(
            "projects/picker/recent/{}",
            project_id(Path::new("/fixture/archive"))
        ),
    )
    .expect("the archive recent");
    assert!(
        present["states"]
            .as_array()
            .is_none_or(|s| !s.iter().any(|x| x == "disabled"))
    );
    // Three open projects, acme active and checked.
    let acme = node(
        a11y,
        &format!(
            "projects/picker/item/{}",
            project_id(Path::new("/fixture/acme"))
        ),
    )
    .expect("acme");
    let states = acme["states"].as_array().cloned().unwrap_or_default();
    assert!(states.iter().any(|s| s == "checked"));
    for p in ["/fixture/acme", "/fixture/billing", "/fixture/scratch"] {
        assert!(label(&t, &section(p)).is_some(), "no section for {p}");
    }
}
