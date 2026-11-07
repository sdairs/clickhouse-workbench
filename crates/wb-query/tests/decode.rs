//! Decoder, type parser and exception parser on the captured HTTP fixtures
//! (`workbench/fixtures/http/<server>/<case>.json`, captured from local 24.10 and 26.9 servers).

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use proptest::prelude::*;
use serde_json::Value;
use wb_query::decode::{RowDecoder, WireFormat};
use wb_query::error::{Phase, QueryError, parse_exception_body};
use wb_query::result::{CellRef, ResultSet};
use wb_query::transport::{QueryEvent, ServerHeaders};
use wb_query::types::{ChType, parse_type};

struct Fixture {
    name: String,
    sql: String,
    status: u64,
    headers: ServerHeaders,
    body: Vec<u8>,
}

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/http")
}

fn b64(s: &str) -> Vec<u8> {
    let val = |c: u8| match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        _ => 63,
    };
    let bytes: Vec<u8> = s.bytes().filter(|c| *c != b'=').map(val).collect();
    let mut out = Vec::new();
    for g in bytes.chunks(4) {
        let n = g
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, v)| n | (u32::from(*v) << (18 - 6 * i)));
        for i in 0..g.len().saturating_sub(1) {
            out.push((n >> (16 - 8 * i)) as u8);
        }
    }
    out
}

fn load(path: &Path) -> Fixture {
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let resp = &doc["response"];
    let pairs: Vec<(String, String)> = resp["headers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| {
            (
                h[0].as_str().unwrap().to_string(),
                h[1].as_str().unwrap().to_string(),
            )
        })
        .collect();
    let mut body = Vec::new();
    for c in resp["chunks"].as_array().unwrap() {
        match c.get("body") {
            Some(b) => body.extend_from_slice(b.as_str().unwrap().as_bytes()),
            None => body.extend(b64(c["body_b64"].as_str().unwrap())),
        }
    }
    Fixture {
        name: path.display().to_string(),
        sql: doc["request"]["sql"].as_str().unwrap().to_string(),
        status: resp["status"].as_u64().unwrap(),
        headers: ServerHeaders::from_pairs(pairs.iter().map(|(k, v)| (k.as_str(), v.as_str()))),
        body,
    }
}

/// Every captured fixture, read once per test binary. The split property runs many cases;
/// re-reading the directory for each one let a fixture being (re)captured mid-run fail a case
/// that the decoder never saw (FU-09), so all tests share one snapshot.
fn all_fixtures() -> &'static [Fixture] {
    static ALL: OnceLock<Vec<Fixture>> = OnceLock::new();
    ALL.get_or_init(read_all_fixtures)
}

fn read_all_fixtures() -> Vec<Fixture> {
    let mut out = Vec::new();
    for dir in std::fs::read_dir(fixtures_dir()).unwrap() {
        let dir = dir.unwrap().path();
        // Hand-written FakeClickHouse cassettes (WB-024-b) may be arrays or synthesised.
        if dir.ends_with("handwritten") {
            continue;
        }
        for f in std::fs::read_dir(dir).unwrap() {
            let p = f.unwrap().path();
            if p.extension().is_some_and(|e| e == "json") {
                out.push(load(&p));
            }
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    assert!(out.len() >= 10, "fixtures missing");
    out
}

fn fixture(server: &str, case: &str) -> Fixture {
    load(&fixtures_dir().join(server).join(format!("{case}.json")))
}

fn wire(f: &Fixture) -> WireFormat {
    f.headers
        .format
        .as_deref()
        .and_then(WireFormat::from_name)
        .unwrap_or(WireFormat::CompactWithNamesAndTypes)
}

fn decode_split(f: &Fixture, cuts: &[usize], max_rows: usize) -> Vec<QueryEvent> {
    let mut d =
        RowDecoder::new(wire(f), max_rows).with_exception_tag(f.headers.exception_tag.clone());
    let mut out = Vec::new();
    let mut at = 0;
    for &c in cuts {
        let c = c.clamp(at, f.body.len());
        out.extend(d.feed(&f.body[at..c]));
        at = c;
    }
    out.extend(d.feed(&f.body[at..]));
    out.extend(d.finish());
    out
}

fn decode(f: &Fixture) -> Vec<QueryEvent> {
    decode_split(f, &[], 100_000)
}

/// Rows and the final event of a decode.
fn result(events: Vec<QueryEvent>) -> (ResultSet, QueryEvent) {
    let mut rs = ResultSet::default();
    let mut last = None;
    for e in events {
        match e {
            QueryEvent::Schema(s) => rs = ResultSet::new(s),
            QueryEvent::Rows(c) => rs.push(c),
            QueryEvent::Progress(_) => {}
            e => last = Some(e),
        }
    }
    (rs, last.expect("a final event"))
}

#[test]
fn type_strings_in_fixtures_round_trip() {
    let mut seen = 0;
    for f in all_fixtures() {
        for e in decode(f) {
            if let QueryEvent::Schema(s) = e {
                for c in &s.columns {
                    assert!(
                        !matches!(c.ty, ChType::Other(_)),
                        "{}: {}",
                        f.name,
                        c.type_text
                    );
                    assert_eq!(c.ty.to_string(), c.type_text, "{}", f.name);
                    assert_eq!(parse_type(&c.type_text), c.ty);
                    seen += 1;
                }
            }
        }
    }
    assert!(seen > 60);
}

fn check_select_types(f: &Fixture) {
    let (rs, last) = result(decode(f));
    assert!(
        matches!(last, QueryEvent::Finished(ref fin) if fin.rows == 1),
        "{}",
        f.name
    );
    assert_eq!(rs.len(), 1);
    let col = |name: &str| {
        rs.schema()
            .columns
            .iter()
            .position(|c| c.name == name)
            .unwrap_or_else(|| panic!("column {name}"))
    };
    let cell = |name: &str| rs.cell(0, col(name));
    assert_eq!(cell("u64"), CellRef::UInt(u64::MAX));
    assert_eq!(cell("i64"), CellRef::Int(i64::MIN));
    assert_eq!(
        cell("u128"),
        CellRef::Big("340282366920938463463374607431768211455")
    );
    assert_eq!(
        cell("i256"),
        CellRef::Big(
            "-57896044618658097711785492504343953926634992332820282019728792003956564819968"
        )
    );
    assert_eq!(
        cell("d38"),
        CellRef::Decimal {
            mantissa: -12_345_678_901_234_567_890_123_456_789_012_345_678,
            scale: 1
        }
    );
    assert_eq!(
        cell("d64"),
        CellRef::Decimal {
            mantissa: 1500,
            scale: 3
        }
    );
    assert_eq!(cell("d256"), CellRef::BigDecimal("1.25"));
    assert!(matches!(cell("f_nan"), CellRef::Float(x) if x.is_nan()));
    assert_eq!(cell("f_inf"), CellRef::Float(f64::INFINITY));
    assert_eq!(cell("f_ninf"), CellRef::Float(f64::NEG_INFINITY));
    assert_eq!(cell("f32"), CellRef::Float(0.1));
    assert_eq!(cell("f_null"), CellRef::Null);
    assert_eq!(cell("b"), CellRef::Bool(true));
    assert_eq!(cell("fs"), CellRef::Text("ab\0"));
    assert_eq!(cell("s"), CellRef::Text("é\"\\x"));
    assert_eq!(cell("lc"), CellRef::Text("lc"));
    assert_eq!(cell("d"), CellRef::Temporal("2024-02-29"));
    assert_eq!(cell("d32"), CellRef::Temporal("1900-01-01"));
    assert_eq!(cell("dt"), CellRef::Temporal("2024-01-02 03:04:05"));
    assert_eq!(cell("dt64"), CellRef::Temporal("2024-01-02 03:04:05.123"));
    assert_eq!(
        rs.schema().columns[col("dt64")].ty,
        ChType::DateTime64 {
            precision: 3,
            tz: Some("Europe/Berlin".into())
        }
    );
    assert_eq!(
        cell("uuid"),
        CellRef::Uuid("61f0c404-5cb3-11e7-907b-a6006ad3dba0")
    );
    assert_eq!(cell("ip4"), CellRef::Ip("10.0.0.1"));
    assert_eq!(cell("ip6"), CellRef::Ip("::1"));
    assert_eq!(cell("e8"), CellRef::Enum("b"));
    assert_eq!(cell("arr"), CellRef::Json("[1,2,3]"));
    assert_eq!(cell("m"), CellRef::Json("{\"k\":1}"));
    assert_eq!(cell("nt"), CellRef::Json("{\"a\":1,\"b\":\"x\"}"));
    assert_eq!(cell("t"), CellRef::Json("[1,\"y\"]"));
    assert_eq!(cell("ns"), CellRef::Null);
    assert_eq!(cell("ni"), CellRef::UInt(42));
}

#[test]
fn select_types_exact_values_quoted_or_not() {
    let quoted = fixture("24.10", "select-types");
    assert!(String::from_utf8_lossy(&quoted.body).contains("[\"18446744073709551615\""));
    check_select_types(&quoted);
    let quoted = fixture("26.9", "select-types-quoted");
    assert!(String::from_utf8_lossy(&quoted.body).contains("[\"18446744073709551615\""));
    check_select_types(&quoted);
    let plain = fixture("26.9", "select-types");
    assert!(String::from_utf8_lossy(&plain.body).contains("[18446744073709551615,"));
    check_select_types(&plain);
}

#[test]
fn newer_types() {
    let (rs, _) = result(decode(&fixture("26.9", "select-types-new")));
    let cells: Vec<CellRef<'_>> = (0..rs.schema().columns.len())
        .map(|c| rs.cell(0, c))
        .collect();
    assert_eq!(
        cells,
        vec![
            CellRef::Float(1.5),
            CellRef::Temporal("12:34:56"),
            CellRef::Temporal("12:34:56.789"),
            CellRef::Json("{\"a\":{\"b\":1}}"),
            CellRef::Json("\"42\""),
            CellRef::Json("\"v\""),
            CellRef::Int(3),
            CellRef::Json("[1,2]"),
            CellRef::Json("[[0,0],[1,1]]"),
        ]
    );
}

#[test]
fn progress_format_rows_progress_and_totals() {
    let events = decode(&fixture("26.9", "progress-rows"));
    let progress = events
        .iter()
        .filter(|e| matches!(e, QueryEvent::Progress(_)))
        .count();
    assert_eq!(progress, 3);
    let (rs, last) = result(events);
    assert_eq!(rs.len(), 30);
    assert_eq!(rs.cell(29, 0), CellRef::UInt(29));
    assert_eq!(rs.cell(29, 1), CellRef::Text("29"));
    assert!(matches!(last, QueryEvent::Finished(_)));

    let (rs, last) = result(decode(&fixture("26.9", "progress-totals")));
    assert_eq!(rs.len(), 2);
    let QueryEvent::Finished(fin) = last else {
        panic!("finished")
    };
    let totals = fin.totals.expect("totals");
    assert_eq!(totals.cell(0, 1), CellRef::UInt(10));
}

#[test]
fn midstream_framings_keep_rows() {
    for (server, case) in [
        ("24.10", "midstream-plain"),
        ("24.10", "midstream-informat"),
        ("26.9", "midstream-tagged"),
        ("26.9", "midstream-tagged-progress"),
        ("26.9", "midstream-inband"),
        ("26.9", "midstream-informat"),
    ] {
        let f = fixture(server, case);
        let (rs, last) = result(decode(&f));
        assert_eq!(rs.len(), 300, "{server}/{case}");
        assert_eq!(rs.cell(299, 1), CellRef::Text("299"));
        let QueryEvent::Failed(QueryError::Server(e)) = last else {
            panic!("{server}/{case}: {last:?}");
        };
        assert_eq!(e.code, 395, "{server}/{case}");
        assert_eq!(
            e.name.as_deref(),
            Some("FUNCTION_THROW_IF_VALUE_IS_NON_ZERO")
        );
        assert_eq!(e.during, Phase::AfterRows(300), "{server}/{case}");
        assert!(
            e.message.starts_with("boom"),
            "{server}/{case}: {}",
            e.message
        );
    }
}

#[test]
fn syntax_errors_before_rows() {
    for server in ["24.10", "26.9"] {
        let f = fixture(server, "syntax-error");
        assert_eq!(f.status, 400);
        assert_eq!(f.headers.exception_code, Some(62));
        let e = parse_exception_body(&String::from_utf8_lossy(&f.body), None).unwrap();
        assert_eq!(e.code, 62);
        assert_eq!(e.name.as_deref(), Some("SYNTAX_ERROR"));
        let p = e.position.unwrap();
        assert_eq!((p.byte, p.line, p.col), (20, Some(2), Some(11)), "{server}");
        assert_eq!(&f.sql[p.byte..=p.byte], "2");

        let f = fixture(server, "syntax-error-multibyte");
        let e = parse_exception_body(&String::from_utf8_lossy(&f.body), None).unwrap();
        let p = e.position.unwrap();
        assert_eq!((p.byte, p.line, p.col), (12, Some(2), Some(3)), "{server}");
        assert!(f.sql[p.byte..].starts_with('é'));

        // The decoder reports it as a failure before rows when fed the body.
        let (_, last) = result(decode(&fixture(server, "syntax-error")));
        assert!(
            matches!(last, QueryEvent::Failed(QueryError::Server(ref e)) if e.code == 62),
            "{server}: {last:?}"
        );
    }
}

#[test]
fn cap_and_flush() {
    let f = fixture("26.9", "progress-rows");
    let events = decode_split(&f, &[], 10);
    let (rs, last) = result(events);
    assert_eq!(rs.len(), 10);
    assert_eq!(last, QueryEvent::Capped { at: 10 });

    let f = fixture("24.10", "midstream-plain");
    let mut d = RowDecoder::new(WireFormat::CompactWithNamesAndTypes, 100_000);
    let half = f.body.len() / 2;
    let first = d.feed(&f.body[..half]);
    assert!(first.iter().any(|e| matches!(e, QueryEvent::Schema(_))));
    assert!(
        !first.iter().any(|e| matches!(e, QueryEvent::Rows(_))),
        "rows wait for a flush"
    );
    let Some(QueryEvent::Rows(c)) = d.flush() else {
        panic!("flushed rows")
    };
    assert!(!c.is_empty() && c.len() == d.rows());
    assert!(d.flush().is_none());
}

#[test]
fn truncated_and_decode_errors() {
    let body = b"[\"a\"]\n[\"UInt8\"]\n[1]\n[2";
    let mut d = RowDecoder::new(WireFormat::CompactWithNamesAndTypes, 100);
    let mut ev = d.feed(body);
    ev.extend(d.finish());
    assert_eq!(
        ev.last(),
        Some(&QueryEvent::Failed(QueryError::Truncated { rows: 1 }))
    );

    let body = b"[\"a\"]\n[\"UInt8\"]\n[1]\n[\"x\"]\n[3]\n";
    let mut d = RowDecoder::new(WireFormat::CompactWithNamesAndTypes, 100);
    let mut ev = d.feed(body);
    ev.extend(d.finish());
    let (rs, last) = result(ev);
    assert_eq!(rs.len(), 1);
    assert!(
        matches!(last, QueryEvent::Failed(QueryError::Decode { line: 4, .. })),
        "{last:?}"
    );

    // Wrong arity.
    let body = b"[\"a\",\"b\"]\n[\"UInt8\",\"String\"]\n[1]\n";
    let mut d = RowDecoder::new(WireFormat::CompactWithNamesAndTypes, 100);
    let mut ev = d.feed(body);
    ev.extend(d.finish());
    assert!(matches!(
        ev.last(),
        Some(QueryEvent::Failed(QueryError::Decode { line: 3, .. }))
    ));
}

#[test]
fn one_string_column_that_looks_like_an_exception_is_data() {
    let row = "[\"Code: 1. DB::Exception: x. (X) (version 1)\"]\n";
    let body = format!("[\"s\"]\n[\"String\"]\n{row}{row}[\"z\"]\n");
    let mut d = RowDecoder::new(WireFormat::CompactWithNamesAndTypes, 100);
    let mut ev = d.feed(body.as_bytes());
    ev.extend(d.finish());
    let (rs, last) = result(ev);
    assert_eq!(rs.len(), 3);
    assert!(matches!(last, QueryEvent::Finished(_)));
}

#[test]
fn sorting_is_typed_with_nulls_last() {
    let body = "[\"n\",\"d\",\"e\",\"t\"]\n[\"Nullable(Int64)\",\"Decimal(10, 2)\",\"Enum8('b' = 1, 'a' = 2)\",\"Nullable(DateTime)\"]\n\
                [10, 1.5, \"a\", \"2024-01-02 00:00:00\"]\n[null, -2, \"b\", null]\n[-3, 10.25, \"a\", \"1999-12-31 23:59:59\"]\n";
    let mut d = RowDecoder::new(WireFormat::CompactWithNamesAndTypes, 100);
    let mut ev = d.feed(body.as_bytes());
    ev.extend(d.finish());
    let (rs, _) = result(ev);
    let order = |col: usize| {
        let mut idx: Vec<usize> = (0..rs.len()).collect();
        idx.sort_by(|a, b| rs.cmp_rows(col, *a, *b));
        idx
    };
    assert_eq!(order(0), vec![2, 0, 1]);
    assert_eq!(order(1), vec![1, 0, 2]);
    assert_eq!(order(2), vec![1, 0, 2]); // by enum value: 'b' = 1 first
    assert_eq!(order(3), vec![2, 0, 1]);
}

proptest! {
    // `PROPTEST_CASES=5000` for a long run; 64 by default.
    #![proptest_config(ProptestConfig::with_cases(
        std::env::var("PROPTEST_CASES").ok().and_then(|n| n.parse().ok()).unwrap_or(64)
    ))]
    #[test]
    fn random_splits_give_identical_events(cuts in proptest::collection::vec(0usize..12_000, 0..24)) {
        for f in all_fixtures() {
            let mut cuts = cuts.clone();
            cuts.sort_unstable();
            let whole = format!("{:?}", decode(f));
            let split = format!("{:?}", decode_split(f, &cuts, 100_000));
            prop_assert_eq!(&whole, &split, "{}", f.name);
            let byte_by_byte: Vec<usize> = if f.body.len() < 1500 { (0..f.body.len()).collect() } else { vec![] };
            if !byte_by_byte.is_empty() {
                prop_assert_eq!(&whole, &format!("{:?}", decode_split(f, &byte_by_byte, 100_000)));
            }
        }
    }
}

/// 1M rows × 10 mixed columns: ≥ 1M rows/s on one core, `ResultSet` ≤ 2× the wire size.
/// `cargo test -p wb-query --profile perf --test decode -- --ignored --nocapture`
#[test]
#[ignore = "benchmark; run with --profile perf"]
fn bench_decode_1m_rows() {
    let mut body = String::from(
        "[\"id\",\"user\",\"amount\",\"price\",\"ok\",\"ts\",\"kind\",\"city\",\"maybe\",\"tags\"]\n\
         [\"UInt64\",\"String\",\"Int32\",\"Float64\",\"Bool\",\"DateTime\",\"Enum8('a' = 1, 'b' = 2)\",\"LowCardinality(String)\",\"Nullable(Decimal(18, 2))\",\"Array(String)\"]\n",
    );
    let cities = ["London", "Berlin", "Paris", "Lisbon"];
    for i in 0..1_000_000u64 {
        use std::fmt::Write;
        let _ = writeln!(
            body,
            "[{i}, \"user_{}\", {}, {}.25, {}, \"2024-01-{:02} 12:{:02}:{:02}\", \"{}\", \"{}\", {}, [\"x\",\"y{}\"]]",
            i % 9973,
            (i % 2000) as i64 - 1000,
            i % 500,
            i % 2 == 0,
            1 + i % 28,
            i % 60,
            (i * 7) % 60,
            if i % 3 == 0 { "a" } else { "b" },
            cities[(i % 4) as usize],
            if i % 5 == 0 {
                "null".to_string()
            } else {
                format!("{}.{:02}", i % 1000, i % 100)
            },
            i % 10,
        );
    }
    let bytes = body.as_bytes();
    let start = std::time::Instant::now();
    let mut d = RowDecoder::new(WireFormat::CompactWithNamesAndTypes, 2_000_000);
    let mut rs = ResultSet::default();
    for piece in bytes.chunks(64 * 1024) {
        for e in d.feed(piece) {
            match e {
                QueryEvent::Schema(s) => rs = ResultSet::new(s),
                QueryEvent::Rows(c) => rs.push(c),
                _ => {}
            }
        }
    }
    for e in d.finish() {
        if let QueryEvent::Rows(c) = e {
            rs.push(c);
        }
    }
    let secs = start.elapsed().as_secs_f64();
    let rate = rs.len() as f64 / secs;
    let ratio = rs.heap_bytes() as f64 / bytes.len() as f64;
    println!(
        "{} rows in {secs:.3}s = {rate:.0} rows/s; memory {ratio:.2}× wire ({} bytes)",
        rs.len(),
        bytes.len()
    );
    assert_eq!(rs.len(), 1_000_000);
    assert!(rate >= 1_000_000.0, "{rate:.0} rows/s");
    assert!(ratio <= 2.0, "{ratio:.2}×");
    let _keep: Arc<_> = rs.schema_arc().clone();
}
