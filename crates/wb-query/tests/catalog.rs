//! The catalog (WB-029): engine classification, decoders over the captured
//! `fixtures/http/26.9/catalog-*.json` cassettes, and `Catalog` end to end on `FakeClickHouse`
//! (HTTP parameters) and on a transport without parameters (inlined literals).

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use wb_query::catalog::{
    Catalog, DbObjects, ObjectKind, base_engine, classify_engine, decode, queries,
};
use wb_query::decode::{RowDecoder, WireFormat};
use wb_query::fake::{Cassette, FakeClickHouse, cassette};
use wb_query::http::{HttpDirect, HttpEndpoint};
use wb_query::result::ResultSet;
use wb_query::scripted::ScriptedTransport;
use wb_query::transport::{Caps, Finish, QueryEvent};

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/http/26.9")
}

/// Every `catalog-*` cassette (one per file).
fn all() -> Vec<Cassette> {
    let mut files: Vec<_> = std::fs::read_dir(dir())
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("catalog-") && n.ends_with(".json"))
        })
        .collect();
    files.sort();
    files
        .iter()
        .flat_map(|f| cassette::load(f).unwrap())
        .collect()
}

/// One cassette's body decoded as the transport would.
fn rows(_file: &str, case: &str) -> ResultSet {
    let c = all()
        .into_iter()
        .find(|c| c.case == case)
        .unwrap_or_else(|| panic!("no case {case}"));
    let body: Vec<u8> = c
        .response
        .chunks
        .iter()
        .flat_map(|ch| ch.bytes().unwrap())
        .collect();
    let mut d = RowDecoder::new(WireFormat::CompactWithNamesAndTypes, 100_000);
    let mut evs = d.feed(&body);
    evs.extend(d.finish());
    let mut rs = ResultSet::default();
    for ev in evs {
        match ev {
            QueryEvent::Schema(s) => rs = ResultSet::new(s),
            QueryEvent::Rows(c) => rs.push(c),
            QueryEvent::Failed(e) => panic!("{case}: {e}"),
            _ => {}
        }
    }
    rs
}

#[test]
fn classify_engine_maps_every_badge() {
    let refreshable =
        "CREATE MATERIALIZED VIEW a.r REFRESH EVERY 1 HOUR TO a.t (`h` DateTime) AS SELECT 1";
    let plain_mv = "CREATE MATERIALIZED VIEW a.m TO a.t (`refresh` UInt8) AS SELECT 1 AS refresh";
    let cases: &[(&str, Option<&str>, ObjectKind, &str)] = &[
        ("MergeTree", None, ObjectKind::Table, "MT"),
        ("ReplicatedMergeTree", None, ObjectKind::Table, "MT"),
        ("SharedMergeTree", None, ObjectKind::Table, "MT"),
        ("ReplacingMergeTree", None, ObjectKind::Table, "RMT"),
        (
            "ReplicatedReplacingMergeTree",
            None,
            ObjectKind::Table,
            "RMT",
        ),
        ("SharedReplacingMergeTree", None, ObjectKind::Table, "RMT"),
        ("SummingMergeTree", None, ObjectKind::Table, "SMT"),
        (
            "ReplicatedAggregatingMergeTree",
            None,
            ObjectKind::Table,
            "AMT",
        ),
        ("CollapsingMergeTree", None, ObjectKind::Table, "CMT"),
        (
            "VersionedCollapsingMergeTree",
            None,
            ObjectKind::Table,
            "VCMT",
        ),
        (
            "SharedVersionedCollapsingMergeTree",
            None,
            ObjectKind::Table,
            "VCMT",
        ),
        ("GraphiteMergeTree", None, ObjectKind::Table, "MT"),
        ("View", None, ObjectKind::View, "V"),
        (
            "MaterializedView",
            Some(plain_mv),
            ObjectKind::MaterializedView,
            "MV",
        ),
        ("MaterializedView", None, ObjectKind::MaterializedView, "MV"),
        (
            "MaterializedView",
            Some(refreshable),
            ObjectKind::MaterializedView,
            "RMV",
        ),
        ("Dictionary", None, ObjectKind::Dictionary, "D"),
        ("Distributed", None, ObjectKind::Table, "Dist"),
        ("Kafka", None, ObjectKind::Table, "Kafka"),
        ("S3Queue", None, ObjectKind::Table, "S3Q"),
        ("Memory", None, ObjectKind::Table, "Mem"),
        ("Log", None, ObjectKind::Table, "Log"),
        ("TinyLog", None, ObjectKind::Table, "Log"),
        ("StripeLog", None, ObjectKind::Table, "Log"),
        ("Null", None, ObjectKind::Table, "Null"),
        ("Buffer", None, ObjectKind::Table, "Buf"),
        ("SystemEvents", None, ObjectKind::Table, "Sys"),
        ("PostgreSQL", None, ObjectKind::Table, "Ext"),
        ("S3", None, ObjectKind::Table, "Ext"),
        ("MySQL", None, ObjectKind::Table, "Ext"),
    ];
    for &(engine, q, kind, badge) in cases {
        assert_eq!(classify_engine(engine, q), (kind, badge), "{engine} {q:?}");
    }
    assert_eq!(
        base_engine("ReplicatedReplacingMergeTree"),
        "ReplacingMergeTree"
    );
    assert_eq!(base_engine("SharedMergeTree"), "MergeTree");
    assert_eq!(base_engine("ReplicatedFoo"), "ReplicatedFoo");
}

#[test]
fn mv_targets_come_from_the_to_clause() {
    use wb_query::catalog::engine::mv_target;
    let q = "CREATE MATERIALIZED VIEW a.m TO b.`t x` (`h` DateTime) AS SELECT 1";
    assert_eq!(mv_target(q, "a"), Some(("b".into(), "t x".into())));
    let q = "CREATE MATERIALIZED VIEW a.m TO t AS SELECT 1";
    assert_eq!(mv_target(q, "a"), Some(("a".into(), "t".into())));
    let q = "CREATE MATERIALIZED VIEW a.m ENGINE = MergeTree ORDER BY x AS SELECT 1 AS x";
    assert_eq!(mv_target(q, "a"), None);
}

#[test]
fn databases_decode_with_counts_and_sizes() {
    let mut dbs = decode::databases(&rows("catalog-databases", "catalog-databases"));
    decode::merge_database_stats(
        &mut dbs,
        &rows("catalog-databases", "catalog-db-tables"),
        &rows("catalog-databases", "catalog-db-sizes"),
    );
    let names: Vec<&str> = dbs.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "INFORMATION_SCHEMA",
            "analytics",
            "default",
            "information_schema",
            "logs",
            "system"
        ]
    );
    let a = &dbs[1];
    assert_eq!(a.comment, "Product analytics");
    assert_eq!(a.engine, "Atomic");
    assert_eq!(a.tables, 16);
    assert!(a.bytes > 0 && a.rows > 0);
    let d = &dbs[2];
    assert_eq!((d.tables, d.bytes, d.rows), (0, 0, 0), "an empty database");
}

#[test]
fn tables_parts_and_dictionaries_decode_and_fold_inner_tables() {
    let tables = decode::tables(
        "analytics",
        &rows("catalog-tables", "catalog-tables-analytics"),
    );
    let parts = decode::parts(&rows("catalog-parts", "catalog-parts-analytics"));
    let dicts = decode::dictionaries(&rows(
        "catalog-dictionaries",
        "catalog-dictionaries-analytics",
    ));
    assert!(tables.iter().any(|t| t.name.starts_with(".inner_id.")));
    let events = tables.iter().find(|t| t.name == "events").unwrap();
    assert_eq!((events.kind, events.badge), (ObjectKind::Table, "MT"));
    assert_eq!(events.partition_key, "toYYYYMM(ts)");
    assert_eq!(events.sorting_key, "kind, user_id, ts");
    assert_eq!(events.primary_key, "kind, user_id");
    assert_eq!(events.sampling_key, "user_id");
    assert_eq!(events.comment, "Raw product events");
    assert_eq!(events.total_rows, Some(70_000));
    assert!(!events.modified.is_empty());
    let rmv = tables.iter().find(|t| t.name == "rmv_daily").unwrap();
    assert!(rmv.refreshable && rmv.badge == "RMV");
    assert_eq!(
        rmv.mv_target,
        Some(("analytics".into(), "events_hourly".into()))
    );
    let mv = tables
        .iter()
        .find(|t| t.name == "mv_events_hourly")
        .unwrap();
    assert_eq!((mv.badge, mv.refreshable), ("MV", false));
    assert_eq!(
        mv.mv_target,
        Some(("analytics".into(), "events_hourly".into()))
    );
    let dict = tables.iter().find(|t| t.name == "dict_geo").unwrap();
    assert_eq!((dict.kind, dict.total_rows), (ObjectKind::Dictionary, None));
    let badges: Vec<&str> = tables.iter().map(|t| t.badge).collect();
    for b in [
        "MT", "RMT", "SMT", "AMT", "CMT", "V", "MV", "RMV", "D", "Mem", "Null", "Log",
    ] {
        assert!(badges.contains(&b), "no {b} in {badges:?}");
    }
    let ev = &parts["events"];
    assert_eq!((ev.rows, ev.parts), (70_000, 3));
    assert!(ev.compressed > 0 && ev.uncompressed > ev.compressed && ev.bytes_on_disk > 0);
    assert_eq!(dicts.len(), 1);
    assert_eq!(dicts[0].status, "LOADED");
    assert_eq!(dicts[0].kind, "Hashed");
    assert_eq!(dicts[0].elements, 2);

    let o = DbObjects::new(tables, parts, dicts);
    assert!(
        o.tables.iter().all(|t| !t.name.starts_with('.')),
        "inner tables are not listed"
    );
    assert_eq!(
        o.sizes["mv_inner"].rows, 4,
        "the inner table's parts are the MV's"
    );
    assert!(
        !o.sizes.contains_key("mv_events_hourly"),
        "a TO view has no parts of its own"
    );
    assert!(o.dict("dict_geo").is_some());
}

#[test]
fn columns_decode_with_key_markers_and_types() {
    let cols = decode::columns(&rows("catalog-columns", "catalog-columns-events"));
    let names: Vec<&str> = cols.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["ts", "user_id", "kind", "payload"]);
    assert!(cols[0].in_partition_key && cols[0].in_sorting_key && !cols[0].in_primary_key);
    assert!(cols[1].in_primary_key && cols[1].in_sampling_key);
    assert_eq!(cols[2].type_text, "LowCardinality(String)");
    assert_eq!(cols[3].codec, "CODEC(ZSTD(3))");
    assert_eq!(cols[3].comment, "raw JSON");
    let odd = decode::columns(&rows("catalog-columns", "catalog-columns-my-table"));
    assert_eq!(odd[0].name, "a.b");
    let dt = decode::columns(&rows("catalog-columns", "catalog-columns-requests"));
    assert_eq!(dt[0].type_text, "DateTime64(3)");
}

#[test]
fn search_fingerprint_and_ddl_decode() {
    let hits = decode::object_hits(&rows("catalog-search", "catalog-search-req"));
    assert_eq!(hits.len(), 1);
    assert_eq!(
        (hits[0].database.as_str(), hits[0].table.as_str()),
        ("logs", "requests")
    );
    let cols = decode::column_hits(&rows("catalog-search", "catalog-search-columns-req"));
    assert!(cols.iter().all(|h| h.column.is_some()));
    let (n, m) = decode::fingerprint(&rows("catalog-fingerprint", "catalog-fingerprint"));
    assert!(n > 0 && !m.is_empty());
    let ddl =
        decode::first_text(&rows("catalog-show-create", "catalog-show-create-events")).unwrap();
    assert!(ddl.starts_with("CREATE TABLE analytics.events\n"));
}

/// A local `HttpDirect` on a fake serving every catalog cassette.
async fn http() -> (FakeClickHouse, HttpDirect) {
    let fake = FakeClickHouse::with(all()).await;
    let h = HttpDirect::new(HttpEndpoint::local(fake.port())).unwrap();
    (fake, h)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn catalog_runs_marked_readonly_queries_with_http_parameters() {
    let (fake, h) = http().await;
    let c = Catalog::new(&h);
    let dbs = c.databases().await.unwrap();
    assert_eq!(dbs.len(), 6);
    let o = c.objects("analytics").await.unwrap();
    assert!(o.table("events").is_some());
    let cols = c.columns("analytics", "my table").await.unwrap();
    assert_eq!(cols.len(), 2);
    let hits = c.search("req", false).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert!(c.fingerprint().await.unwrap().0 > 0);
    let ddl = c
        .show_create(ObjectKind::Table, "analytics", "my table")
        .await
        .unwrap();
    assert!(ddl.contains("`my table`"));
    let db = c.show_create_database("analytics").await.unwrap();
    assert!(db.starts_with("CREATE DATABASE analytics"));
    let reqs = fake.requests();
    let app: Vec<_> = reqs
        .iter()
        .filter(|r| !r.body.starts_with("/* chwb:probe */"))
        .collect();
    assert!(app.iter().all(|r| r.body.starts_with("/* chwb:schema */ ")));
    assert!(app.iter().all(|r| r.param("readonly") == Some("2")));
    assert!(app.iter().all(|r| r.param("session_id").is_none()));
    let col = app
        .iter()
        .find(|r| r.body.contains("system.columns WHERE database"))
        .unwrap();
    assert_eq!(col.param("param_db"), Some("analytics"));
    assert_eq!(col.param("param_t"), Some("my table"));
    assert!(
        col.body.contains("{t:String}"),
        "the SQL keeps its placeholder"
    );
}

#[tokio::test(start_paused = true)]
async fn without_parameters_values_are_inlined_as_literals() {
    let done = || vec![(Duration::ZERO, QueryEvent::Finished(Finish::default()))];
    let t = Arc::new(ScriptedTransport::new(done(), Caps::QUERY_API).then(done()));
    let c = Catalog::new(t.as_ref());
    c.columns("it's", "a\\b").await.unwrap();
    let r = &t.requests()[0];
    assert!(r.params.is_empty());
    assert!(
        r.sql.contains("database = 'it\\'s' AND table = 'a\\\\b'"),
        "{}",
        r.sql
    );
    assert_eq!(r.tag, Some(queries::TAG));
}

#[test]
fn parameter_values_are_escaped_and_names_quoted() {
    assert_eq!(queries::escape_param("a\tb\\c"), "a\\tb\\\\c");
    assert_eq!(
        queries::qualified("analytics", "my table"),
        "analytics.`my table`"
    );
    assert_eq!(
        queries::show_create(ObjectKind::Dictionary, "a", "select"),
        "SHOW CREATE DICTIONARY a.`select`"
    );
    assert_eq!(
        queries::show_create_database("analytics"),
        "SHOW CREATE DATABASE analytics"
    );
}
