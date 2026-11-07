//! EXPLAIN (WB-031): the plan, index and pipeline parsers over cassettes captured from scratch
//! local 24.10 and 26.9 servers, the SQL prefix and error-position mapping, and EXPLAIN end to end
//! on `FakeClickHouse`.

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design

use std::path::{Path, PathBuf};

use wb_query::decode::{RowDecoder, WireFormat};
use wb_query::error::{QueryError, parse_exception_body};
use wb_query::explain::{
    ExplainKind, IndexUse, estimate_rows, explain_sql, explain_text, indexes, parse_pipeline,
    parse_plan_json, request, unprefix,
};
use wb_query::fake::{FakeClickHouse, cassette};
use wb_query::http::{HttpDirect, HttpEndpoint};
use wb_query::result::ResultSet;
use wb_query::transport::{QueryEvent, collect};

fn dir(version: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../fixtures/http/{version}"))
}

/// A cassette's body decoded as the transport would.
fn rows(version: &str, case: &str) -> ResultSet {
    let c = cassette::load(&dir(version).join(format!("{case}.json")))
        .unwrap()
        .remove(0);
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

fn summary(i: &IndexUse) -> (&str, (u64, u64), (u64, u64)) {
    (i.kind.as_str(), i.parts, i.granules)
}

#[test]
fn plan_json_on_26_9_nests_and_lists_four_indexes() {
    let text = explain_text(&rows("26.9", "explain-plan-indexes"));
    let plan = parse_plan_json(&text).unwrap();
    assert_eq!(plan.len(), 1);
    let root = &plan[0];
    assert_eq!(root.node_type, "Expression");
    assert_eq!(
        root.description.as_deref(),
        Some("(Project names + Projection)")
    );
    assert_eq!(root.inputs, [("count()".to_owned(), "UInt64".to_owned())]);
    assert_eq!(root.actions, ["count() : UInt64"]);
    let chain: Vec<&str> = root.walk().iter().map(|n| n.node_type.as_str()).collect();
    assert_eq!(
        chain,
        [
            "Expression",
            "Aggregating",
            "Expression",
            "Expression",
            "ReadFromMergeTree"
        ]
    );
    let read = root.walk().into_iter().last().unwrap();
    assert_eq!(read.description.as_deref(), Some("default.t"));
    assert!(read.extra.contains_key("Read Type"));
    let idx = indexes(&plan);
    assert_eq!(
        idx.iter().map(summary).collect::<Vec<_>>(),
        [
            ("Min-Max", (2, 3), (37, 77)),
            ("Partition", (2, 2), (37, 37)),
            ("PrimaryKey", (2, 2), (3, 37)),
            ("Skip", (0, 2), (0, 3)),
        ]
    );
    assert_eq!(idx[0].keys, ["d"]);
    assert_eq!(idx[0].condition.as_deref(), Some("(d in [20485, +Inf))"));
    assert_eq!(idx[2].search.as_deref(), Some("binary search"));
    assert_eq!(idx[3].name.as_deref(), Some("iv"));
    assert_eq!(
        idx[3].description.as_deref(),
        Some("bloom_filter GRANULARITY 1")
    );
    assert!(idx.iter().all(|i| i.table.as_deref() == Some("default.t")));
    assert_eq!(idx[2].skipped(), Some(1.0 - 3.0 / 37.0));
    // The read's own Granules (after the bloom filter) over the first index's initial count.
    assert_eq!(read.granules(), Some((0, 77)));
}

#[test]
fn plan_json_on_24_10_reads_minmax() {
    let plan = parse_plan_json(&explain_text(&rows("24.10", "explain-plan-indexes"))).unwrap();
    let idx = indexes(&plan);
    assert_eq!(idx.len(), 4);
    assert_eq!(summary(&idx[0]), ("Min-Max", (2, 3), (37, 77)));
    assert_eq!(summary(&idx[3]), ("Skip", (0, 2), (0, 3)));
    assert_eq!(idx[2].search, None, "24.10 reports no search algorithm");
}

/// `(label, is_step, parallel, ports)` of every node, depth first, with its depth.
fn flat(nodes: &[wb_query::explain::PipeNode], depth: usize, out: &mut Vec<String>) {
    for n in nodes {
        let mut s = format!("{depth}:{}", n.label);
        if n.is_step {
            s = format!("{depth}:({})", n.label);
        }
        if let Some(p) = n.parallel {
            s.push_str(&format!(" ×{p}"));
        }
        if let Some((a, b)) = n.ports {
            s.push_str(&format!(" {a}→{b}"));
        }
        out.push(s);
        flat(&n.children, depth + 1, out);
    }
}

#[test]
fn pipeline_on_both_versions() {
    for (v, top) in [
        ("26.9", "1:ExpressionTransform"),
        ("24.10", "1:ExpressionTransform ×4"),
    ] {
        let p = parse_pipeline(&explain_text(&rows(v, "explain-pipeline")));
        let mut got = Vec::new();
        flat(&p, 0, &mut got);
        let resize = if v == "26.9" {
            "2:Resize 4→1"
        } else {
            "2:Resize 4→4"
        };
        assert_eq!(
            got,
            [
                "0:(Expression)",
                top,
                "1:(Aggregating)",
                resize,
                "2:AggregatingTransform ×4",
                "2:(Expression)",
                "3:ExpressionTransform ×4",
                "3:(ReadFromSystemNumbers)",
                "4:NumbersRange ×4 0→1",
            ],
            "{v}"
        );
    }
}

#[test]
fn estimate_rows_by_name() {
    let e = estimate_rows(&rows("26.9", "explain-estimate"));
    assert_eq!(e.len(), 1);
    assert_eq!(
        (
            e[0].database.as_str(),
            e[0].table.as_str(),
            e[0].parts,
            e[0].rows,
            e[0].marks
        ),
        ("default", "t", 2, 300, 3)
    );
}

#[test]
fn explain_sql_prefixes_and_maps_errors_back() {
    let stmt = "SELECT count( FROM default.t;\n";
    let (sql, prefix) = explain_sql(ExplainKind::Plan, stmt);
    assert_eq!(&sql[prefix..], "SELECT count( FROM default.t");
    assert!(sql.starts_with("EXPLAIN PLAN json = 1, actions = 1, indexes = 1, description = 1 "));
    assert_eq!(
        explain_sql(ExplainKind::Pipeline, "SELECT 1").0,
        "EXPLAIN PIPELINE SELECT 1"
    );
    assert_eq!(
        explain_sql(ExplainKind::Estimate, "SELECT 1").1,
        "EXPLAIN ESTIMATE ".len()
    );
    // The captured 26.9 error points at `default` (1-based position 104 of the EXPLAIN text the
    // server saw, after the 21-byte marker).
    let c = cassette::load(&dir("26.9").join("explain-syntax-error.json"))
        .unwrap()
        .remove(0);
    let body = String::from_utf8(c.response.chunks[0].bytes().unwrap()).unwrap();
    let (q, prefix) = request(ExplainKind::Plan, "SELECT count( FROM default.t");
    let e = parse_exception_body(&body, None).unwrap();
    let QueryError::Server(e) = unprefix(q.unmark(QueryError::Server(e)), prefix) else {
        panic!("server error");
    };
    let at = e.position.unwrap().byte;
    let stmt = "SELECT count( FROM default.t";
    assert_eq!(&stmt[at..at + 7], "default");
    // Byte n of the EXPLAIN text is byte n − prefix of the statement.
    let n = q.sql.find("default").unwrap();
    assert_eq!(at, n - prefix);
}

#[tokio::test]
async fn explain_end_to_end_on_fake_clickhouse() {
    let fake = FakeClickHouse::start(&dir("26.9").join("explain-plan-indexes.json")).await;
    let t = HttpDirect::new(HttpEndpoint::local(fake.port())).unwrap();
    let (q, _) = request(
        ExplainKind::Plan,
        "SELECT count() FROM default.t WHERE d >= '2026-02-01' AND k <= 299 AND v = 7",
    );
    let rs = collect(&t, q).await.unwrap();
    let plan = parse_plan_json(&explain_text(&rs)).unwrap();
    assert_eq!(indexes(&plan).len(), 4);
    let sent = fake.requests();
    let r = sent.iter().rfind(|r| r.body.contains("EXPLAIN")).unwrap();
    assert!(
        r.body
            .starts_with("/* chwb:explain */ EXPLAIN PLAN json = 1")
    );
    assert_eq!(r.param("readonly"), Some("2"));
    assert_eq!(r.param("session_id"), None, "sessionless");
}
