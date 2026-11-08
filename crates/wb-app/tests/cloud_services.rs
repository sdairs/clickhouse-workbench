#![allow(clippy::expect_used)]
//! WB-017's `--tree` assertions through the built `chwb` binary: the mixed rows (details and
//! warehouse indentation), the stale org (rows kept, dimmed, the footer), the Overview's
//! endpoints, open IPs and command, and the scripted wake (`cloud-service-awaking-start`: the pill
//! goes idle → awaking → running while the page is open).

use std::path::{Path, PathBuf};
use std::process::Command;

const ORG: &str = "00000000-0000-4000-8000-000000000001";

fn workbench() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn row(id: &str) -> String {
    format!("cloud_services/row/cloud-service:{ORG}:00000000-0000-4000-8000-00000000000{id}")
}

fn out_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("chwb-cloud-services-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap_or_else(|e| panic!("mkdir: {e}"));
    d
}

/// `--tree` of `scene`, optionally under `script` at `at`.
fn tree(scene: &str, script: Option<&str>, at: &str, dir: &Path) -> Vec<serde_json::Value> {
    let out = dir.join(format!("{scene}-{}.json", at.replace([':', '+', '.'], "-")));
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_chwb"));
    cmd.current_dir(workbench())
        .env_remove("WB_FAKE_CHCTL")
        .env("WB_HOME", dir)
        .args(["--scene", scene, "--size", "1280x800"]);
    if let Some(s) = script {
        cmd.arg("--script").arg(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/scripts")
                .join(s),
        );
    }
    let run = cmd
        .args(["--at", at, "--tree"])
        .arg(&out)
        .output()
        .unwrap_or_else(|e| panic!("spawn chwb: {e}"));
    assert!(run.status.success(), "chwb failed: {run:?}");
    let text = std::fs::read_to_string(&out).unwrap_or_else(|e| panic!("read tree: {e}"));
    let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}"));
    v["elements"].as_array().cloned().unwrap_or_default()
}

fn find<'a>(els: &'a [serde_json::Value], key: &str) -> Option<&'a serde_json::Value> {
    els.iter().find(|e| e["key"] == key)
}

/// Every label and text at or under `key`.
fn shown(els: &[serde_json::Value], key: &str) -> Option<String> {
    let path = find(els, key)?["path"].as_str()?.to_owned();
    let words: Vec<String> = els
        .iter()
        .filter(|e| {
            e["path"]
                .as_str()
                .is_some_and(|p| p == path || p.starts_with(&format!("{path}/")))
        })
        .flat_map(|e| [e["label"].as_str(), e["text"].as_str()])
        .flatten()
        .map(str::to_owned)
        .collect();
    Some(words.join(" "))
}

fn left_of_label(els: &[serde_json::Value], row_key: &str) -> f64 {
    let path = find(els, row_key).expect("row")["path"]
        .as_str()
        .expect("path")
        .to_owned();
    els.iter()
        .find(|e| e["path"].as_str() == Some(&format!("{path}/label")))
        .and_then(|e| e["rect"][0].as_f64())
        .expect("label rect")
}

#[test]
fn mixed_rows_details_and_warehouse_indentation() {
    let dir = out_dir("mixed");
    let els = tree("cloud-services-mixed", None, "0.2", &dir);
    // FU-21: one ClickHouse Cloud section, the organization a row in it, active.
    let section = shown(&els, "cloud_services/section").unwrap_or_default();
    assert!(section.contains("ClickHouse Cloud"), "{section}");
    let org = shown(&els, &format!("cloud_services/org/{ORG}")).unwrap_or_default();
    assert!(org.contains("Acme Example"), "{org}");
    assert!(find(&els, &format!("cloud_services/org/{ORG}/active")).is_some());
    for (id, name, detail) in [
        ("5", "prod-eu", "25.8"),
        // FU-12 1: no room for the whole detail beside the name, so its first part, whole.
        ("6", "prod-eu-reader", "25.8"),
        ("7", "staging", "idle"),
        ("8", "archive", "stopped"),
        ("9", "new-ingest", "provisioning"),
        ("a", "legacy", "hibernating"),
    ] {
        let r = shown(&els, &row(id)).unwrap_or_else(|| panic!("no row {name}"));
        assert!(r.contains(name) && r.contains(detail), "{name}: {r}");
        assert!(
            !r.contains("·…"),
            "{name}: a detail is never cut mid-part: {r}"
        );
    }
    assert!(left_of_label(&els, &row("6")) > left_of_label(&els, &row("5")));
    assert_eq!(
        left_of_label(&els, &row("7")),
        left_of_label(&els, &row("5"))
    );
    // The provisioning row is busy: its dot is the shared transition glyph, with no trailing
    // spinner (FU-11 item 15); prod-eu's Cloud tag `env=prod` is its badge, solid (FU-18 2).
    let busy = shown(&els, &row("9")).unwrap_or_default();
    assert!(
        busy.contains("transition") && !busy.contains("Loading"),
        "{busy}"
    );
    assert!(find(&els, &format!("{}/env", row("5"))).is_some());
    assert!(find(&els, &format!("{}/env-suggest", row("5"))).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stale_org_keeps_dimmed_rows_and_a_footer() {
    let dir = out_dir("stale");
    let els = tree("cloud-services-stale", None, "0.2", &dir);
    let footer = shown(&els, &format!("cloud_services/stale/{ORG}")).unwrap_or_default();
    assert!(footer.contains("Couldn't refresh"), "{footer}");
    assert!(find(&els, &format!("cloud_services/stale/{ORG}/retry")).is_some());
    // The local servers' refresh-failure row (FU-05): Retry and Copy command.
    assert!(find(&els, &format!("cloud_services/stale/{ORG}/copy")).is_some());
    let r = find(&els, &row("5")).expect("rows stay");
    let o = r["opacity"].as_f64().unwrap_or(1.0);
    assert!(o < 1.0, "dimmed: {o}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn overview_shows_endpoints_open_ips_and_the_command() {
    let dir = out_dir("overview");
    let els = tree("cloud-service-overview-running", None, "0.2", &dir);
    for proto in ["https", "nativesecure", "mysql"] {
        let k = format!("cloud_services/page/endpoint/{proto}");
        let e = shown(&els, &k).unwrap_or_else(|| panic!("no {proto}"));
        assert!(e.contains("prod-eu.eu-west-1.aws.example.invalid"), "{e}");
        assert!(find(&els, &format!("{k}/copy-host")).is_some());
    }
    assert!(find(&els, "cloud_services/page/endpoint/https/copy-url").is_some());
    let open = shown(&els, "cloud_services/page/open-to-all").unwrap_or_default();
    assert!(open.contains("Open to all IPs"), "{open}");
    let cmd = shown(&els, "cloud_services/page/command").unwrap_or_default();
    assert!(
        cmd.contains(&format!(
            "$ clickhousectl cloud service get 00000000-0000-4000-8000-000000000005 --org-id {ORG} --json"
        )),
        "{cmd}"
    );
    assert!(find(&els, "cloud_services/page/raw").is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn waking_walkthrough_goes_idle_awaking_running() {
    let dir = out_dir("awaking");
    let pill = |at: &str| {
        let els = tree(
            "cloud-service-awaking-start",
            Some("cloud-service-awaking.json"),
            at,
            &dir,
        );
        find(&els, "cloud_services/page/pill")
            .and_then(|e| e["label"].as_str().map(str::to_owned))
            .unwrap_or_default()
    };
    assert_eq!(pill("mark:idle"), "idle");
    assert_eq!(pill("mark:awaking"), "awaking");
    assert_eq!(pill("mark:still-awaking"), "awaking");
    assert_eq!(pill("mark:running"), "running");
    let _ = std::fs::remove_dir_all(&dir);
}
