//! `compare` over the seed fixtures (`fixtures/compare/local-seed.json`, `cloud-seed.json`), the
//! one-sided and mapped cases, and the 2 000-object budget (`#[ignore]`, release).

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design

use std::collections::BTreeMap;
use std::time::{Duration, Instant, UNIX_EPOCH};

use wb_core::TargetId;
use wb_core::compare_pairs::ComparePair;

use super::super::load::SideRows;
use super::super::normalize::Expected;
use super::*;

pub fn local_id() -> TargetId {
    TargetId::LocalClickHouse {
        project: "/fixture/acme".into(),
        name: "default".into(),
    }
}

pub fn cloud_id() -> TargetId {
    TargetId::CloudService {
        org: "00000000-0000-4000-8000-000000000001".into(),
        id: "00000000-0000-4000-8000-000000000011".into(),
    }
}

fn seed(file: &str, t: TargetId) -> SideInventory {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/compare")
        .join(file);
    let rows: SideRows = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    rows.into_data(t, "raw").inv
}

fn pair() -> ComparePair {
    ComparePair::new(
        local_id(),
        cloud_id(),
        "raw",
        UNIX_EPOCH + Duration::from_secs(1),
    )
}

#[test]
fn local_seed_against_cloud_seed() {
    let l = seed("local-seed.json", local_id());
    let r = seed("cloud-seed.json", cloud_id());
    let c = compare(&l, &r, &pair());
    let got: BTreeMap<&str, Category> = c
        .objects
        .iter()
        .map(|o| (o.name.as_str(), o.category))
        .collect();
    let want = BTreeMap::from([
        ("dict_geo", Category::Same),
        ("events", Category::Different),
        ("events_all", Category::Same),
        ("events_buf", Category::Same),
        ("events_in", Category::Same),
        ("geo", Category::ExpectedOnly),
        ("logs", Category::ExpectedOnly),
        ("mv_geo", Category::Same),
        ("mv_land", Category::Same),
        ("pg_users", Category::Same),
        ("rmv_s3", Category::ExpectedOnly),
    ]);
    assert_eq!(got, want);
    // Summary order: by category, then name.
    assert_eq!(c.objects[0].name, "events");
    assert!(c.has_drift() && c.database_engines_differ());

    let ev = c.get("events").unwrap();
    assert_eq!(ev.reason, "country: String → LowCardinality(String)");
    let right = ev.right.as_ref().unwrap();
    // The engine line carries the Cloud engine family and the dropped storage policy; the
    // mirrored `index_granularity` default is no difference, so it is not annotated.
    let engine_line = right
        .text
        .lines()
        .position(|l| l.starts_with("ENGINE = MergeTree"))
        .unwrap()
        + 1;
    assert_eq!(
        right.expected,
        vec![
            (
                engine_line,
                Expected::EngineFamily {
                    left: "SharedMergeTree".into(),
                    right: "MergeTree".into()
                }
            ),
            (
                engine_line,
                Expected::DefaultSetting("storage_policy = 's3_with_keeper'".into())
            ),
        ]
    );
    assert!(ev.left.as_ref().unwrap().expected.is_empty());
    assert!(!right.text.contains("SETTINGS"), "{}", right.text);

    let geo = c.get("geo").unwrap();
    assert_eq!(
        geo.reason,
        "engine: MergeTree vs SharedMergeTree, default settings (expected)"
    );
    assert_eq!(c.get("rmv_s3").unwrap().reason, "definer (expected)");
    assert_eq!(c.count(Category::Same), 7);
}

#[test]
fn one_sided_objects_and_a_mapped_database() {
    let l = seed("local-seed.json", local_id());
    let mut r = seed("cloud-seed.json", cloud_id());
    r.objects.remove("pg_users");
    let extra = r.objects.get("logs").cloned().unwrap();
    r.objects.insert(
        "mv_errors".into(),
        ObjectDef {
            name: "mv_errors".into(),
            ..extra
        },
    );
    let c = compare(&l, &r, &pair());
    assert_eq!(c.get("pg_users").unwrap().category, Category::OnlyLeft);
    assert!(c.get("pg_users").unwrap().right.is_none());
    assert_eq!(c.get("mv_errors").unwrap().category, Category::OnlyRight);
    assert_eq!(c.objects[0].name, "pg_users");
    assert_eq!(c.objects[1].name, "mv_errors");

    // `raw` locally against `raw_prod` in Cloud: identical objects become expected ones.
    let mut prod = seed("cloud-seed.json", cloud_id());
    for o in prod.objects.values_mut() {
        o.ddl = o
            .ddl
            .replace("raw.", "raw_prod.")
            .replace("DB 'raw'", "DB 'raw_prod'");
    }
    let mut p = pair();
    p.right_db = "raw_prod".into();
    let c = compare(&l, &prod, &p);
    assert_eq!(c.get("mv_land").unwrap().category, Category::ExpectedOnly);
    assert_eq!(
        c.get("mv_land").unwrap().reason,
        "database name mapped (expected)"
    );
    assert_eq!(c.get("dict_geo").unwrap().category, Category::ExpectedOnly);
    assert_eq!(c.get("events").unwrap().category, Category::Different);
}

/// 2 000 objects a side, normalized and categorized in under 300 ms (release:
/// `cargo test -p wb-app --release compare_2000 -- --ignored`).
#[test]
#[ignore = "perf: run in release"]
fn compare_2000_objects_under_300ms() {
    let l0 = seed("local-seed.json", local_id());
    let r0 = seed("cloud-seed.json", cloud_id());
    let grow = |s: &SideInventory| {
        let mut s = s.clone();
        let base: Vec<ObjectDef> = s.objects.values().cloned().collect();
        let cols = s.columns.clone();
        s.objects.clear();
        for i in 0..2000 {
            let o = &base[i % base.len()];
            let name = format!("{}_{i}", o.name);
            s.objects.insert(
                name.clone(),
                ObjectDef {
                    name: name.clone(),
                    ddl: o
                        .ddl
                        .replacen(&format!(".{} ", o.name), &format!(".{name} "), 1),
                    ..o.clone()
                },
            );
            if let Some(c) = cols.get(&o.name) {
                s.columns.insert(name, c.clone());
            }
        }
        s
    };
    let (l, r) = (grow(&l0), grow(&r0));
    let start = Instant::now();
    let c = compare(&l, &r, &pair());
    let took = start.elapsed();
    assert_eq!(c.objects.len(), 2000);
    eprintln!("compare of 2 000 objects a side: {took:?}");
    assert!(took < Duration::from_millis(300), "took {took:?}");
}
