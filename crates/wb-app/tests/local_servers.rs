#![allow(clippy::expect_used)]
//! WB-012 through the built `chwb` binary: `--tree` of the local servers scenes (`/fixture/acme`
//! open, fake folders).

use std::path::Path;
use std::process::Command;

use wb_core::TargetId;
use wb_core::projects::project_id;

fn workbench() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// `chwb --scene SCENE --tree OUT`, with `WB_HOME` = a temp dir.
fn tree(scene: &str) -> serde_json::Value {
    let home =
        std::env::temp_dir().join(format!("chwb-local-servers-{scene}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap_or_else(|e| panic!("mkdir: {e}"));
    let out = home.join("tree.json");
    let run = Command::new(env!("CARGO_BIN_EXE_chwb"))
        .current_dir(workbench())
        .env("WB_HOME", &home)
        .env_remove("WB_FAKE_CHCTL")
        .args(["--scene", scene, "--size", "1280x800", "--tree"])
        .arg(&out)
        .output()
        .unwrap_or_else(|e| panic!("spawn chwb: {e}"));
    assert!(run.status.success(), "chwb failed: {run:?}");
    let text = std::fs::read_to_string(&out).unwrap_or_else(|e| panic!("read tree: {e}"));
    let _ = std::fs::remove_dir_all(&home);
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("tree: {e}"))
}

fn element<'a>(t: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
    t["elements"].as_array()?.iter().find(|e| e["key"] == key)
}

fn label(t: &serde_json::Value, key: &str) -> Option<String> {
    let e = element(t, key)?;
    e["label"]
        .as_str()
        .or(e["text"].as_str())
        .map(str::to_owned)
}

/// The texts drawn inside the element keyed `key`.
fn texts_in(t: &serde_json::Value, key: &str) -> Vec<String> {
    let r = element(t, key)
        .map(|e| e["rect"].clone())
        .unwrap_or_else(|| panic!("no {key}"));
    let f = |v: &serde_json::Value, i: usize| v[i].as_f64().unwrap_or(0.0);
    let (x0, y0, w, h) = (f(&r, 0), f(&r, 1), f(&r, 2), f(&r, 3));
    t["elements"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|e| e["role"] == "text")
        .filter(|e| {
            let (x, y) = (f(&e["rect"], 0), f(&e["rect"], 1));
            x >= x0 && x < x0 + w && y >= y0 && y < y0 + h
        })
        .filter_map(|e| e["text"].as_str().map(str::to_owned))
        .collect()
}

fn y(t: &serde_json::Value, key: &str) -> f64 {
    element(t, key)
        .and_then(|e| e["rect"][1].as_f64())
        .unwrap_or_else(|| panic!("no {key}"))
}

fn id(project: &str, name: &str) -> TargetId {
    TargetId::LocalClickHouse {
        project: project.into(),
        name: name.into(),
    }
}

fn row(project: &str, name: &str) -> String {
    format!("local_servers/row/{}", id(project, name).key())
}

fn global(project: &str, name: &str) -> String {
    format!("local_servers/global/{}", id(project, name).key())
}

const ACME: &str = "/fixture/acme";

#[test]
fn mixed_shows_default_running_then_test_stopped() {
    let t = tree("local-servers-mixed");
    let section = format!("projects/section/{}", project_id(Path::new(ACME)));
    assert_eq!(
        label(&t, &section).as_deref(),
        Some("Local · /fixture/acme")
    );
    let (d, s) = (row(ACME, "default"), row(ACME, "test"));
    assert!(y(&t, &d) < y(&t, &s), "default first");
    assert_eq!(label(&t, &format!("{d}/dot")).as_deref(), Some("running"));
    assert_eq!(label(&t, &format!("{s}/dot")).as_deref(), Some("stopped"));
    assert!(
        texts_in(&t, &d).iter().any(|x| x == "26.9"),
        "default shows 26.9"
    );
    assert!(
        !texts_in(&t, &s).iter().any(|x| x.contains('.')),
        "test is stopped: no version"
    );
    // `default` is selected: the inspector shows its URL.
    assert_eq!(
        label(&t, "local_servers/inspector/url/text").as_deref(),
        Some("http://localhost:8123")
    );
}

#[test]
fn global_lists_other_projects_and_not_the_open_ones() {
    let t = tree("local-servers-global");
    assert!(element(&t, &row(ACME, "default")).is_some());
    assert!(
        element(&t, &global(ACME, "default")).is_none(),
        "acme's server is not repeated under all projects"
    );
    let billing = global("/fixture/billing", "billing");
    assert!(element(&t, &billing).is_some(), "no {billing}");
    assert!(y(&t, "local_servers/section/global") < y(&t, &billing));
    for name in ["agent-test", "default"] {
        assert!(element(&t, &global("/fixture/scratch", name)).is_some());
    }
}

#[test]
fn error_keeps_the_rows_dimmed_with_a_footer() {
    let t = tree("local-servers-error");
    let stale = format!("local_servers/stale/{}", project_id(Path::new(ACME)));
    assert!(element(&t, &stale).is_some(), "no {stale}");
    for name in ["default", "test"] {
        let e = element(&t, &row(ACME, name)).unwrap_or_else(|| panic!("no {name} row"));
        let o = e["opacity"].as_f64().unwrap_or(1.0);
        assert!(o < 0.6, "{name} not dimmed: {o}");
    }
    // FU-18 11: the human message in the stale note's envelope.
    assert!(element(&t, "local_servers/inspector/stale").is_some());
    let texts = texts_in(&t, "local_servers/inspector/stale");
    assert!(
        texts.iter().any(|x| x == "Local I/O operation failed"),
        "{texts:?}"
    );
}

#[test]
fn the_menu_disables_copy_url_on_a_stopped_server() {
    let t = tree("local-servers-menu");
    assert!(element(&t, "local_servers/menu").is_some());
    let a11y = &t["accessibility"];
    let items: Vec<&serde_json::Value> = {
        fn all<'a>(n: &'a serde_json::Value, out: &mut Vec<&'a serde_json::Value>) {
            if n["role"] == "menu-item" {
                out.push(n);
            }
            for c in n["children"].as_array().into_iter().flatten() {
                all(c, out);
            }
        }
        let mut v = Vec::new();
        all(a11y, &mut v);
        v
    };
    let names: Vec<&str> = items.iter().filter_map(|i| i["name"].as_str()).collect();
    for want in ["Show details", "Copy HTTP URL", "Copy command"] {
        assert!(names.contains(&want), "{names:?}");
    }
    // The menu is on the stopped `test`: of the reads only "Copy HTTP URL" is disabled, and of
    // WB-013's lifecycle actions those that need a running server.
    let off = ["Copy HTTP URL", "Stop", "Write .env…"];
    for i in &items {
        let states = i["states"].as_array().cloned().unwrap_or_default();
        let disabled = states.iter().any(|s| s == "disabled");
        let name = i["name"].as_str().unwrap_or_default();
        assert_eq!(disabled, off.contains(&name), "{i}");
    }
    for want in ["Start", "Remove…"] {
        assert!(names.contains(&want), "{names:?}");
    }
}
