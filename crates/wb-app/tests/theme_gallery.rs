//! `--tree` assertions on the `theme-gallery` scene (WB-002), through the built `chwb` binary.

use std::process::Command;

#[test]
fn theme_gallery_tree_has_brand_status_and_env_rows() {
    let out = std::env::temp_dir().join(format!("chwb-theme-tree-{}.json", std::process::id()));
    let run = Command::new(env!("CARGO_BIN_EXE_chwb"))
        .args([
            "--scene",
            "theme-gallery",
            "--theme",
            "dark",
            "--size",
            "1280x800",
        ])
        .arg("--tree")
        .arg(&out)
        .output()
        .unwrap_or_else(|e| panic!("spawn chwb: {e}"));
    assert!(run.status.success(), "chwb --tree failed: {run:?}");
    let tree = std::fs::read_to_string(&out).unwrap_or_else(|e| panic!("read tree: {e}"));
    let _ = std::fs::remove_file(&out);
    let mut paths = vec!["theme/brand".to_owned()];
    for hue in ["running", "transition", "stopped", "failed", "unknown"] {
        paths.push(format!("theme/status/{hue}"));
    }
    for hue in ["dev", "test", "staging", "prod", "custom"] {
        paths.push(format!("theme/env/{hue}"));
    }
    for path in paths {
        // Each is an element's whole `path` under rune-kit's root.
        let quoted = format!("\"kit-root/{path}\"");
        assert!(tree.contains(&quoted), "no element at {path}");
    }
}
