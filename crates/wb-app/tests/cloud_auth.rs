//! WB-016's scripted walkthroughs through the built `chwb` binary, on fake chctl scenarios:
//! the OAuth sign-in (`--tree` at the `code` and `end` marks), and an API-key login whose secret
//! never reaches the `--tree` output or any file under `WB_HOME`.

use std::path::{Path, PathBuf};
use std::process::Command;

const SECRET: &str = "wb-sentinel-secret";

fn workbench() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn script(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/scripts")
        .join(name)
}

fn temp_home(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("chwb-cloud-auth-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap_or_else(|e| panic!("mkdir: {e}"));
    d
}

/// Runs `chwb` on `scenario` with `script`, dumping `--tree` at `at`; returns the raw tree text.
fn tree(scenario: &str, script: &Path, at: &str, home: &Path) -> String {
    let out = home.join(format!("tree-{}.json", at.replace([':', '+'], "-")));
    let run = Command::new(env!("CARGO_BIN_EXE_chwb"))
        .current_dir(workbench())
        .env("WB_HOME", home)
        .env("WB_FAKE_CHCTL", scenario)
        .args(["--scene", "empty", "--size", "1280x800", "--script"])
        .arg(script)
        .args(["--at", at, "--tree"])
        .arg(&out)
        .output()
        .unwrap_or_else(|e| panic!("spawn chwb: {e}"));
    assert!(run.status.success(), "chwb failed: {run:?}");
    std::fs::read_to_string(&out).unwrap_or_else(|e| panic!("read tree: {e}"))
}

fn elements(tree: &str) -> Vec<serde_json::Value> {
    let v: serde_json::Value = serde_json::from_str(tree).unwrap_or_else(|e| panic!("tree: {e}"));
    v["elements"].as_array().cloned().unwrap_or_default()
}

/// The text shown under `key`: its own label and text, and its descendants'.
fn shown(els: &[serde_json::Value], key: &str) -> Option<String> {
    let root = els.iter().find(|e| e["key"] == key)?;
    let path = root["path"].as_str()?.to_owned();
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

#[test]
fn oauth_sign_in_shows_the_code_then_the_chip_reads_read_only() {
    let home = temp_home("oauth");
    let s = script("cloud-auth-oauth-login.json");
    let before = elements(&tree("cloud-auth-oauth-login", &s, "0.2", &home));
    let chip = shown(&before, "cloud_auth/chip").unwrap_or_default();
    assert!(chip.contains("Cloud · signed out"), "{chip}");
    assert!(shown(&before, "cloud_auth/section").is_none());

    let code = elements(&tree("cloud-auth-oauth-login", &s, "mark:code", &home));
    let shown_code = shown(&code, "cloud_auth/oauth/code").unwrap_or_default();
    assert!(shown_code.contains("WBFX-7Q2K"), "{shown_code}");
    assert!(shown(&code, "cloud_auth/oauth/cancel").is_some());

    let end = elements(&tree("cloud-auth-oauth-login", &s, "mark:end", &home));
    assert!(
        shown(&end, "cloud_auth/oauth").is_none(),
        "the dialog closed"
    );
    let chip = shown(&end, "cloud_auth/chip").unwrap_or_default();
    assert!(chip.contains("Cloud · read-only"), "{chip}");
    assert!(shown(&end, "cloud_auth/section").is_none());
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn a_key_login_never_shows_or_writes_the_secret() {
    let home = temp_home("key");
    let s = script("cloud-auth-key-login.json");
    let text = tree("cloud-auth-oauth", &s, "mark:end", &home);
    let els = elements(&text);
    // The fake rejects the key: the error shows, the state stays OAuth.
    let err = shown(&els, "cloud_auth/key/error").unwrap_or_default();
    assert!(err.contains("rejected this key"), "{err}");
    let chip = shown(&els, "cloud_auth/chip").unwrap_or_default();
    assert!(chip.contains("read-only"), "{chip}");
    assert!(!text.contains(SECRET), "the secret is in --tree");
    let mut stack = vec![home.clone()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap_or_else(|e| panic!("{e}")) {
            let p = e.unwrap_or_else(|e| panic!("{e}")).path();
            if p.is_dir() {
                stack.push(p);
            } else {
                let bytes = std::fs::read(&p).unwrap_or_default();
                assert!(
                    !String::from_utf8_lossy(&bytes).contains(SECRET),
                    "{} holds the secret",
                    p.display()
                );
            }
        }
    }
    let _ = std::fs::remove_dir_all(&home);
}
