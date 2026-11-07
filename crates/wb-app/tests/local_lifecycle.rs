//! WB-013 through the built `chwb` binary: `--tree` on the lifecycle scenes, and the scripted
//! Start walkthrough (`tests/scripts/local-start-ok.json`) asserted at its marks.
#![allow(clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::process::Command;

fn workbench() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// `chwb --scene SCENE [--script S --at mark:M] --tree OUT`, its elements.
fn tree(scene: &str, script: Option<(&str, &str)>) -> Vec<serde_json::Value> {
    let out = std::env::temp_dir().join(format!(
        "chwb-{scene}-{}-{}.json",
        script.map_or("still", |s| s.1),
        std::process::id()
    ));
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_chwb"));
    cmd.current_dir(workbench())
        .env_remove("WB_FAKE_CHCTL")
        .env_remove("WB_HOME")
        .args(["--scene", scene, "--size", "1280x800"]);
    if let Some((file, mark)) = script {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/scripts")
            .join(file);
        cmd.arg("--script")
            .arg(path)
            .args(["--at", &format!("mark:{mark}")]);
    }
    let run = cmd
        .arg("--tree")
        .arg(&out)
        .output()
        .unwrap_or_else(|e| panic!("spawn chwb: {e}"));
    assert!(run.status.success(), "chwb failed: {run:?}");
    let text = std::fs::read_to_string(&out).unwrap_or_default();
    let _ = std::fs::remove_file(&out);
    let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("tree: {e}"));
    v["elements"].as_array().cloned().unwrap_or_default()
}

fn find<'a>(els: &'a [serde_json::Value], key: &str) -> Option<&'a serde_json::Value> {
    els.iter().find(|e| e["key"] == key)
}

fn shown(e: &serde_json::Value) -> &str {
    e["label"]
        .as_str()
        .or_else(|| e["text"].as_str())
        .unwrap_or_default()
}

fn has_text(els: &[serde_json::Value], f: impl Fn(&str) -> bool) -> bool {
    els.iter().any(|e| e["text"].as_str().is_some_and(&f))
}

const DEV_ROW: &str = "local_servers/row/local-clickhouse:%2Ffixture%2Facme:dev";

#[test]
fn starting_dev_on_latest_walks_from_the_dialog_to_a_green_row() {
    let script = "local-start-ok.json";
    let typed = tree("local-start-ok", Some((script, "typed")));
    let preview = find(&typed, "local_lifecycle/start/preview").expect("preview");
    assert_eq!(
        shown(preview),
        "clickhousectl local clickhouse start dev --version latest --json"
    );
    assert!(find(&typed, DEV_ROW).is_none(), "no dev yet");

    let running = tree("local-start-ok", Some((script, "running")));
    assert!(find(&running, "local_lifecycle/start/running").is_some());
    let indicator = find(&running, "jobs/indicator").expect("jobs indicator");
    assert_eq!(shown(indicator), "1 job in progress");

    let end = tree("local-start-ok", Some((script, "end")));
    assert!(
        find(&end, "local_lifecycle/start").is_none(),
        "success closes it"
    );
    let dot = find(&end, &format!("{DEV_ROW}/dot")).expect("dev row");
    assert_eq!(shown(dot), "running");
    let toast = find(&end, "toast/job-1").expect("toast");
    assert_eq!(shown(toast), "Started dev");
}

#[test]
fn a_version_not_installed_shows_its_install_step_in_jobs() {
    let els = tree("local-start-installs", None);
    let row = find(&els, "jobs/row/1").expect("job row");
    assert!(shown(row).ends_with(": running"), "{row}");
    assert!(has_text(&els, |t| t == "Install 25.12"), "the current step");
    assert!(find(&els, "jobs/row/1/cancel").is_some());
}

#[test]
fn a_partial_stop_all_is_partly_failed_and_names_the_entry() {
    let els = tree("local-stop-all-partial", None);
    let toast = find(&els, "toast/job-1").expect("toast");
    assert!(shown(toast).ends_with("partly failed"), "{toast}");
    assert_eq!(toast["role"], "status");
    assert!(has_text(&els, |t| t.starts_with("dev: ")), "dev's error");
    assert!(
        !has_text(&els, |t| t.starts_with("default: ")),
        "default stopped"
    );
}

#[test]
fn the_error_scenes_put_each_envelope_where_it_belongs() {
    let els = tree("local-start-port-in-use", None);
    assert!(find(&els, "local_lifecycle/start/http-port/error").is_some());
    assert!(find(&els, "local_lifecycle/start/http-port/auto").is_some());
    assert!(find(&els, "local_lifecycle/start/tcp-port/error").is_none());
    let els = tree("local-dotenv-not-running", None);
    let b = find(&els, "local_lifecycle/dotenv/start-first").expect("start first");
    assert_eq!(shown(b), "Start dev first");
    let els = tree("local-dotenv-done", None);
    assert!(find(&els, "local_lifecycle/inspector/var/CLICKHOUSE_PORT").is_some());
    let toast = find(&els, "toast/job-1").expect("toast");
    assert_eq!(shown(toast), "Wrote .env.local");
}

#[test]
fn the_dialog_and_confirm_scenes_render_their_controls() {
    let els = tree("local-start-dialog", None);
    for part in [
        "name",
        "version",
        "http-port",
        "tcp-port",
        "config",
        "advanced",
        "preview",
        "submit",
    ] {
        assert!(
            find(&els, &format!("local_lifecycle/start/{part}")).is_some(),
            "no {part}"
        );
    }
    let els = tree("local-remove-confirm", None);
    let dialog = find(&els, "env_tags/confirm-dialog").expect("confirm");
    assert_eq!(shown(dialog), "Remove test?");
    assert!(find(&els, "env_tags/confirm/ok").is_some());
}
