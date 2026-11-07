//! The `#[ignore]` round trip (WB-040 acceptance): for each golden pair, build the LEFT side in
//! a throwaway `clickhouse local` (binary from `clickhousectl local which --json`, read only),
//! apply the generated script as is (only its uncommented statements run), read the left back
//! with WB-039's queries and compare it with the RIGHT fixture again: what is left to do is only
//! commented. Run: `cargo test -p wb-app apply_ -- --ignored`.
//!
//! The left is seeded by the generator itself, from an empty database to the left fixture's
//! normalized definitions (Cloud engines fold to MergeTree, which a local server takes), plus the
//! `mart.events_geo` target that the seeds' `mv_geo` writes to outside the compared database.

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design

use std::path::Path;
use std::process::Command;

use serde_json::{Value, json};

use super::super::scenes::{DRIFT_DB, compared_at};
use super::*;
use crate::features::compare::compare::{SideInventory, compare};
use crate::features::compare::load::{self, SideRows};

fn clickhouse() -> String {
    let out = Command::new("clickhousectl")
        .args(["local", "which", "--json"])
        .output()
        .expect("clickhousectl on PATH");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    wb_chctl::decode::<wb_chctl::models::local_versions::Which>(&String::from_utf8_lossy(
        &out.stdout,
    ))
    .unwrap()
    .binary_path
}

/// A config with a `default` cluster on localhost (the drift pair's Distributed table).
const CONFIG: &str = "<clickhouse><remote_servers><default><shard><replica><host>localhost</host>\
                      <port>9000</port></replica></shard></default></remote_servers></clickhouse>";

/// Runs `sql` (several statements) in the local data directory `path`; stdout.
fn run(bin: &str, path: &Path, sql: &str) -> String {
    let config = path.join("config.xml");
    if !config.exists() {
        std::fs::write(&config, CONFIG).unwrap();
    }
    let out = Command::new(bin)
        .arg("local")
        .arg("--path")
        .arg(path.join("data"))
        .arg("-C")
        .arg(&config)
        .args([
            "--multiquery",
            "--output_format_json_quote_64bit_integers=0",
        ])
        .arg("--query")
        .arg(sql)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "clickhouse local failed: {}\n--- sql ---\n{sql}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn rows(bin: &str, path: &Path, sql: &str) -> Vec<Value> {
    run(bin, path, &format!("{sql} FORMAT JSONEachRow"))
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// The left as WB-039 reads it.
fn read_side(bin: &str, path: &Path, db: &str, left: &SideInventory) -> SideInventory {
    let q = |s: &str| rows(bin, path, s);
    let side = json!({
        "database": q(&load::database_sql(db)),
        "tables": q(&load::tables_sql(db)),
        "columns": q(&load::columns_sql(db)),
        "merge_tree_settings": q(load::MERGE_TREE),
    });
    let rows: SideRows = serde_json::from_value(side).unwrap();
    rows.into_data(left.target.clone(), db).inv
}

fn empty_like(s: &SideInventory) -> SideInventory {
    SideInventory {
        db_engine: String::new(),
        objects: Default::default(),
        columns: Default::default(),
        ..s.clone()
    }
}

fn round_trip(c: &Comparison) -> Migration {
    let bin = clickhouse();
    let dir = tempfile::tempdir().unwrap();
    let db = c.pair.left_db.as_str();
    let o = MigrationOptions::default();
    // The left, built by the generator from nothing.
    let seed = generate(
        &compare(&empty_like(&c.left), &c.left, &c.pair),
        &o,
        compared_at(),
    );
    let prelude = "CREATE DATABASE IF NOT EXISTS mart;\nCREATE TABLE IF NOT EXISTS mart.events_geo \
                   (ts DateTime, country String, region String) ENGINE = MergeTree ORDER BY ts;\n";
    run(&bin, dir.path(), &format!("{prelude}{}", seed.to_sql()));
    let before = read_side(&bin, dir.path(), db, &c.left);
    assert_eq!(
        before.objects.len(),
        c.left.objects.len(),
        "the left was seeded"
    );
    // The script, as saved.
    let m = generate(c, &o, compared_at());
    run(&bin, dir.path(), &m.to_sql());
    let after = read_side(&bin, dir.path(), db, &c.left);
    let again = compare(&after, &c.right, &c.pair);
    let rest = generate(&again, &o, compared_at());
    assert_eq!(rest.runnable(), 0, "still to run:\n{}", rest.to_sql());
    // What the first script left commented is what remains.
    let commented: Vec<&str> = m
        .planned
        .iter()
        .filter(|p| p.disposition != Disposition::Run)
        .map(|p| p.object.as_str())
        .collect();
    for p in &rest.planned {
        assert!(
            commented.contains(&p.object.as_str()),
            "{} was not commented before",
            p.object
        );
    }
    rest
}

#[test]
#[ignore = "runs clickhouse local (binary from clickhousectl local which)"]
fn apply_cloud_left_then_only_commented_items_remain() {
    let rest = round_trip(&super::tests::cloud_left());
    assert!(rest.planned.is_empty(), "{}", rest.to_sql());
}

#[test]
#[ignore = "runs clickhouse local (binary from clickhousectl local which)"]
fn apply_drift_then_only_commented_items_remain() {
    let c = super::tests::drift();
    assert_eq!(c.pair.left_db, DRIFT_DB);
    let rest = round_trip(&c);
    // The commented work is still there to do by hand.
    for (object, d) in [
        ("events", Disposition::Manual),
        ("old_events", Disposition::Drop),
        (
            "mv_land",
            Disposition::Unsafe("inserts are not captured while the view is missing".into()),
        ),
    ] {
        assert!(
            rest.planned
                .iter()
                .any(|p| p.object == object && p.disposition == d),
            "{object}: {}",
            rest.to_sql()
        );
    }
}
