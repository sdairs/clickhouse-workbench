#![allow(clippy::expect_used)]
//! WB-023 through the built `chwb` binary: `--tree` of the Fleet scenes (`fleet-mixed` under
//! `fleet-populated`, and `fleet-first-run`).

use std::path::Path;
use std::process::Command;

use wb_core::TargetId;
use wb_core::projects::project_id;

const ACME: &str = "/fixture/acme";
const ORG: &str = "00000000-0000-4000-8000-000000000001";

fn workbench() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// `chwb --scene SCENE --tree OUT`, with `WB_HOME` = a temp dir.
fn tree(scene: &str) -> serde_json::Value {
    let home = std::env::temp_dir().join(format!("chwb-fleet-{scene}-{}", std::process::id()));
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

fn rect(t: &serde_json::Value, key: &str) -> (f64, f64) {
    let e = element(t, key).unwrap_or_else(|| panic!("no {key}"));
    (
        e["rect"][1].as_f64().unwrap_or(0.0),
        e["rect"][0].as_f64().unwrap_or(0.0),
    )
}

fn row(card: &str, id: &TargetId) -> String {
    format!("fleet/card/{card}/row/{}", id.key())
}

#[test]
fn mixed_has_the_project_cloud_and_remote_cards_in_order_with_their_rows() {
    let t = tree("fleet-populated");
    let local = format!("local-{}", project_id(Path::new(ACME)));
    let cloud = format!("cloud-{ORG}");
    let remote = "remote-k8s-onprem";
    let order = [
        rect(&t, &format!("fleet/card/{local}")),
        rect(&t, &format!("fleet/card/{cloud}")),
        rect(&t, &format!("fleet/card/{remote}")),
    ];
    assert!(order[0] < order[1] && order[1] < order[2], "{order:?}");
    assert_eq!(
        element(&t, &format!("fleet/card/{cloud}")).and_then(|e| e["label"].as_str()),
        Some("Cloud · Acme Example")
    );
    for name in ["default", "test"] {
        let id = TargetId::LocalClickHouse {
            project: ACME.into(),
            name: name.into(),
        };
        assert!(element(&t, &row(&local, &id)).is_some(), "no {name}");
    }
    for id in [
        "00000000-0000-4000-8000-000000000005",
        "00000000-0000-4000-8000-000000000007",
    ] {
        let id = TargetId::CloudService {
            org: ORG.into(),
            id: id.into(),
        };
        assert!(element(&t, &row(&cloud, &id)).is_some(), "no {id}");
    }
    let shard_b = TargetId::Remote {
        id: uuid::Uuid::parse_str("8d6c3a52-1f0e-4a8e-9b51-0c2d6e5f7a11").expect("uuid"),
    };
    let key = row(remote, &shard_b);
    let b = element(&t, &key).expect("ch-shard-b");
    assert_eq!(b["label"], "ch-shard-b");
    let b_path = b["path"].as_str().expect("ch-shard-b path");
    let b_prefix = format!("{b_path}/");
    let detail = t["elements"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|e| {
            e["path"]
                .as_str()
                .is_some_and(|p| p == b_path || p.starts_with(&b_prefix))
        })
        .filter_map(|e| e["text"].as_str())
        .any(|x| x == "unreachable · 3m");
    assert!(detail, "ch-shard-b's detail");
}

#[test]
fn first_run_shows_three_entry_points_with_the_sign_in_command() {
    let t = tree("fleet-first-run");
    for slug in ["open-project", "sign-in", "register"] {
        assert!(
            element(&t, &format!("fleet/empty/{slug}")).is_some(),
            "no {slug}"
        );
    }
    let texts: Vec<&str> = t["elements"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| e["text"].as_str())
        .collect();
    assert!(
        // The shell's one-line command card (FU-11).
        texts.contains(&"$ clickhousectl cloud auth login"),
        "{texts:?}"
    );
}
