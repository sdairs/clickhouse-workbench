//! WB-034: `sql::refs`, `engine_args`, `view_header` and `tokenize` on a table of selects.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;

/// `(select, tables, table functions, lookups as "function:target")`.
type RefsCase = (
    &'static str,
    &'static [&'static str],
    &'static [&'static str],
    &'static [&'static str],
);

fn render(table: &wb_lineage::sql::TableRef) -> String {
    use wb_lineage::ids::quote_part;
    match &table.database {
        Some(db) => format!("{}.{}", quote_part(db), quote_part(&table.name)),
        None => quote_part(&table.name),
    }
}

const REFS_CASES: &[RefsCase] = &[
    ("SELECT * FROM raw.events", &["raw.events"], &[], &[]),
    ("SELECT * FROM events", &["events"], &[], &[]),
    (
        "SELECT * FROM `my.db`.`tab.le`",
        &["`my.db`.`tab.le`"],
        &[],
        &[],
    ),
    (
        "SELECT * FROM \"raw\".\"events\"",
        &["raw.events"],
        &[],
        &[],
    ),
    ("SELECT * FROM `we``ird`.t", &["`we``ird`.t"], &[], &[]),
    (
        "SELECT a FROM raw.a JOIN raw.b ON a.id = b.id",
        &["raw.a", "raw.b"],
        &[],
        &[],
    ),
    (
        "SELECT * FROM raw.a LEFT JOIN raw.b USING id",
        &["raw.a", "raw.b"],
        &[],
        &[],
    ),
    (
        "SELECT * FROM raw.a ANY LEFT JOIN raw.b USING id",
        &["raw.a", "raw.b"],
        &[],
        &[],
    ),
    (
        "SELECT * FROM raw.a GLOBAL INNER JOIN raw.b USING id",
        &["raw.a", "raw.b"],
        &[],
        &[],
    ),
    (
        "SELECT * FROM raw.a CROSS JOIN raw.b",
        &["raw.a", "raw.b"],
        &[],
        &[],
    ),
    (
        "SELECT * FROM raw.a ASOF JOIN raw.b ON a.t >= b.t",
        &["raw.a", "raw.b"],
        &[],
        &[],
    ),
    (
        "SELECT * FROM raw.a LEFT SEMI JOIN raw.b USING id",
        &["raw.a", "raw.b"],
        &[],
        &[],
    ),
    (
        "SELECT * FROM raw.a FULL OUTER JOIN raw.b USING id",
        &["raw.a", "raw.b"],
        &[],
        &[],
    ),
    (
        "SELECT x FROM raw.a ARRAY JOIN arr AS x",
        &["raw.a"],
        &[],
        &[],
    ),
    (
        "SELECT x FROM raw.a LEFT ARRAY JOIN arr",
        &["raw.a"],
        &[],
        &[],
    ),
    (
        "SELECT * FROM raw.a, raw.b AS bb, raw.c",
        &["raw.a", "raw.b", "raw.c"],
        &[],
        &[],
    ),
    (
        "SELECT * FROM raw.a t1 JOIN raw.b t2 ON t1.x = t2.x",
        &["raw.a", "raw.b"],
        &[],
        &[],
    ),
    (
        "SELECT * FROM raw.a FINAL WHERE x > 1",
        &["raw.a"],
        &[],
        &[],
    ),
    (
        "SELECT * FROM (SELECT * FROM raw.sub) AS s",
        &["raw.sub"],
        &[],
        &[],
    ),
    (
        "SELECT * FROM (SELECT * FROM (SELECT x FROM raw.deep))",
        &["raw.deep"],
        &[],
        &[],
    ),
    (
        "SELECT x FROM raw.a UNION ALL SELECT x FROM raw.b",
        &["raw.a", "raw.b"],
        &[],
        &[],
    ),
    (
        "SELECT * FROM raw.a WHERE id IN (SELECT id FROM raw.b)",
        &["raw.a", "raw.b"],
        &[],
        &[],
    ),
    (
        "SELECT * FROM raw.a WHERE id IN raw.ids",
        &["raw.a", "raw.ids"],
        &[],
        &[],
    ),
    (
        "SELECT * FROM raw.a WHERE id NOT IN raw.ids",
        &["raw.a", "raw.ids"],
        &[],
        &[],
    ),
    (
        "SELECT * FROM raw.a WHERE id GLOBAL IN raw.ids",
        &["raw.a", "raw.ids"],
        &[],
        &[],
    ),
    (
        "SELECT * FROM raw.a WHERE id IN (1, 2, 3)",
        &["raw.a"],
        &[],
        &[],
    ),
    (
        "SELECT * FROM raw.a WHERE (x, y) IN tuple((1, 2))",
        &["raw.a"],
        &[],
        &[],
    ),
    (
        "WITH c AS (SELECT * FROM raw.src) SELECT * FROM c",
        &["raw.src"],
        &[],
        &[],
    ),
    (
        "WITH c1 AS (SELECT 1 FROM raw.x), c2 AS (SELECT * FROM c1) SELECT * FROM c2 JOIN raw.y USING id",
        &["raw.x", "raw.y"],
        &[],
        &[],
    ),
    (
        "WITH 10 AS n SELECT * FROM raw.a LIMIT n",
        &["raw.a"],
        &[],
        &[],
    ),
    (
        "SELECT 1 -- FROM raw.fake\nFROM raw.real",
        &["raw.real"],
        &[],
        &[],
    ),
    (
        "SELECT /* JOIN raw.fake */ * FROM raw.real",
        &["raw.real"],
        &[],
        &[],
    ),
    (
        "/* a /* nested */ FROM raw.fake */ SELECT * FROM raw.real",
        &["raw.real"],
        &[],
        &[],
    ),
    (
        "SELECT 'x JOIN raw.fake' FROM raw.real WHERE s = 'FROM raw.fake2'",
        &["raw.real"],
        &[],
        &[],
    ),
    (
        "SELECT 'it\\'s FROM raw.fake', 'a''b JOIN raw.f' FROM raw.real",
        &["raw.real"],
        &[],
        &[],
    ),
    (
        "SELECT EXTRACT(DAY FROM ts) FROM raw.a",
        &["raw.a"],
        &[],
        &[],
    ),
    (
        "SELECT trim(BOTH ' ' FROM s), substring(s FROM 2) FROM raw.a",
        &["raw.a"],
        &[],
        &[],
    ),
    (
        "SELECT * FROM raw.a WHERE exists(SELECT 1 FROM raw.b)",
        &["raw.a", "raw.b"],
        &[],
        &[],
    ),
    (
        "SELECT dictGet('raw.d', 'v', k) FROM raw.a",
        &["raw.a"],
        &[],
        &["dictGet:raw.d"],
    ),
    (
        "SELECT dictHas('d2', k), dictGetStringOrDefault('raw.d3', 'v', k, '') FROM raw.a",
        &["raw.a"],
        &[],
        &["dictHas:d2", "dictGetStringOrDefault:raw.d3"],
    ),
    (
        "SELECT dictGetHierarchy('raw.h', k) FROM raw.a",
        &["raw.a"],
        &[],
        &["dictGetHierarchy:raw.h"],
    ),
    (
        "SELECT joinGet('raw.j', 'v', k) FROM raw.a",
        &["raw.a"],
        &[],
        &["joinGet:raw.j"],
    ),
    (
        "SELECT dictGet(name, 'v', k) FROM raw.a",
        &["raw.a"],
        &[],
        &[],
    ),
    (
        "SELECT * FROM s3('https://h.invalid/a/*.csv', NOSIGN, 'CSV')",
        &[],
        &["s3"],
        &[],
    ),
    (
        "SELECT * FROM s3Cluster('c', 'https://h.invalid/a/*.csv')",
        &[],
        &["s3Cluster"],
        &[],
    ),
    (
        "SELECT * FROM url('https://h.invalid/a.csv', 'CSV')",
        &[],
        &["url"],
        &[],
    ),
    (
        "SELECT * FROM remote('h.invalid:9000', raw, events)",
        &[],
        &["remote"],
        &[],
    ),
    (
        "SELECT * FROM remoteSecure('h.invalid:9440', 'raw.events', 'u', 'p')",
        &[],
        &["remoteSecure"],
        &[],
    ),
    (
        "SELECT * FROM cluster('wb_local', raw.events)",
        &[],
        &["cluster"],
        &[],
    ),
    (
        "SELECT * FROM clusterAllReplicas('wb_local', raw, events)",
        &[],
        &["clusterAllReplicas"],
        &[],
    ),
    (
        "SELECT * FROM postgresql('pg.invalid:5432', 'app', 'users', 'u', 'p')",
        &[],
        &["postgresql"],
        &[],
    ),
    (
        "SELECT * FROM mysql('my.invalid:3306', 'app', 'users', 'u', 'p')",
        &[],
        &["mysql"],
        &[],
    ),
    (
        "SELECT * FROM mongodb('mg.invalid:27017', 'app', 'users', 'u', 'p', 'x String')",
        &[],
        &["mongodb"],
        &[],
    ),
    ("SELECT * FROM file('in/*.csv', 'CSV')", &[], &["file"], &[]),
    (
        "SELECT * FROM iceberg('https://h.invalid/warehouse/t/')",
        &[],
        &["iceberg"],
        &[],
    ),
    (
        "SELECT * FROM icebergS3('https://h.invalid/warehouse/t/')",
        &[],
        &["icebergS3"],
        &[],
    ),
    (
        "SELECT * FROM deltaLake('https://h.invalid/lake/t/')",
        &[],
        &["deltaLake"],
        &[],
    ),
    (
        "SELECT * FROM azureBlobStorage('https://acct.invalid', 'c', 'p/*.json')",
        &[],
        &["azureBlobStorage"],
        &[],
    ),
    (
        "SELECT * FROM gcs('https://storage.invalid/b/p/*.parquet')",
        &[],
        &["gcs"],
        &[],
    ),
    (
        "SELECT * FROM hdfs('hdfs://nn.invalid:9000/p/*', 'CSV')",
        &[],
        &["hdfs"],
        &[],
    ),
    ("SELECT number FROM numbers(10)", &[], &["numbers"], &[]),
    (
        "SELECT * FROM raw.a JOIN s3('https://h.invalid/b.csv') AS s ON a.x = s.x",
        &["raw.a"],
        &["s3"],
        &[],
    ),
    (
        "SELECT * FROM remote('h.invalid', view(SELECT * FROM raw.v_inner))",
        &["raw.v_inner"],
        &["remote"],
        &[],
    ),
];

#[test]
fn sql_refs_cases() {
    assert!(REFS_CASES.len() >= 40);
    for (select, tables, functions, lookups) in REFS_CASES {
        let refs = wb_lineage::sql::refs(select).unwrap_or_else(|_| panic!("unbalanced: {select}"));
        let got: Vec<String> = refs.tables.iter().map(render).collect();
        assert_eq!(got, *tables, "tables of {select}");
        let got: Vec<&str> = refs.functions.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(got, *functions, "functions of {select}");
        let got: Vec<String> = refs
            .lookups
            .iter()
            .map(|l| format!("{}:{}", l.function, l.target))
            .collect();
        assert_eq!(got, *lookups, "lookups of {select}");
    }
}

#[test]
fn sql_refs_details() {
    use wb_lineage::sql::{Arg, refs};
    let r = refs("WITH c AS (SELECT * FROM raw.src) SELECT * FROM c JOIN raw.b USING id").unwrap();
    assert_eq!(r.ctes, BTreeSet::from(["c".to_string()]));
    assert_eq!(r.first_from, None, "the outer FROM is a CTE");
    let r = refs("SELECT * FROM raw.a JOIN raw.b USING id").unwrap();
    assert_eq!(r.first_from.as_ref().map(render).as_deref(), Some("raw.a"));
    let r = refs("SELECT * FROM (SELECT * FROM raw.a)").unwrap();
    assert_eq!(r.first_from, None);
    let r =
        refs("SELECT line FROM s3('https://h.invalid/logs/*.csv', NOSIGN, 'CSV', 'line String')")
            .unwrap();
    assert_eq!(
        r.functions[0].args,
        [
            Arg::Str("https://h.invalid/logs/*.csv".into()),
            Arg::Ident("NOSIGN".into()),
            Arg::Str("CSV".into()),
            Arg::Str("line String".into())
        ]
    );
    for broken in [
        "SELECT * FROM (raw.a",
        "SELECT 'unterminated FROM raw.a",
        "SELECT * FROM raw.a)",
        "SELECT /* open",
    ] {
        assert!(refs(broken).is_err(), "{broken}");
    }
    let engine = wb_lineage::sql::engine_args(
        "Kafka SETTINGS kafka_broker_list = 'k.invalid:9092', kafka_topic_list = 'events', kafka_num_consumers = 2",
    );
    assert_eq!(engine.name, "Kafka");
    assert_eq!(
        engine.settings.get("kafka_topic_list").map(String::as_str),
        Some("events")
    );
    assert_eq!(
        engine
            .settings
            .get("kafka_num_consumers")
            .map(String::as_str),
        Some("2")
    );
    assert_eq!(wb_lineage::sql::engine_args("`Null`").name, "Null");
    let header = wb_lineage::sql::view_header(
        "CREATE MATERIALIZED VIEW b.r REFRESH AFTER 30 MINUTE DEPENDS ON b.x, y TO b.t (`x` UInt64) AS SELECT 1",
    );
    assert_eq!(header.refresh.as_deref(), Some("AFTER 30 MINUTE"));
    assert_eq!(
        header.depends_on.iter().map(render).collect::<Vec<_>>(),
        ["b.x", "y"]
    );
    assert_eq!(header.to.as_ref().map(render).as_deref(), Some("b.t"));
    assert!(matches!(
        wb_lineage::sql::tokenize("a.`b`")[..],
        [
            wb_lineage::sql::Token::Word(_),
            _,
            wb_lineage::sql::Token::Quoted(_)
        ]
    ));
}
