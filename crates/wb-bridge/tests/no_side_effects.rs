//! WB-044: no tool can reach a code path that runs chctl or SQL with side effects.
//!
//! - `cargo tree`: `wb-bridge`'s own dependencies are `wb-core` and plain libraries — never
//!   `wb-chctl`, `wb-query`, `wb-lineage`, `wb-term` or Rune (`wb-chctl` is only reachable
//!   through `wb-core`, whose domain types the bridge names).
//! - Source scan: nothing in `src/` names chctl's runner, an invocation, a process spawn or a
//!   query transport.
//! - `ContextProvider` has read methods only (a compile-time list here: adding a method breaks
//!   this test on purpose, so a reviewer looks).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::process::Command;

#[test]
fn cargo_tree_has_no_chctl_query_or_ui_dependency() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let out = Command::new(env!("CARGO"))
        .args([
            "tree",
            "--offline",
            "-e",
            "normal",
            "--depth",
            "1",
            "--prefix",
            "none",
            "-p",
            "wb-bridge",
            "--manifest-path",
        ])
        .arg(&manifest)
        .output()
        .expect("run cargo tree");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let tree = String::from_utf8_lossy(&out.stdout);
    let direct: Vec<&str> = tree
        .lines()
        .skip(1)
        .filter_map(|l| l.split_whitespace().next())
        .collect();
    assert!(direct.contains(&"wb-core"), "{tree}");
    for banned in [
        "wb-chctl",
        "wb-query",
        "wb-lineage",
        "wb-term",
        "wb-app",
        "rune",
        "rune-kit",
    ] {
        assert!(
            !direct.contains(&banned),
            "wb-bridge depends on {banned}:\n{tree}"
        );
    }

    // And nothing under it at any depth runs queries or draws UI.
    let out = Command::new(env!("CARGO"))
        .args([
            "tree",
            "--offline",
            "-e",
            "normal",
            "--prefix",
            "none",
            "-p",
            "wb-bridge",
            "--manifest-path",
        ])
        .arg(&manifest)
        .output()
        .expect("run cargo tree");
    let all = String::from_utf8_lossy(&out.stdout);
    for banned in [
        "wb-query",
        "wb-lineage",
        "wb-term",
        "rune",
        "reqwest",
        "hyper",
    ] {
        assert!(
            !all.lines()
                .any(|l| l.split_whitespace().next() == Some(banned)),
            "{banned} is in wb-bridge's tree"
        );
    }
}

#[test]
fn sources_never_name_a_runner_spawn_or_transport() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    let mut stack = vec![src];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "rs") {
                files.push(p);
            }
        }
    }
    assert!(files.len() > 10);
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap();
        for banned in [
            "wb_chctl",
            "ChctlRunner",
            "Invocation",
            "process::Command",
            "tokio::process",
            "QueryTransport",
            "JobRunner",
        ] {
            assert!(!text.contains(banned), "{} names {banned}", f.display());
        }
    }
}

/// The provider's methods, by name: read-only. Fails to compile if one is renamed, and this
/// list must be extended (with a reason) when one is added.
#[test]
fn provider_has_read_methods_only() {
    use wb_bridge::ContextProvider;
    fn assert_read_only<P: ContextProvider + ?Sized>() {}
    assert_read_only::<dyn ContextProvider>();
    let src =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs")).unwrap();
    let start = src.find("pub trait ContextProvider").unwrap();
    let body = &src[start..src[start..].find("\n}\n").map(|i| start + i).unwrap()];
    let methods: Vec<&str> = body
        .lines()
        .filter_map(|l| {
            l.trim()
                .strip_prefix("async fn ")
                .or_else(|| l.trim().strip_prefix("fn "))
        })
        .map(|l| l.split('(').next().unwrap())
        .collect();
    assert_eq!(methods, ["schema", "lineage", "cached_schema"]);
}
