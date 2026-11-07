//! Golden cases for the Table page's SQL (WB-033): `build_select` per operator, `IN` as
//! `Array(T)`, `IS NULL`, `LowCardinality` stripped, `FINAL` before `SAMPLE`, odd identifiers,
//! the inlined Query API form; `build_count`, `ttl_clause` on three create queries and
//! `data_policy` per engine family.

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design

use super::*;
use wb_query::types::parse_type;

fn table(engine: &str, sorting: &str, sampling: &str) -> TableInfo {
    TableInfo {
        database: "analytics".into(),
        name: "orders".into(),
        engine: engine.into(),
        engine_full: String::new(),
        kind: ObjectKind::Table,
        badge: "MT",
        uuid: String::new(),
        total_rows: Some(1000),
        total_bytes: None,
        comment: String::new(),
        partition_key: String::new(),
        sorting_key: sorting.into(),
        primary_key: sorting.into(),
        sampling_key: sampling.into(),
        refreshable: false,
        mv_target: None,
        modified: String::new(),
    }
}

fn col(name: &str, ty: &str) -> ColumnInfo {
    ColumnInfo {
        name: name.into(),
        type_text: ty.into(),
        ty: parse_type(ty),
        default_kind: String::new(),
        default_expression: String::new(),
        comment: String::new(),
        codec: String::new(),
        in_partition_key: false,
        in_sorting_key: false,
        in_primary_key: false,
        in_sampling_key: false,
        compressed: 0,
        uncompressed: 0,
    }
}

fn cols() -> Vec<ColumnInfo> {
    vec![
        col("ts", "DateTime"),
        col("user_id", "UInt64"),
        col("status", "LowCardinality(String)"),
        col("note", "Nullable(String)"),
        col("tag", "LowCardinality(Nullable(String))"),
        col("odd name`x", "String"),
    ]
}

fn f(column: &str, op: FilterOp, value: &str) -> Filter {
    Filter {
        column: column.into(),
        op,
        value: value.into(),
    }
}

fn q(filters: Vec<Filter>) -> DataQuery {
    DataQuery {
        filters,
        ..DataQuery::default()
    }
}

fn params(v: &[(&str, &str)]) -> BTreeMap<String, String> {
    v.iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

#[test]
fn no_filters_orders_by_the_sorting_key() {
    let t = table("MergeTree", "user_id, ts", "");
    let (sql, p) = build_select(&t, &cols(), &q(vec![]), false);
    assert_eq!(
        sql,
        "SELECT * FROM analytics.orders ORDER BY user_id, ts LIMIT 200 OFFSET 0"
    );
    assert!(p.is_empty());
    // No sorting key (or tuple()): no ORDER BY.
    for k in ["", "tuple()"] {
        let t = table("MergeTree", k, "");
        let (sql, _) = build_select(&t, &cols(), &q(vec![]), false);
        assert_eq!(sql, "SELECT * FROM analytics.orders LIMIT 200 OFFSET 0");
    }
}

#[test]
fn every_comparison_operator_binds_a_typed_parameter() {
    let t = table("MergeTree", "", "");
    for (op, sym) in [
        (FilterOp::Eq, "="),
        (FilterOp::Ne, "!="),
        (FilterOp::Lt, "<"),
        (FilterOp::Le, "<="),
        (FilterOp::Gt, ">"),
        (FilterOp::Ge, ">="),
    ] {
        let (sql, p) = build_select(&t, &cols(), &q(vec![f("user_id", op, "42")]), false);
        assert_eq!(
            sql,
            format!(
                "SELECT * FROM analytics.orders WHERE user_id {sym} {{f0:UInt64}} LIMIT 200 OFFSET 0"
            )
        );
        assert_eq!(p, params(&[("f0", "42")]));
    }
    for (op, sym) in [
        (FilterOp::Like, "LIKE"),
        (FilterOp::ILike, "ILIKE"),
        (FilterOp::NotLike, "NOT LIKE"),
    ] {
        let (sql, p) = build_select(&t, &cols(), &q(vec![f("note", op, "%x%")]), false);
        assert_eq!(
            sql,
            format!(
                "SELECT * FROM analytics.orders WHERE note {sym} {{f0:String}} LIMIT 200 OFFSET 0"
            )
        );
        assert_eq!(p, params(&[("f0", "%x%")]));
    }
}

#[test]
fn filters_combine_with_and_and_strip_low_cardinality() {
    let t = table("MergeTree", "ts", "");
    let query = DataQuery {
        filters: vec![
            f("status", FilterOp::Eq, "paid"),
            f("ts", FilterOp::Ge, "2026-11-01 00:00:00"),
            f("tag", FilterOp::Eq, "a\tb"),
        ],
        order: Some(("ts".into(), SortDir::Descending)),
        page: 2,
        ..DataQuery::default()
    };
    let (sql, p) = build_select(&t, &cols(), &query, false);
    assert_eq!(
        sql,
        "SELECT * FROM analytics.orders WHERE status = {f0:String} AND ts >= {f1:DateTime} AND tag = {f2:Nullable(String)} ORDER BY ts DESC LIMIT 200 OFFSET 400"
    );
    // Values are in ClickHouse's escaped text form.
    assert_eq!(
        p,
        params(&[
            ("f0", "paid"),
            ("f1", "2026-11-01 00:00:00"),
            ("f2", "a\\tb")
        ])
    );
}

#[test]
fn in_takes_an_array_and_null_tests_take_nothing() {
    let t = table("MergeTree", "", "");
    let (sql, p) = build_select(
        &t,
        &cols(),
        &q(vec![
            f("status", FilterOp::In, "paid, it's"),
            f("user_id", FilterOp::In, "1,2 ,3"),
            f("note", FilterOp::IsNull, "ignored"),
            f("note", FilterOp::IsNotNull, ""),
        ]),
        false,
    );
    assert_eq!(
        sql,
        "SELECT * FROM analytics.orders WHERE status IN {f0:Array(String)} AND user_id IN {f1:Array(UInt64)} AND note IS NULL AND note IS NOT NULL LIMIT 200 OFFSET 0"
    );
    assert_eq!(
        p,
        params(&[("f0", "['paid', 'it\\'s']"), ("f1", "[1, 2, 3]")])
    );
}

#[test]
fn final_comes_before_sample_and_each_only_where_it_applies() {
    let t = table("ReplicatedReplacingMergeTree", "id", "id");
    let query = DataQuery {
        sample: Some(0.1),
        final_: true,
        ..DataQuery::default()
    };
    let (sql, _) = build_select(&t, &cols(), &query, false);
    assert_eq!(
        sql,
        "SELECT * FROM analytics.orders FINAL SAMPLE 0.1 ORDER BY id LIMIT 200 OFFSET 0"
    );
    // A plain MergeTree has no FINAL; no sampling key, no SAMPLE.
    let t = table("MergeTree", "id", "");
    let (sql, _) = build_select(&t, &cols(), &query, false);
    assert_eq!(
        sql,
        "SELECT * FROM analytics.orders ORDER BY id LIMIT 200 OFFSET 0"
    );
    // The ratio is clamped to 0.001..1.
    let t = table("MergeTree", "", "id");
    let query = DataQuery {
        sample: Some(5.0),
        ..DataQuery::default()
    };
    assert!(
        build_select(&t, &cols(), &query, false)
            .0
            .contains(" SAMPLE 1 ")
    );
    for e in [
        "ReplacingMergeTree",
        "CollapsingMergeTree",
        "VersionedCollapsingMergeTree",
        "SummingMergeTree",
        "AggregatingMergeTree",
        "SharedAggregatingMergeTree",
    ] {
        assert!(supports_final(e), "{e}");
    }
    assert!(!supports_final("MergeTree") && !supports_final("Distributed"));
}

#[test]
fn odd_identifiers_are_quoted() {
    let mut t = table("MergeTree", "", "");
    t.database = "my db".into();
    t.name = "events".into();
    let query = DataQuery {
        filters: vec![f("odd name`x", FilterOp::Eq, "v")],
        order: Some(("odd name`x".into(), SortDir::Ascending)),
        ..DataQuery::default()
    };
    let (sql, _) = build_select(&t, &cols(), &query, false);
    assert_eq!(
        sql,
        "SELECT * FROM `my db`.`events` WHERE `odd name\\`x` = {f0:String} ORDER BY `odd name\\`x` ASC LIMIT 200 OFFSET 0"
    );
}

#[test]
fn the_query_api_form_inlines_casts_and_leaves_no_parameters() {
    let t = table("MergeTree", "ts", "");
    let query = q(vec![
        f("status", FilterOp::Eq, "it's"),
        f("user_id", FilterOp::In, "1, 2"),
        f("note", FilterOp::Like, "a\\b%"),
        f("", FilterOp::Expr, "user_id % 2 = 0"),
    ]);
    let (sql, p) = build_select(&t, &cols(), &query, true);
    assert!(p.is_empty());
    assert!(!sql.contains('{'), "{sql}");
    assert_eq!(
        sql,
        "SELECT * FROM analytics.orders WHERE status = CAST('it\\'s' AS String) AND user_id IN CAST('[1, 2]' AS Array(UInt64)) AND note LIKE CAST('a\\\\b%' AS String) AND (user_id % 2 = 0) ORDER BY ts LIMIT 200 OFFSET 0"
    );
}

#[test]
fn count_runs_only_with_filters_sample_or_final() {
    let t = table("ReplacingMergeTree", "id", "id");
    assert!(build_count(&t, &cols(), &q(vec![]), false).is_none());
    let (sql, p) = build_count(
        &t,
        &cols(),
        &q(vec![f("status", FilterOp::Eq, "paid")]),
        false,
    )
    .expect("a count");
    assert_eq!(
        sql,
        "SELECT count() FROM analytics.orders WHERE status = {f0:String}"
    );
    assert_eq!(p, params(&[("f0", "paid")]));
    let sampled = DataQuery {
        sample: Some(0.5),
        ..DataQuery::default()
    };
    assert_eq!(
        build_count(&t, &cols(), &sampled, false)
            .map(|c| c.0)
            .as_deref(),
        Some("SELECT count() FROM analytics.orders SAMPLE 0.5")
    );
    let fin = DataQuery {
        final_: true,
        ..DataQuery::default()
    };
    assert_eq!(
        build_count(&t, &cols(), &fin, false)
            .map(|c| c.0)
            .as_deref(),
        Some("SELECT count() FROM analytics.orders FINAL")
    );
    // FINAL on an engine without it, or SAMPLE without a key, needs no count.
    let plain = table("MergeTree", "id", "");
    assert!(build_count(&plain, &cols(), &fin, false).is_none());
    assert!(build_count(&plain, &cols(), &sampled, false).is_none());
}

#[test]
fn ttl_clause_reads_the_top_level_clause() {
    let none = "CREATE TABLE analytics.orders (`id` UInt64, `ts` DateTime TTL ts + toIntervalDay(1)) ENGINE = MergeTree ORDER BY id SETTINGS index_granularity = 8192";
    assert_eq!(ttl_clause(none), None, "a column TTL is not the table's");
    let simple = "CREATE TABLE analytics.orders (`id` UInt64, `ts` DateTime) ENGINE = MergeTree ORDER BY id TTL ts + toIntervalDay(90)";
    assert_eq!(
        ttl_clause(simple).as_deref(),
        Some("ts + toIntervalDay(90)")
    );
    let settings = "CREATE TABLE analytics.orders (`id` UInt64, `ts` DateTime, `note` String DEFAULT 'TTL x') ENGINE = MergeTree ORDER BY id TTL ts + toIntervalDay(30) DELETE, ts + toIntervalDay(7) TO VOLUME 'cold' SETTINGS index_granularity = 8192 COMMENT 'TTL in a comment'";
    assert_eq!(
        ttl_clause(settings).as_deref(),
        Some("ts + toIntervalDay(30) DELETE, ts + toIntervalDay(7) TO VOLUME 'cold'")
    );
    let in_string = "CREATE TABLE analytics.orders (`id` UInt64) ENGINE = MergeTree ORDER BY id COMMENT 'keeps a TTL of 90 days'";
    assert_eq!(ttl_clause(in_string), None, "TTL inside a string");
    let captured = include_str!("../../../../../fixtures/http/26.9/table-info-events.json");
    let v: serde_json::Value = serde_json::from_str(captured).unwrap();
    let body = v["response"]["chunks"][0]["body"].as_str().unwrap();
    let row: Vec<serde_json::Value> = serde_json::from_str(body.lines().nth(2).unwrap()).unwrap();
    let create = row[13].as_str().unwrap();
    assert_eq!(
        ttl_clause(create).as_deref(),
        Some("ts + toIntervalDay(90)")
    );
}

#[test]
fn data_policy_disables_streams_and_banners_views_distributed_and_external() {
    for e in STREAM_ENGINES {
        assert_eq!(data_policy(e), DataPolicy::Disabled(STREAM_NOTE), "{e}");
    }
    for e in [
        "Kafka",
        "RabbitMQ",
        "NATS",
        "S3Queue",
        "AzureQueue",
        "FileLog",
        "RedisStreams",
    ] {
        assert!(matches!(data_policy(e), DataPolicy::Disabled(_)), "{e}");
    }
    for e in ["View", "LiveView", "WindowView"] {
        assert_eq!(data_policy(e), DataPolicy::Banner(VIEW_NOTE), "{e}");
    }
    assert_eq!(
        data_policy("Distributed"),
        DataPolicy::Banner(DISTRIBUTED_NOTE)
    );
    for e in [
        "MySQL",
        "PostgreSQL",
        "S3",
        "URL",
        "MongoDB",
        "Iceberg",
        "DeltaLake",
    ] {
        assert_eq!(data_policy(e), DataPolicy::Banner(EXTERNAL_NOTE), "{e}");
    }
    for e in [
        "MergeTree",
        "ReplicatedReplacingMergeTree",
        "Memory",
        "Dictionary",
        "MaterializedView",
    ] {
        assert_eq!(data_policy(e), DataPolicy::Allowed, "{e}");
    }
}

#[test]
fn ops_follow_the_column_type() {
    let ops = |t: &str| ops_for(&parse_type(t));
    assert!(ops("LowCardinality(String)").contains(&FilterOp::Like));
    assert!(!ops("UInt64").contains(&FilterOp::Like));
    assert!(!ops("UInt64").contains(&FilterOp::IsNull));
    assert!(ops("Nullable(UInt64)").contains(&FilterOp::IsNull));
    assert_eq!(ops("Array(String)"), vec![FilterOp::Expr]);
    for o in FilterOp::ALL {
        assert_eq!(FilterOp::from_label(o.label()), Some(o));
    }
}

#[test]
fn a_materialized_view_reads_its_target_and_distributed_names_its_local_table() {
    let mut t = table("MaterializedView", "", "");
    t.kind = ObjectKind::MaterializedView;
    t.name = "mv_hourly".into();
    t.mv_target = Some(("rollups".into(), "events_hourly".into()));
    let (sql, _) = build_select(&t, &cols(), &q(vec![]), false);
    assert_eq!(
        sql,
        "SELECT * FROM rollups.events_hourly LIMIT 200 OFFSET 0"
    );
    assert_eq!(
        distributed_local("Distributed('default', 'analytics', 'events_local', rand())"),
        Some(("default".into(), "analytics".into(), "events_local".into()))
    );
    assert_eq!(
        distributed_local("Distributed(cluster_a, analytics, events_local)"),
        Some((
            "cluster_a".into(),
            "analytics".into(),
            "events_local".into()
        ))
    );
    assert_eq!(distributed_local("MergeTree ORDER BY id"), None);
}
