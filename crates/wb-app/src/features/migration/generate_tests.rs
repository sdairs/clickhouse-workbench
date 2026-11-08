//! `generate` against the golden files in `fixtures/compare/migrations/` (WB-039's seeds swapped
//! so the Cloud side is LEFT, and the drift pair), the dependency order in each, no live `DROP`
//! anywhere (fixtures and a proptest over random comparisons), and the smaller cases. Run with
//! `UPDATE_GOLDEN=1` to rewrite a golden file after a deliberate change, then read the diff.

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design

use std::collections::BTreeMap;
use std::path::PathBuf;

use proptest::prelude::*;
use wb_core::TargetId;
use wb_core::compare_pairs::ComparePair;

use super::super::ddl::dependencies;
use super::super::scenes::{DRIFT_DB, compared_at};
use super::*;
use crate::features::compare::compare::{SideInventory, TableRow, compare};
use crate::features::compare::load::SideRows;

fn local_id() -> TargetId {
    TargetId::LocalClickHouse {
        project: "/fixture/acme".into(),
        name: "default".into(),
    }
}

fn cloud_id() -> TargetId {
    TargetId::CloudService {
        org: "00000000-0000-4000-8000-000000000001".into(),
        id: "00000000-0000-4000-8000-000000000011".into(),
    }
}

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/compare")
}

fn side(rel: &str, t: TargetId, db: &str) -> SideInventory {
    let rows: SideRows =
        serde_json::from_str(&std::fs::read_to_string(dir().join(rel)).unwrap()).unwrap();
    rows.into_data(t, db).inv
}

fn opts() -> MigrationOptions {
    MigrationOptions {
        left_label: "prod-eu".into(),
        right_label: "local default".into(),
        ..MigrationOptions::default()
    }
}

/// WB-039's local-vs-cloud pair swapped: the Cloud side LEFT, the local side RIGHT.
pub fn cloud_left() -> Comparison {
    let l = side("cloud-seed.json", cloud_id(), "raw");
    let r = side("local-seed.json", local_id(), "raw");
    compare(
        &l,
        &r,
        &ComparePair::new(cloud_id(), local_id(), "raw", compared_at()),
    )
}

/// The drift pair: an older Cloud `shop` LEFT, the local one RIGHT.
pub fn drift() -> Comparison {
    let l = side("migrations/drift-left.json", cloud_id(), DRIFT_DB);
    let r = side("migrations/drift-right.json", local_id(), DRIFT_DB);
    compare(
        &l,
        &r,
        &ComparePair::new(cloud_id(), local_id(), DRIFT_DB, compared_at()),
    )
}

/// Every golden file and the comparison it is generated from.
fn goldens() -> Vec<(&'static str, Comparison)> {
    vec![("cloud-left.sql", cloud_left()), ("drift.sql", drift())]
}

fn check_golden(file: &str, sql: &str) {
    let path = dir().join("migrations").join(file);
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, sql).unwrap();
    }
    let want = std::fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(sql, want, "{file} (UPDATE_GOLDEN=1 rewrites it)");
}

#[test]
fn cloud_left_equals_its_golden_file() {
    let m = generate(&cloud_left(), &opts(), compared_at());
    check_golden("cloud-left.sql", &m.to_sql());
    // The one real change, and it is on the safe list.
    assert_eq!(m.runnable(), 1, "{:#?}", m.planned);
    assert_eq!(m.planned[0].section, Section::Columns);
    assert!(m.planned[0].sql.contains("MODIFY COLUMN country String;"));
    // geo, logs and rmv_s3; the database engine is labelled apart (FU-19).
    assert_eq!(m.ignored_expected, 3);
    assert!(m.ignored_db_engine);
}

#[test]
fn drift_equals_its_golden_file() {
    let m = generate(&drift(), &opts(), compared_at());
    check_golden("drift.sql", &m.to_sql());
    let has = |object: &str, d: &Disposition, needle: &str| {
        m.planned
            .iter()
            .any(|p| p.object == object && p.disposition == *d && p.sql.contains(needle))
    };
    let unsafe_ = |r: &str| Disposition::Unsafe(r.to_owned());
    assert!(has(
        "orders",
        &Disposition::Run,
        "ADD COLUMN IF NOT EXISTS note String DEFAULT '' COMMENT 'free text' CODEC(ZSTD(1)) AFTER country;"
    ));
    assert!(has("orders", &Disposition::Run, "-- safe: UInt16 → UInt32"));
    assert!(has(
        "orders",
        &Disposition::Run,
        "MODIFY COLUMN status Enum8('new' = 1, 'paid' = 2, 'shipped' = 3);"
    ));
    assert!(has(
        "orders",
        &Disposition::Run,
        "COMMENT COLUMN region 'billing region';"
    ));
    assert!(has(
        "orders",
        &unsafe_("Float64 → Decimal(18, 2) is not on the safe list"),
        "MODIFY COLUMN amount"
    ));
    assert!(has(
        "orders",
        &Disposition::Drop,
        "-- DROP (only on left): ALTER TABLE shop.orders DROP COLUMN legacy_flag;"
    ));
    assert!(has(
        "orders",
        &unsafe_("MODIFY TTL can rewrite every part"),
        "MODIFY TTL ts + toIntervalDay(90);"
    ));
    assert!(has(
        "orders",
        &Disposition::Review,
        "MODIFY SETTING merge_with_ttl_timeout = 3600;"
    ));
    assert!(has(
        "events",
        &Disposition::Manual,
        "-- EXCHANGE TABLES shop.events AND shop.events_new;"
    ));
    assert!(has(
        "mv_land",
        &unsafe_("inserts are not captured while the view is missing"),
        "-- UNSAFE (inserts are not captured while the view is missing): DROP VIEW shop.mv_land;"
    ));
    assert!(has(
        "old_events",
        &Disposition::Drop,
        "-- DROP (only on left): DROP TABLE shop.old_events;"
    ));
    assert!(has(
        "mv_orders_daily",
        &Disposition::Run,
        "-- INSERT INTO shop.orders_daily"
    ));
    // Refreshable views fill themselves: no backfill; the definer placeholder is gone.
    let rmv = m.planned.iter().find(|p| p.object == "rmv_top").unwrap();
    assert!(
        !rmv.sql.contains("INSERT INTO") && !rmv.sql.contains("<definer>"),
        "{}",
        rmv.sql
    );
    assert!(rmv.sql.contains("SQL SECURITY DEFINER"));
    // Nothing is created for what differs only in expected ways.
    assert!(!m.planned.iter().any(|p| p.object == "geo"));
    assert_eq!(m.ignored_expected, 1, "geo; the database engine apart");
    assert!(m.ignored_db_engine);
}

/// Index of the first runnable statement about `object`.
fn at(m: &Migration, object: &str) -> usize {
    m.planned
        .iter()
        .position(|p| p.object == object && p.disposition == Disposition::Run)
        .unwrap_or_else(|| panic!("no runnable {object}"))
}

#[test]
fn every_object_comes_after_what_it_depends_on() {
    for (file, c) in goldens() {
        let m = generate(&c, &opts(), compared_at());
        let names: Vec<&str> = c.objects.iter().map(|o| o.name.as_str()).collect();
        for (i, p) in m.planned.iter().enumerate() {
            if p.disposition != Disposition::Run {
                continue;
            }
            let Some(right) = c.right.objects.get(&p.object) else {
                continue;
            };
            let text = c
                .get(&p.object)
                .and_then(|o| o.right.as_ref())
                .map_or(right.ddl.clone(), |n| n.text.clone());
            for d in dependencies(&text, &right.engine, &c.pair.left_db, &names) {
                if let Some(j) = m
                    .planned
                    .iter()
                    .position(|q| q.object == d && q.disposition == Disposition::Run)
                    && d != p.object
                {
                    assert!(
                        j < i,
                        "{file}: {} comes before its dependency {d}",
                        p.object
                    );
                }
            }
        }
    }
    let m = generate(&drift(), &opts(), compared_at());
    // Wrappers after their table, also when their name sorts first.
    assert!(at(&m, "sessions") < at(&m, "sessions_dist"));
    assert!(at(&m, "sessions") < at(&m, "sessions_buf"));
    assert!(at(&m, "sessions_buf") < at(&m, "sessions_all"));
    assert!(at(&m, "sessions_dist") < at(&m, "sessions_all"));
    // A dictionary after its source; an MV after its target, its FROM and its dictionary.
    assert!(at(&m, "countries") < at(&m, "dict_country"));
    assert!(at(&m, "orders_daily") < at(&m, "mv_orders_daily"));
    assert!(at(&m, "dict_country") < at(&m, "mv_orders_daily"));
    assert!(at(&m, "orders") < at(&m, "mv_orders_daily"));
    // DEPENDS ON: `rmv_a_rollup` sorts first by name but waits for `rmv_top`.
    assert!(at(&m, "rmv_top") < at(&m, "rmv_a_rollup"));
    // Commented blocks last.
    let first_commented = m
        .planned
        .iter()
        .position(|p| p.section == Section::Commented)
        .unwrap();
    assert!(
        m.planned[first_commented..]
            .iter()
            .all(|p| p.section == Section::Commented)
    );
}

/// No uncommented line starts with `DROP` or holds `DROP COLUMN`.
fn assert_no_live_drop(sql: &str) {
    for line in sql.lines() {
        let t = line.trim_start();
        if t.starts_with("--") {
            continue;
        }
        let up = t.to_ascii_uppercase();
        assert!(!up.starts_with("DROP"), "live DROP: {line}");
        assert!(!up.contains("DROP COLUMN"), "live DROP COLUMN: {line}");
    }
}

fn assert_commented(m: &Migration) {
    for p in &m.planned {
        if p.disposition != Disposition::Run {
            for line in p.sql.lines() {
                assert!(
                    line.starts_with("--"),
                    "{:?} not commented: {line}",
                    p.disposition
                );
            }
        }
    }
}

#[test]
fn no_fixture_script_drops_anything_live() {
    for (_, c) in goldens() {
        let m = generate(&c, &opts(), compared_at());
        assert_no_live_drop(&m.to_sql());
        assert_commented(&m);
    }
    // Either direction.
    for (_, c) in goldens() {
        let swapped = compare(&c.right, &c.left, &c.pair);
        let m = generate(&swapped, &opts(), compared_at());
        assert_no_live_drop(&m.to_sql());
        assert_commented(&m);
    }
}

#[test]
fn the_same_comparison_gives_the_same_script() {
    let a = generate(&drift(), &opts(), compared_at()).to_sql();
    let b = generate(&drift(), &opts(), compared_at()).to_sql();
    assert_eq!(a, b);
}

/// A side of `db` from `(name, engine, ddl, columns)`.
fn inv(
    t: TargetId,
    db: &str,
    db_engine: &str,
    objects: &[(&str, &str, String, Vec<ColumnDef>)],
) -> SideInventory {
    let tables = objects
        .iter()
        .map(|(n, e, d, _)| TableRow {
            database: db.into(),
            name: (*n).into(),
            engine: (*e).into(),
            ddl: Some(d.clone()),
            create_table_query: d.clone(),
            ..TableRow::default()
        })
        .collect();
    let cols = objects.iter().flat_map(|o| o.3.clone()).collect();
    SideInventory::from_rows(
        t,
        db,
        db_engine,
        "26.9",
        tables,
        cols,
        Vec::new(),
        &BTreeMap::new(),
    )
}

fn col(table: &str, name: &str, ty: &str, position: u64) -> ColumnDef {
    ColumnDef {
        table: table.into(),
        name: name.into(),
        ty: ty.into(),
        position,
        ..ColumnDef::default()
    }
}

fn table_ddl(db: &str, name: &str, cols: &[ColumnDef], order: &str, ttl: Option<&str>) -> String {
    let body: Vec<String> = cols
        .iter()
        .map(|c| format!("    `{}` {}", c.name, c.ty))
        .collect();
    let mut s = format!(
        "CREATE TABLE {db}.{name}\n(\n{}\n)\nENGINE = MergeTree\nORDER BY {order}",
        body.join(",\n")
    );
    if let Some(t) = ttl {
        s.push_str(&format!("\nTTL {t}"));
    }
    s
}

fn view_ddl(db: &str, name: &str, from: &str) -> String {
    format!("CREATE VIEW {db}.{name}\n(\n    `x` UInt8\n)\nAS SELECT x\nFROM {db}.{from}")
}

fn pair() -> ComparePair {
    ComparePair::new(cloud_id(), local_id(), "app", compared_at())
}

#[test]
fn a_database_only_on_the_right_is_created_first() {
    let cols = vec![col("t", "a", "UInt8", 1)];
    let l = inv(cloud_id(), "app", "", &[]);
    let r = inv(
        local_id(),
        "app",
        "Atomic",
        &[(
            "t",
            "MergeTree",
            table_ddl("app", "t", &cols, "a", None),
            cols.clone(),
        )],
    );
    let m = generate(&compare(&l, &r, &pair()), &opts(), compared_at());
    assert_eq!(m.planned[0].section, Section::Database);
    assert_eq!(m.planned[0].sql, "CREATE DATABASE IF NOT EXISTS app;");
    assert!(
        m.planned[1]
            .sql
            .starts_with("CREATE TABLE IF NOT EXISTS app.t\n")
    );
}

#[test]
fn a_dependency_cycle_is_emitted_by_name_under_a_warning() {
    let l = inv(cloud_id(), "app", "Atomic", &[]);
    let r = inv(
        local_id(),
        "app",
        "Atomic",
        &[
            ("v_b", "View", view_ddl("app", "v_b", "v_a"), Vec::new()),
            ("v_a", "View", view_ddl("app", "v_a", "v_b"), Vec::new()),
        ],
    );
    let m = generate(&compare(&l, &r, &pair()), &opts(), compared_at());
    assert_eq!(m.planned.len(), 2);
    assert_eq!(m.planned[0].object, "v_a");
    assert!(
        m.planned[0]
            .sql
            .starts_with("-- WARNING: dependency cycle, order may need editing\n")
    );
    assert_eq!(m.planned[1].object, "v_b");
}

#[test]
fn a_key_column_type_change_is_unsafe_and_options_reach_the_script() {
    let mut lc = vec![col("t", "a", "UInt8", 1)];
    lc[0].is_in_sorting_key = 1;
    let rc = vec![col("t", "a", "UInt16", 1), col("t", "b", "String", 2)];
    let l = inv(
        cloud_id(),
        "app",
        "Atomic",
        &[(
            "t",
            "MergeTree",
            table_ddl("app", "t", &lc, "a", None),
            lc.clone(),
        )],
    );
    let r = inv(
        local_id(),
        "app",
        "Atomic",
        &[(
            "t",
            "MergeTree",
            table_ddl("app", "t", &rc, "a", None),
            rc.clone(),
        )],
    );
    let o = MigrationOptions {
        if_not_exists: false,
        left_cluster: Some("main".into()),
        ..opts()
    };
    let m = generate(&compare(&l, &r, &pair()), &o, compared_at());
    // The header wraps (FU-19): read it as one run of comment text.
    let header: Vec<&str> = m
        .header
        .lines()
        .map(|l| l.trim_start_matches('-').trim())
        .collect();
    assert!(
        header
            .join(" ")
            .contains("add `ON CLUSTER main` where needed")
    );
    let sql = m.to_sql();
    assert!(
        sql.contains("ALTER TABLE app.t ADD COLUMN b String AFTER a;"),
        "{sql}"
    );
    assert!(sql.contains("-- UNSAFE (a is in the table's key; its type can't change in place): ALTER TABLE app.t MODIFY COLUMN a UInt16;"), "{sql}");
}

#[test]
fn nothing_to_do_says_so() {
    let cols = vec![col("t", "a", "UInt8", 1)];
    let def = (
        "t",
        "MergeTree",
        table_ddl("app", "t", &cols, "a", None),
        cols.clone(),
    );
    let l = inv(cloud_id(), "app", "Atomic", std::slice::from_ref(&def));
    let r = inv(local_id(), "app", "Atomic", &[def]);
    let m = generate(&compare(&l, &r, &pair()), &opts(), compared_at());
    assert!(m.planned.is_empty() && m.counts().is_empty());
    assert!(m.to_sql().contains("Left already matches right"));
}

const TYPES: [&str; 9] = [
    "UInt8",
    "UInt32",
    "Int64",
    "String",
    "LowCardinality(String)",
    "Nullable(String)",
    "Float32",
    "Float64",
    "DateTime",
];
const ORDERS: [&str; 3] = ["tuple()", "c0", "(c0, c1)"];

/// One object of a random comparison: on which sides, its columns' types per side (`None`:
/// missing), its `ORDER BY` per side, whether the right adds a TTL, and its kind.
type Obj = (
    bool,
    bool,
    Vec<(Option<usize>, Option<usize>)>,
    usize,
    usize,
    bool,
    u8,
);

fn obj() -> impl Strategy<Value = Obj> {
    let ty = prop::option::of(0..TYPES.len());
    (
        any::<bool>(),
        any::<bool>(),
        prop::collection::vec((ty.clone(), ty), 1..5),
        0..ORDERS.len(),
        0..ORDERS.len(),
        any::<bool>(),
        0u8..4,
    )
}

fn random_side(objs: &[Obj], left: bool) -> SideInventory {
    let mut defs: Vec<(String, &str, String, Vec<ColumnDef>)> = Vec::new();
    for (i, (inl, inr, cols, lo, ro, ttl, kind)) in objs.iter().enumerate() {
        if !(if left { *inl } else { *inr }) {
            continue;
        }
        let name = format!("t{i}");
        let cs: Vec<ColumnDef> = cols
            .iter()
            .enumerate()
            .filter_map(|(j, (l, r))| {
                let ty = if left { *l } else { *r }?;
                Some(col(&name, &format!("c{j}"), TYPES[ty], j as u64 + 1))
            })
            .collect();
        let (engine, ddl) = match kind {
            0 | 1 => {
                let order = ORDERS[if left { *lo } else { *ro }];
                let ttl = (!left && *ttl).then_some("toDateTime(0) + toIntervalDay(1)");
                ("MergeTree", table_ddl("app", &name, &cs, order, ttl))
            }
            2 => (
                "View",
                view_ddl("app", &name, if left { "t0" } else { "t1" }),
            ),
            _ => (
                "Null",
                table_ddl("app", &name, &cs, "tuple()", None)
                    .replace("ENGINE = MergeTree\nORDER BY tuple()", "ENGINE = `Null`"),
            ),
        };
        defs.push((name, engine, ddl, cs));
    }
    let borrowed: Vec<(&str, &str, String, Vec<ColumnDef>)> = defs
        .iter()
        .map(|(n, e, d, c)| (n.as_str(), *e, d.clone(), c.clone()))
        .collect();
    let target = if left { cloud_id() } else { local_id() };
    inv(target, "app", "Atomic", &borrowed)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Whatever the comparison, no statement drops anything uncommented, and every non-`Run`
    /// block is commented on every line.
    #[test]
    fn no_random_comparison_drops_anything_live(objs in prop::collection::vec(obj(), 0..7)) {
        let (l, r) = (random_side(&objs, true), random_side(&objs, false));
        let m = generate(&compare(&l, &r, &pair()), &opts(), compared_at());
        assert_no_live_drop(&m.to_sql());
        assert_commented(&m);
    }
}
