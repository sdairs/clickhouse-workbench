//! Completion (WB-030): the context golden table, score tiers and ranking, `complete` over the
//! captured 26.9 functions with a 50 000-table catalog, accepting items, and the index loader
//! on `FakeClickHouse` (the 26.9 capture, and an older server without `system.keywords` or
//! documented functions).

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design

use std::path::{Path, PathBuf};
use std::time::Instant;

use wb_query::catalog::{
    CatalogSnapshot, ColumnInfo, DatabaseInfo, DbObjects, ObjectKind, TableInfo,
};
use wb_query::complete::loader::{self, IndexLoader, Probe};
use wb_query::complete::score::{HUMP, PREFIX, SUBSEQUENCE, SUBSTRING};
use wb_query::complete::{
    Completion, Context, Index, ItemKind, LIMIT, Parts, TableRef, analyze, apply, complete,
    context, score, statement_region,
};
use wb_query::decode::{RowDecoder, WireFormat};
use wb_query::fake::{Cassette, FakeClickHouse, cassette};
use wb_query::http::{HttpDirect, HttpEndpoint};
use wb_query::result::ResultSet;
use wb_query::transport::QueryEvent;
use wb_query::types::parse_type;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/http")
}

fn cassettes(dir: &str, prefix: &str) -> Vec<Cassette> {
    let mut files: Vec<_> = std::fs::read_dir(fixtures().join(dir))
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(prefix) && n.ends_with(".json"))
        })
        .collect();
    files.sort();
    files
        .iter()
        .flat_map(|f| cassette::load(f).unwrap())
        .collect()
}

/// One cassette's body decoded as the transport would.
fn rows(dir: &str, case: &str) -> ResultSet {
    let c = cassettes(dir, "completion-")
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

fn table(db: &str, name: &str, rows: Option<u64>) -> TableInfo {
    TableInfo {
        database: db.into(),
        name: name.into(),
        engine: "MergeTree".into(),
        engine_full: String::new(),
        kind: ObjectKind::Table,
        badge: "MT",
        uuid: String::new(),
        total_rows: rows,
        total_bytes: None,
        comment: String::new(),
        partition_key: String::new(),
        sorting_key: String::new(),
        primary_key: String::new(),
        sampling_key: String::new(),
        refreshable: false,
        mv_target: None,
        modified: String::new(),
    }
}

fn column(name: &str, ty: &str) -> ColumnInfo {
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

fn db(name: &str, tables: u64) -> DatabaseInfo {
    DatabaseInfo {
        name: name.into(),
        tables,
        ..DatabaseInfo::default()
    }
}

/// A small catalog: `analytics` (events, events_hourly, `my-table`, users) and `logs`.
fn catalog() -> CatalogSnapshot {
    let mut c = CatalogSnapshot::default();
    c.set_databases(vec![db("analytics", 4), db("logs", 1)]);
    c.set_objects(
        "analytics",
        DbObjects::new(
            vec![
                table("analytics", "events", Some(1_234_567)),
                table("analytics", "events_hourly", Some(24)),
                table("analytics", "my-table", None),
                table("analytics", "users", Some(3)),
            ],
            Default::default(),
            Vec::new(),
        ),
    );
    c.set_objects(
        "logs",
        DbObjects::new(
            vec![table("logs", "requests", None)],
            Default::default(),
            Vec::new(),
        ),
    );
    c.set_columns(
        "analytics",
        "events",
        vec![
            column("ts", "DateTime"),
            column("user_id", "UInt64"),
            column("kind", "LowCardinality(String)"),
        ],
    );
    c.set_columns(
        "analytics",
        "users",
        vec![column("user_id", "UInt64"), column("name", "String")],
    );
    c
}

/// The captured 26.9 parts (no server: decoded from the cassettes).
fn parts_26_9() -> Parts {
    let mut p = Parts::builtin();
    p.keywords = loader::decode_names(&rows("26.9", "completion-keywords"), "keyword");
    p.builtin_keywords = false;
    p.functions = loader::decode_functions(&rows("26.9", "completion-functions"));
    p.combinators = loader::decode_names(&rows("26.9", "completion-combinators"), "name");
    p.table_functions = loader::decode_named(&rows("26.9", "completion-table-functions"));
    p.formats = loader::decode_names(&rows("26.9", "completion-formats"), "name");
    p.engines = loader::decode_names(&rows("26.9", "completion-engines"), "name");
    p.settings = loader::decode_named(&rows("26.9", "completion-settings"));
    p.types = loader::decode_types(&rows("26.9", "completion-types"));
    p
}

fn index() -> Index {
    Index::from_parts(parts_26_9()).with_catalog(catalog())
}

fn r(db: Option<&str>, t: &str, alias: Option<&str>) -> TableRef {
    TableRef {
        db: db.map(str::to_owned),
        table: t.into(),
        alias: alias.map(str::to_owned),
    }
}

/// `|` marks the caret.
fn ctx(sql: &str) -> Context {
    let caret = sql.find('|').unwrap();
    let s = sql.replace('|', "");
    context(&s, caret)
}

#[test]
fn context_golden_table() {
    let ev = vec![r(None, "events", Some("e"))];
    let cases: Vec<(&str, Context)> = vec![
        ("SEL|", Context::StatementStart),
        ("|", Context::StatementStart),
        ("SELECT * FROM |", Context::TableRef { db: None }),
        ("SELECT * FROM ev|", Context::TableRef { db: None }),
        ("SELECT * FROM a JOIN |", Context::TableRef { db: None }),
        ("INSERT INTO |", Context::TableRef { db: None }),
        ("OPTIMIZE TABLE |", Context::TableRef { db: None }),
        ("DESCRIBE |", Context::TableRef { db: None }),
        ("TRUNCATE |", Context::TableRef { db: None }),
        ("UPDATE |", Context::TableRef { db: None }),
        ("EXISTS |", Context::TableRef { db: None }),
        ("SELECT 1 FROM a, |", Context::TableRef { db: None }),
        (
            "SELECT * FROM analytics.ev|",
            Context::TableRef {
                db: Some("analytics".into()),
            },
        ),
        (
            "SELECT e.| FROM events e",
            Context::ColumnOf {
                table: r(None, "events", Some("e")),
            },
        ),
        (
            "SELECT u.na| FROM analytics.users AS u",
            Context::ColumnOf {
                table: r(Some("analytics"), "users", Some("u")),
            },
        ),
        (
            "SELECT events.| FROM events",
            Context::ColumnOf {
                table: r(None, "events", None),
            },
        ),
        (
            "SELECT analytics.events.| FROM x",
            Context::ColumnOf {
                table: r(Some("analytics"), "events", None),
            },
        ),
        (
            "SELECT | FROM events e",
            Context::Expression { tables: ev.clone() },
        ),
        (
            "SELECT a, | FROM events e",
            Context::Expression { tables: ev.clone() },
        ),
        (
            "SELECT * FROM events e WHERE |",
            Context::Expression { tables: ev.clone() },
        ),
        (
            "SELECT * FROM events e PREWHERE |",
            Context::Expression { tables: ev.clone() },
        ),
        (
            "SELECT 1 FROM events e GROUP BY |",
            Context::Expression { tables: ev.clone() },
        ),
        (
            "SELECT 1 FROM events e ORDER BY a, |",
            Context::Expression { tables: ev.clone() },
        ),
        (
            "SELECT 1 FROM events e HAVING |",
            Context::Expression { tables: ev.clone() },
        ),
        (
            "SELECT count(| FROM events e",
            Context::Expression { tables: ev.clone() },
        ),
        (
            "SELECT 1 FROM events e JOIN users u ON |",
            Context::Expression {
                tables: vec![r(None, "events", Some("e")), r(None, "users", Some("u"))],
            },
        ),
        (
            "SELECT 1 FROM events e JOIN users u USING (|",
            Context::Expression {
                tables: vec![r(None, "events", Some("e")), r(None, "users", Some("u"))],
            },
        ),
        ("SELECT 1 FORMAT |", Context::Format),
        ("SELECT 1 SETTINGS |", Context::Setting),
        ("SELECT 1 SETTINGS max_threads = 1, |", Context::Setting),
        ("SET |", Context::Setting),
        ("CREATE TABLE t (a UInt8) ENGINE = |", Context::Engine),
        ("SELECT x::|", Context::Type),
        ("SELECT CAST(x AS |", Context::Type),
        ("CREATE TABLE t (id |", Context::Type),
        ("CREATE TABLE t (id UInt64, name |", Context::Type),
        (
            "SELECT 1 FROM events e LIMIT |",
            Context::Other { tables: ev.clone() },
        ),
        ("SELECT 'abc|' FROM t", Context::None),
        ("SELECT 'abc|", Context::None),
        ("SELECT 1 -- note|", Context::None),
        ("SELECT /* x| */ 1", Context::None),
        ("SELECT \"quo|ted\" FROM t", Context::None),
        ("SELECT * FROM `my-t|", Context::TableRef { db: None }),
    ];
    for (sql, want) in cases {
        assert_eq!(ctx(sql), want, "{sql}");
    }
}

#[test]
fn a_second_statement_is_read_on_its_own() {
    let buf = "SELECT * FROM users u;\nSELECT e.| FROM events e";
    let caret = buf.find('|').unwrap();
    let buf = buf.replace('|', "");
    let region = statement_region(&buf, caret);
    let stmt = &buf[region.clone()];
    assert!(stmt.starts_with("\nSELECT e."), "{stmt:?}");
    assert_eq!(
        context(stmt, caret - region.start),
        Context::ColumnOf {
            table: r(None, "events", Some("e")),
        }
    );
    // The first statement's tables don't leak into the second.
    let (c, _) = analyze("\nSELECT | FROM events e", 8);
    assert_eq!(
        c,
        Context::Expression {
            tables: vec![r(None, "events", Some("e"))]
        }
    );
}

#[test]
fn score_tiers() {
    assert_eq!(score("tSOH", "toStartOfHour"), Some(HUMP));
    assert_eq!(score("toSt", "toStartOfHour"), Some(PREFIX));
    assert_eq!(score("Hou", "toStartOfHour"), Some(HUMP));
    assert_eq!(score("tartO", "toStartOfHour"), Some(SUBSTRING));
    assert_eq!(score("tsr", "toStartOfHour"), Some(SUBSEQUENCE));
    assert!(
        score("ev", "events") > score("ev", "prevent"),
        "prefix beats substring"
    );
}

fn labels(v: &[Completion]) -> Vec<&str> {
    v.iter().map(|c| c.label.as_str()).collect()
}

#[test]
fn ties_break_by_kind_then_length_then_name() {
    let mut p = Parts::builtin();
    p.keywords = vec!["USER".into()];
    p.functions = vec![
        wb_query::complete::FunctionInfo {
            name: "user".into(),
            ..Default::default()
        },
        wb_query::complete::FunctionInfo {
            name: "userName".into(),
            ..Default::default()
        },
    ];
    let idx = Index::from_parts(p).with_catalog(catalog());
    // An expression: columns, then functions, then keywords; shorter first; then by name.
    let got = complete(&idx, "SELECT us FROM users", 9, Some("analytics"), LIMIT);
    assert_eq!(labels(&got), vec!["user_id", "user", "userName", "USER"]);
    let kinds: Vec<ItemKind> = got.iter().map(|c| c.kind).collect();
    assert_eq!(
        kinds,
        vec![
            ItemKind::Column,
            ItemKind::Function,
            ItemKind::Function,
            ItemKind::Keyword
        ]
    );
    // After FROM: the tab database's tables (shorter first, then by name), databases, table
    // functions.
    let got = complete(&index(), "SELECT * FROM ", 14, Some("analytics"), LIMIT);
    let l = labels(&got);
    assert_eq!(
        &l[..6],
        &[
            "users",
            "events",
            "my-table",
            "events_hourly",
            "logs",
            "analytics"
        ]
    );
    assert_eq!(got[4].kind, ItemKind::Database);
    assert!(got[6..].iter().all(|c| c.kind == ItemKind::TableFunction));
}

#[test]
fn context_kinds_come_out_right() {
    let idx = index();
    let got = complete(&idx, "SELECT * FROM ev", 16, Some("analytics"), LIMIT);
    assert_eq!(got[0].label, "events");
    assert_eq!(got[0].detail, "table · 1.2M rows");
    assert_eq!(got[0].kind, ItemKind::Table);
    let got = complete(&idx, "SELECT e. FROM events e", 9, Some("analytics"), LIMIT);
    assert_eq!(labels(&got), vec!["ts", "kind", "user_id"]);
    assert_eq!(got[0].detail, "DateTime");
    let got = complete(&idx, "SELECT tSOH", 11, None, LIMIT);
    assert_eq!(got[0].label, "toStartOfHour");
    assert_eq!(got[0].kind, ItemKind::Function);
    assert!(
        got[0].detail.starts_with(
            "toStartOfHour(datetime) — Rounds down a date with time to the start of the hour."
        ),
        "{}",
        got[0].detail
    );
    let got = complete(&idx, "SELECT uniqExactI", 17, None, LIMIT);
    assert_eq!(got[0].label, "uniqExactIf");
    assert_eq!(got[0].kind, ItemKind::Aggregate);
    let got = complete(&idx, "SELECT 1 FORMAT JSONEachR", 25, None, LIMIT);
    assert_eq!(got[0].label, "JSONEachRow");
    let got = complete(&idx, "SELECT 1 SETTINGS max_thr", 25, None, LIMIT);
    assert_eq!(got[0].label, "max_threads");
    assert_eq!(got[0].insert, "max_threads = ");
    let got = complete(
        &idx,
        "CREATE TABLE t (a UInt8) ENGINE = Replacing",
        43,
        None,
        LIMIT,
    );
    assert_eq!(got[0].label, "ReplacingMergeTree");
    let got = complete(&idx, "SELECT x::DateTi", 16, None, LIMIT);
    assert_eq!(got[0].label, "DateTime");
    let got = complete(&idx, "SEL", 3, None, LIMIT);
    assert_eq!(got[0].label, "SELECT");
    assert!(complete(&idx, "SELECT 'ev", 10, None, LIMIT).is_empty());
}

#[test]
fn aliases_rank_below_their_targets() {
    let idx = index();
    // `toStartOfFiveMinute` is shorter, but an alias of `toStartOfFiveMinutes`.
    let got = complete(&idx, "SELECT toStartOfFiveMinute", 26, None, LIMIT);
    assert_eq!(
        &labels(&got)[..2],
        &["toStartOfFiveMinutes", "toStartOfFiveMinute"]
    );
    assert_eq!(got[1].detail, "alias of toStartOfFiveMinutes");
}

#[test]
fn accepting_items() {
    let idx = index();
    let pick = |sql: &str, caret: usize, label: &str| -> (String, usize) {
        let got = complete(&idx, sql, caret, Some("analytics"), LIMIT);
        let c = got
            .iter()
            .find(|c| c.label == label)
            .unwrap_or_else(|| panic!("no {label} in {:?}", labels(&got)));
        apply(sql, caret, c)
    };
    // A function: `name()` with the caret inside; the rest of the word goes too.
    assert_eq!(
        pick("SELECT toStartOfHo", 18, "toStartOfHour"),
        ("SELECT toStartOfHour()".into(), 21)
    );
    assert_eq!(
        pick("SELECT toStaXX", 12, "toStartOfHour"),
        ("SELECT toStartOfHour()".into(), 21)
    );
    // A parametric aggregate: `quantile()()` with the caret in the first.
    assert_eq!(
        pick("SELECT quanti", 13, "quantile"),
        ("SELECT quantile()()".into(), 16)
    );
    // A name that needs quotes.
    assert_eq!(
        pick("SELECT * FROM my", 16, "my-table"),
        ("SELECT * FROM `my-table`".into(), 24)
    );
    assert_eq!(
        pick("SELECT * FROM `my-t", 19, "my-table"),
        ("SELECT * FROM `my-table`".into(), 24)
    );
    // Keyword case follows the fragment.
    assert_eq!(pick("sel", 3, "SELECT"), ("select".into(), 6));
    assert_eq!(pick("SEL", 3, "SELECT"), ("SELECT".into(), 6));
    assert_eq!(pick("", 0, "SELECT"), ("SELECT".into(), 6));
    // A table named like a keyword stays bare; a clause word is quoted.
    assert_eq!(wb_query::complete::ident("events"), "events");
    assert_eq!(wb_query::complete::ident("from"), "`from`");
    assert_eq!(wb_query::complete::ident("1st"), "`1st`");
    // A database ends with the dot that completes its tables.
    assert_eq!(
        pick("SELECT * FROM lo", 16, "logs"),
        ("SELECT * FROM logs.".into(), 19)
    );
}

#[test]
fn at_most_fifty_items() {
    let idx = index();
    assert_eq!(complete(&idx, "SELECT ", 7, None, LIMIT).len(), LIMIT);
    assert!(complete(&idx, "SELECT a", 8, None, LIMIT).len() <= LIMIT);
}

fn big_index() -> Index {
    let mut c = catalog();
    let tables: Vec<TableInfo> = (0..50_000)
        .map(|i| table("big", &format!("table_{i:05}_events"), Some(i)))
        .collect();
    c.set_objects(
        "big",
        DbObjects::new(tables, Default::default(), Vec::new()),
    );
    Index::from_parts(parts_26_9()).with_catalog(c)
}

#[test]
fn fifty_thousand_tables_still_give_fifty_items() {
    let idx = big_index();
    let got = complete(&idx, "SELECT * FROM t", 15, Some("big"), LIMIT);
    assert_eq!(got.len(), LIMIT);
    assert_eq!(got[0].label, "table_00000_events");
}

/// `cargo test -p wb-query --release --test complete -- --ignored`
#[test]
#[ignore = "timing: run in release"]
fn completes_within_five_milliseconds() {
    let idx = big_index();
    assert!(idx.parts().functions.len() > 1_800);
    for (sql, db) in [
        ("SELECT * FROM ev", Some("big")),
        ("SELECT * FROM t", Some("big")),
        ("SELECT tSOH", None),
        ("SELECT a", None),
    ] {
        let mut times: Vec<f64> = (0..20)
            .map(|_| {
                let t = Instant::now();
                let got = complete(&idx, sql, sql.len(), db, LIMIT);
                assert!(got.len() <= LIMIT);
                t.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        times.sort_by(f64::total_cmp);
        let median = times[times.len() / 2];
        assert!(median <= 5.0, "{sql}: {median:.2} ms");
    }
}

#[test]
fn probes_decode() {
    let p = Probe::from_rows(&rows("26.9", "completion-probe"));
    assert_eq!(p.version, "26.9.1.1312");
    assert!(p.keywords && p.combinators);
    assert!(p.function_columns.contains("syntax"));
    assert!(
        p.functions_sql()
            .contains("syntax, substringUTF8(description, 1, 200) AS description, categories")
    );
    // 24.10 has the documentation columns too (mostly empty there).
    let p = Probe::from_rows(&rows("24.10", "completion-probe"));
    assert_eq!(p.version, "24.10.4.191");
    assert!(p.keywords && p.function_columns.contains("syntax"));
    let p = Probe::from_rows(&rows("handwritten", "completion-probe-old"));
    assert!(!p.keywords);
    assert_eq!(
        p.functions_sql(),
        "SELECT name, is_aggregate, case_insensitive, alias_to FROM system.functions ORDER BY name"
    );
}

#[test]
fn captured_parts_decode() {
    let p = parts_26_9();
    assert!(p.keywords.iter().any(|k| k == "ORDER BY"));
    let f = p.function("toStartOfHour").unwrap();
    assert_eq!(f.syntax, "toStartOfHour(datetime)");
    assert_eq!(
        f.doc,
        "Rounds down a date with time to the start of the hour."
    );
    assert!(p.function("quantile").unwrap().parametric);
    assert!(p.function("uniqExact").unwrap().is_aggregate);
    assert!(p.combinators.iter().any(|c| c == "If"));
    assert!(p.table_functions.iter().any(|t| t.name == "numbers"));
    assert!(p.formats.iter().any(|f| f == "JSONEachRow"));
    assert!(p.engines.iter().any(|e| e == "MergeTree"));
    assert!(
        p.settings
            .iter()
            .any(|s| s.name == "max_threads" && !s.doc.is_empty())
    );
    assert!(
        p.types
            .iter()
            .any(|t| t.name == "bool" && t.alias_to == "Bool")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_loader_reads_every_part_marked_and_readonly() {
    let fake = FakeClickHouse::with(cassettes("26.9", "completion-")).await;
    let h = HttpDirect::new(HttpEndpoint::local(fake.port())).unwrap();
    let idx = IndexLoader::new(&h).load().await.unwrap();
    let p = idx.parts();
    assert_eq!(p.version, "26.9.1.1312");
    assert!(!p.builtin_keywords);
    assert!(p.functions.len() > 1_800 && !p.settings.is_empty() && !p.types.is_empty());
    let reqs: Vec<_> = fake
        .requests()
        .into_iter()
        .filter(|r| r.body.contains("chwb:completion"))
        .collect();
    assert_eq!(
        reqs.len(),
        9,
        "one statement per system table plus the probe"
    );
    assert!(
        reqs.iter()
            .all(|r| r.body.starts_with("/* chwb:completion */ "))
    );
    assert!(reqs.iter().all(|r| r.param("readonly") == Some("2")));
    assert!(reqs.iter().all(|r| r.param("session_id").is_none()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_older_server_keeps_builtin_keywords_and_skips_missing_columns() {
    let mut c = cassettes("handwritten", "completion-");
    // The rest of the parts as 26.9 has them (an old server would answer the same shapes).
    c.extend(cassettes("26.9", "completion-").into_iter().filter(|c| {
        !matches!(
            c.case.as_str(),
            "completion-probe" | "completion-keywords" | "completion-functions"
        )
    }));
    let fake = FakeClickHouse::with(c).await;
    let h = HttpDirect::new(HttpEndpoint::local(fake.port())).unwrap();
    let idx = IndexLoader::new(&h).load().await.unwrap();
    let p = idx.parts();
    assert!(p.builtin_keywords, "system.keywords is absent");
    assert!(p.keywords.iter().any(|k| k == "SELECT"));
    let bodies: Vec<String> = fake.requests().into_iter().map(|r| r.body).collect();
    assert!(
        !bodies.iter().any(|b| b.contains("system.keywords")),
        "{bodies:?}"
    );
    let f = bodies
        .iter()
        .find(|b| b.contains("FROM system.functions"))
        .unwrap();
    assert!(
        !f.contains("syntax") && !f.contains("arguments") && !f.contains("description"),
        "{f}"
    );
    let ts = p.function("toStartOfHour").unwrap();
    assert_eq!(ts.signature(), "toStartOfHour(…)");
    let idx = idx.with_catalog(catalog());
    let got = complete(&idx, "SELECT tSOH", 11, None, LIMIT);
    assert_eq!(got[0].detail, "toStartOfHour(…)");
}
