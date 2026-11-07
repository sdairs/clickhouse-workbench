//! FU-15: no scene shows the fake chctl's own text. Every scene in `scenes::SCENES` (read back
//! through Rune's `--list-scenes`) is built the way `--snap-all` builds it (1280×800, dark, a
//! fresh `WB_HOME`), run for half a second of virtual time, and its `--tree` searched for
//! `fake-chctl:`, which only an unmatched fake rule writes. A hit means a scenario lacks a rule
//! the scene runs (the `cloud auth status --json` check, say); the failure names every scene and
//! element.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

/// What only `FakeChctl`'s "no rule" stderr contains.
const LEAK: &str = "fake-chctl:";
/// `snap_all::SIZE`.
const SIZE: &str = "1280x800";
/// Virtual seconds each scene runs before the tree is read.
const AT: &str = "0.5";

fn workbench() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn scratch() -> PathBuf {
    let d = std::env::temp_dir().join(format!("chwb-scene-guard-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap_or_else(|e| panic!("mkdir {}: {e}", d.display()));
    d
}

fn scene_names() -> Vec<String> {
    let run = Command::new(env!("CARGO_BIN_EXE_chwb"))
        .current_dir(workbench())
        .arg("--list-scenes")
        .output()
        .unwrap_or_else(|e| panic!("spawn chwb --list-scenes: {e}"));
    assert!(run.status.success(), "chwb --list-scenes failed: {run:?}");
    String::from_utf8_lossy(&run.stdout)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect()
}

/// `scene`'s leaking elements as `key-or-path: text`, or why the run failed.
fn leaks(scene: &str, dir: &Path) -> Result<Vec<String>, String> {
    let home = dir.join(format!("home-{scene}"));
    std::fs::create_dir_all(&home).map_err(|e| format!("mkdir: {e}"))?;
    let out = dir.join(format!("{scene}.json"));
    let run = Command::new(env!("CARGO_BIN_EXE_chwb"))
        .current_dir(workbench())
        .env("WB_HOME", &home)
        .env_remove("WB_FAKE_CHCTL")
        .args([
            "--scene", scene, "--theme", "dark", "--size", SIZE, "--at", AT,
        ])
        .arg("--tree")
        .arg(&out)
        .output()
        .map_err(|e| format!("spawn chwb: {e}"))?;
    if !run.status.success() {
        return Err(format!(
            "chwb exited {:?}: {}",
            run.status.code(),
            String::from_utf8_lossy(&run.stderr)
        ));
    }
    let text = std::fs::read_to_string(&out).map_err(|e| format!("read tree: {e}"))?;
    let tree: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("parse tree: {e}"))?;
    let mut hits = Vec::new();
    for e in tree["elements"].as_array().into_iter().flatten() {
        for field in ["label", "text", "value", "help"] {
            if let Some(t) = e[field].as_str().filter(|t| t.contains(LEAK)) {
                let at = e["key"]
                    .as_str()
                    .or_else(|| e["path"].as_str())
                    .unwrap_or("?");
                hits.push(format!("{at} ({field}): {}", t.trim()));
            }
        }
    }
    // Anything else in the tree (a tooltip, a pop-up menu) that carries it.
    if hits.is_empty() && text.contains(LEAK) {
        hits.push("(outside elements)".to_owned());
    }
    Ok(hits)
}

#[test]
fn no_scene_shows_fake_chctl_text() {
    let names = scene_names();
    assert!(names.len() > 100, "only {} scenes listed", names.len());
    assert!(names.iter().any(|n| n == "empty"), "{names:?}");
    let dir = scratch();
    let queue = Mutex::new(names.clone());
    let failures = Mutex::new(Vec::new());
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get().min(8));
    std::thread::scope(|sc| {
        for _ in 0..workers {
            sc.spawn(|| {
                loop {
                    let Some(scene) = queue.lock().unwrap_or_else(|e| e.into_inner()).pop() else {
                        return;
                    };
                    let msg = match leaks(&scene, &dir) {
                        Ok(h) if h.is_empty() => continue,
                        Ok(h) => format!("{scene}:\n    {}", h.join("\n    ")),
                        Err(e) => format!("{scene}: {e}"),
                    };
                    failures.lock().unwrap_or_else(|e| e.into_inner()).push(msg);
                }
            });
        }
    });
    let _ = std::fs::remove_dir_all(&dir);
    let mut failures = failures.into_inner().unwrap_or_else(|e| e.into_inner());
    failures.sort();
    assert!(
        failures.is_empty(),
        "{} of {} scenes show fake chctl text (a scenario lacks a rule):\n{}",
        failures.len(),
        names.len(),
        failures.join("\n")
    );
}
