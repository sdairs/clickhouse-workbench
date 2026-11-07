//! WB-038 acceptance tests: `overlay` on the metric fixtures in `fixtures/lineage/metrics/` over the
//! WB-034 graphs they were captured beside.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use wb_lineage::overlay::{attribute_inner, split_qualified};
use wb_lineage::{
    EdgeId, ExtractOptions, Graph, Inputs, MetricBasis, MetricRows, NodeId, extract, format_rate,
    overlay,
};

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/lineage")
}

fn inputs(name: &str) -> Inputs {
    let text = std::fs::read_to_string(fixtures().join(name)).expect("fixture");
    serde_json::from_str(&text).expect("fixture decodes")
}

fn rows(name: &str) -> MetricRows {
    let text = std::fs::read_to_string(fixtures().join("metrics").join(name)).expect("fixture");
    serde_json::from_str(&text).expect("metrics fixture decodes")
}

fn samples() -> Vec<MetricRows> {
    let text =
        std::fs::read_to_string(fixtures().join("metrics/kafka-samples.json")).expect("fixture");
    let v: serde_json::Value = serde_json::from_str(&text).expect("json");
    serde_json::from_value(v["samples"].clone()).expect("samples decode")
}

/// The seed graph and a metrics fixture with inner tables attributed, as the app prepares them.
fn seed(name: &str) -> (Graph, MetricRows) {
    let inputs = inputs("seed-26.9.json");
    let mut m = rows(name);
    attribute_inner(&mut m, &inputs.tables);
    (extract(&inputs, &ExtractOptions::default()), m)
}

fn e(s: &str) -> EdgeId {
    EdgeId(s.into())
}

fn dump(g: &Graph, m: &MetricRows) -> String {
    let o = overlay(g, m, None);
    let mut out = String::new();
    for (id, em) in &o.edges {
        out.push_str(&format!("{id} {} {:?}", em.label(), em.basis));
        if em.errors > 0 {
            out.push_str(&format!(" errors={}", em.errors));
        }
        out.push('\n');
    }
    for (id, nm) in &o.nodes {
        out.push_str(&format!(
            "{id} inserted={} errors={}",
            format_rate(nm.inserted_rows_per_sec),
            nm.errors
        ));
        if let Some(r) = &nm.refresh {
            out.push_str(&format!(" refresh=\"{}\"", r.text()));
        }
        if let Some(d) = &nm.dictionary {
            out.push_str(&format!(" dictionary=\"{}\"", d.text()));
        }
        out.push('\n');
    }
    out
}

#[test]
fn seed_traffic_labels_match_expected() {
    let (g, m) = seed("seed-traffic.json");
    let actual = dump(&g, &m);
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/expected/overlay-seed.txt");
    if std::env::var_os("WB_BLESS").is_some() {
        std::fs::write(&path, &actual).unwrap();
    }
    let expected = std::fs::read_to_string(path).expect("tests/expected/overlay-seed.txt");
    assert_eq!(
        actual, expected,
        "run with WB_BLESS=1 to rewrite tests/expected/overlay-seed.txt"
    );
}

#[test]
fn every_data_edge_has_metrics_and_reference_edges_none() {
    let (g, m) = seed("seed-traffic.json");
    let o = overlay(&g, &m, None);
    for edge in &g.edges {
        let reference = matches!(
            edge.kind,
            wb_lineage::EdgeKind::Reads
                | wb_lineage::EdgeKind::Lookup
                | wb_lineage::EdgeKind::LoadsFrom
                | wb_lineage::EdgeKind::DependsOn
                | wb_lineage::EdgeKind::Unions
                | wb_lineage::EdgeKind::InnerStorage
        );
        assert_eq!(o.edges.contains_key(&edge.id), !reference, "{}", edge.id);
    }
}

#[test]
fn null_source_triggers_get_a_rate_from_query_views_log() {
    let (g, m) = seed("seed-traffic.json");
    assert!(
        !m.parts
            .iter()
            .any(|p| p.database == "raw" && p.table == "events_in"),
        "a Null table has no parts"
    );
    let o = overlay(&g, &m, None);
    let t = &o.edges[&e("t:raw.events_in->t:raw.mv_geo:Triggers")];
    assert_eq!(t.basis, MetricBasis::ViewsLog);
    // 300 003 rows read in 900 s.
    assert_eq!(t.label(), "333/s");
    assert!(
        o.edges[&e("t:raw.events_in->t:raw.mv_land:Triggers")]
            .rows_per_sec
            .is_some_and(|r| r > 300.0)
    );
}

#[test]
fn inner_table_parts_go_to_their_mv() {
    let (g, m) = seed("seed-traffic.json");
    assert!(m.parts.iter().any(|p| p.table == "mv_hourly"));
    assert!(!m.parts.iter().any(|p| p.table.starts_with(".")));
    let o = overlay(&g, &m, None);
    let n = &o.nodes[&NodeId("t:mart.mv_hourly".into())];
    assert!(n.inserted_rows_per_sec.is_some_and(|r| r > 0.0));
    assert_eq!(n.last_insert.as_deref(), Some("2026-11-07 09:17:34"));
}

#[test]
fn a_failing_mv_carries_its_errors_and_exception() {
    let (g, m) = seed("seed-errors.json");
    let o = overlay(&g, &m, None);
    let w = &o.edges[&e("t:raw.mv_geo->t:mart.events_geo:WritesTo")];
    assert_eq!(w.basis, MetricBasis::ViewsLog);
    assert_eq!(w.errors, 3);
    assert_eq!(w.label(), "0/s");
    let ex = w.last_exception.as_deref().unwrap_or_default();
    assert!(
        ex.starts_with("Code: 153.") && ex.contains("Division by zero"),
        "{ex}"
    );
    assert!(ex.chars().count() <= wb_lineage::overlay::EXCEPTION_CHARS + 1);
    assert!(w.p95_ms.is_some());
    assert_eq!(o.nodes[&NodeId("t:raw.mv_geo".into())].errors, 3);
    // The healthy MV next to it has none.
    assert_eq!(
        o.edges[&e("t:raw.mv_land->t:raw.events:WritesTo")].errors,
        0
    );
}

#[test]
fn with_nothing_available_every_edge_shows_a_dash() {
    let (g, m) = seed("logs-off.json");
    let o = overlay(&g, &m, None);
    assert!(!o.edges.is_empty());
    for (id, em) in &o.edges {
        if em.basis == MetricBasis::Refresh {
            // view_refreshes is not a log: it stays (rows per refresh).
            continue;
        }
        assert_eq!(em.label(), "—", "{id}");
        assert_eq!(em.basis, MetricBasis::Unavailable, "{id}");
    }
    let mut all_off = m.clone();
    all_off.refreshes.clear();
    let o = overlay(&g, &all_off, None);
    assert!(o.edges.values().all(|em| em.label() == "—"));
}

#[test]
fn kafka_rates_are_counter_deltas() {
    let g = extract(&inputs("kafka-mv-chain.json"), &ExtractOptions::default());
    let s = samples();
    let consumes = g
        .edges
        .iter()
        .find(|x| x.kind == wb_lineage::EdgeKind::Consumes && x.to.0 == "t:raw.kafka_events")
        .map(|x| x.id.clone())
        .expect("a Consumes edge into the Kafka table");
    let first = overlay(&g, &s[0], None);
    assert_eq!(first.edges[&consumes].label(), "—");
    assert_eq!(first.edges[&consumes].basis, MetricBasis::KafkaDelta);
    assert_eq!(first.edges[&consumes].errors, 1);
    let second = overlay(&g, &s[1], Some(&s[0]));
    assert_eq!(second.edges[&consumes].label(), "12k/s");
    // A restart resets the counters: no rate for that sample.
    let third = overlay(&g, &s[2], Some(&s[1]));
    assert_eq!(third.edges[&consumes].label(), "—");
    // The MV it triggers reads at the same pace from query_views_log.
    let t = &second.edges[&e("t:raw.kafka_events->t:raw.mv_kafka:Triggers")];
    assert_eq!(t.label(), "12k/s");
}

#[test]
fn refreshable_mvs_show_rows_per_refresh_and_their_badge() {
    let (g, m) = seed("seed-traffic.json");
    let o = overlay(&g, &m, None);
    let w = &o.edges[&e("t:mart.rmv_daily->t:mart.daily:WritesTo")];
    assert_eq!(w.label(), "2/refresh");
    let r = o.nodes[&NodeId("t:mart.rmv_daily".into())]
        .refresh
        .clone()
        .expect("badge");
    assert_eq!(r.text(), "every 1h · last 37 ms · next 10:00");
    let failed = &o.edges[&e("t:raw.rmv_s3->t:raw.logs:WritesTo")];
    assert_eq!(failed.errors, 1);
    assert!(failed.last_exception.is_some());
}

#[test]
fn view_targets_parse_with_quoted_inner_names() {
    let m = rows("seed-traffic.json");
    let hourly = m
        .views
        .iter()
        .find(|v| v.view_name == "mart.mv_hourly")
        .expect("row");
    assert_eq!(
        split_qualified(&hourly.view_target),
        Some((
            "mart".into(),
            ".inner_id.00000000-0000-4000-8000-000000000001".into()
        ))
    );
}
