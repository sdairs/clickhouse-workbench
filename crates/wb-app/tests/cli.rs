//! Runs the built `chwb` binary headless.

use std::process::Command;

#[test]
fn list_scenes_prints_empty() {
    let out = Command::new(env!("CARGO_BIN_EXE_chwb"))
        .arg("--list-scenes")
        .output()
        .unwrap_or_else(|e| panic!("spawn chwb: {e}"));
    assert!(out.status.success(), "chwb --list-scenes failed: {out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.split_whitespace().any(|s| s == "empty"),
        "no `empty` scene in {stdout:?}"
    );
}

#[test]
fn snap_all_without_a_directory_is_a_usage_error() {
    let out = Command::new(env!("CARGO_BIN_EXE_chwb"))
        .arg("--snap-all")
        .output()
        .unwrap_or_else(|e| panic!("spawn chwb: {e}"));
    assert_eq!(out.status.code(), Some(2));
}
