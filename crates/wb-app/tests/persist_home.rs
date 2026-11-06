//! WB-007: a headless run without `WB_HOME` keeps its state in memory, so it writes nothing
//! under `$HOME`.

use std::path::Path;
use std::process::Command;

fn entries(dir: &Path, out: &mut Vec<String>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        out.push(e.path().display().to_string());
        if e.path().is_dir() {
            entries(&e.path(), out);
        }
    }
}

#[test]
fn a_headless_snap_writes_nothing_under_home() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
    let home = dir.path().join("home");
    std::fs::create_dir(&home).unwrap_or_else(|e| panic!("mkdir: {e}"));
    let png = dir.path().join("shell-tabs.png");
    let run = Command::new(env!("CARGO_BIN_EXE_chwb"))
        .args([
            "--scene",
            "shell-tabs",
            "--theme",
            "dark",
            "--size",
            "1280x800",
        ])
        .arg("--snap")
        .arg(&png)
        .env("HOME", &home)
        .env_remove("WB_HOME")
        .output()
        .unwrap_or_else(|e| panic!("spawn chwb: {e}"));
    assert!(run.status.success(), "chwb --snap failed: {run:?}");
    assert!(png.exists(), "no snapshot written");
    let mut found = Vec::new();
    entries(&home, &mut found);
    assert!(found.is_empty(), "written under HOME: {found:?}");
}

#[test]
fn a_headless_run_with_wb_home_uses_it() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
    let home = dir.path().join("home");
    let wb = dir.path().join("wb");
    std::fs::create_dir(&home).unwrap_or_else(|e| panic!("mkdir: {e}"));
    std::fs::create_dir(&wb).unwrap_or_else(|e| panic!("mkdir: {e}"));
    std::fs::write(wb.join("settings.toml"), "version = = broken\n")
        .unwrap_or_else(|e| panic!("write: {e}"));
    let tree = dir.path().join("tree.json");
    let run = Command::new(env!("CARGO_BIN_EXE_chwb"))
        .args(["--scene", "empty", "--theme", "dark", "--size", "1280x800"])
        .arg("--tree")
        .arg(&tree)
        .env("HOME", &home)
        .env("WB_HOME", &wb)
        .output()
        .unwrap_or_else(|e| panic!("spawn chwb: {e}"));
    assert!(run.status.success(), "chwb --tree failed: {run:?}");
    // The corrupt file was read from WB_HOME and moved aside; HOME stays empty.
    assert!(!wb.join("settings.toml").exists());
    let moved = std::fs::read_dir(&wb)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("settings.toml.corrupt-")
        })
        .count();
    assert_eq!(moved, 1);
    let mut found = Vec::new();
    entries(&home, &mut found);
    assert!(found.is_empty(), "written under HOME: {found:?}");
}
