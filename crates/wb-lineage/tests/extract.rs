//! WB-034 acceptance tests: `extract` on the recorded and hand-written fixtures in `fixtures/lineage/`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;
use std::path::PathBuf;

use proptest::prelude::*;
use wb_lineage::{
    Diagnostic, EdgeKind, ExtractOptions, Graph, Inputs, NodeId, NodeKind, NodeState, Role, extract,
};

mod common;
use common::inputs;

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/lineage")
        .join(name)
}

fn load(name: &str) -> Inputs {
    let text = std::fs::read_to_string(fixture_path(name)).expect("fixture");
    serde_json::from_str(&text).expect("fixture decodes")
}

const FIXTURES: [&str; 5] = [
    "seed-26.9.json",
    "seed-25.12.json",
    "kafka-mv-chain.json",
    "clickpipes-cloud.json",
    "edge-cases.json",
];

fn graph(name: &str) -> Graph {
    extract(&load(name), &ExtractOptions::default())
}

fn id(text: &str) -> NodeId {
    NodeId(text.to_string())
}

/// `id kind` per node, then `from -> to kind` per edge.
fn dump(graph: &Graph) -> String {
    let mut out = String::new();
    for node in &graph.nodes {
        out.push_str(&format!("{} {:?}\n", node.id, node.kind));
    }
    for edge in &graph.edges {
        out.push_str(&format!("{} -> {} {:?}\n", edge.from, edge.to, edge.kind));
    }
    out
}

fn edge_set(graph: &Graph) -> BTreeSet<(String, String, EdgeKind)> {
    graph
        .edges
        .iter()
        .map(|edge| (edge.from.0.clone(), edge.to.0.clone(), edge.kind))
        .collect()
}

fn has_edge(graph: &Graph, from: &str, to: &str, kind: EdgeKind) -> bool {
    graph
        .edges
        .iter()
        .any(|edge| edge.from.0 == from && edge.to.0 == to && edge.kind == kind)
}

#[test]
fn seed_matches_expected() {
    let actual = dump(&graph("seed-26.9.json"));
    let expected_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/expected/seed.txt");
    if std::env::var_os("WB_BLESS").is_some() {
        std::fs::write(&expected_path, &actual).unwrap();
    }
    let expected = std::fs::read_to_string(expected_path).expect("tests/expected/seed.txt");
    assert_eq!(
        actual, expected,
        "run with WB_BLESS=1 to rewrite tests/expected/seed.txt"
    );
}

#[test]
fn seed_25_12_uses_the_to_fallback() {
    let new = graph("seed-26.9.json");
    let old = graph("seed-25.12.json");
    assert!(
        load("seed-25.12.json")
            .tables
            .iter()
            .all(|row| row.target_table.is_none())
    );
    assert_eq!(edge_set(&new), edge_set(&old));
    let ids = |g: &Graph| {
        g.nodes
            .iter()
            .map(|n| (n.id.clone(), n.kind))
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&new), ids(&old));
}

#[test]
fn inner_tables_collapse_unless_shown() {
    let inputs = load("edge-cases.json");
    let hidden = extract(&inputs, &ExtractOptions::default());
    let shown = extract(
        &inputs,
        &ExtractOptions {
            show_inner_tables: true,
            databases: None,
        },
    );
    let inner = id("t:mart.`.inner_id.00000000-0000-4000-8000-000000000005`");
    let ordinary = id("t:ord.`.inner.mv_ord`");
    assert!(hidden.node(&inner).is_none() && hidden.node(&ordinary).is_none());
    assert!(
        hidden
            .nodes
            .iter()
            .all(|node| !node.name.starts_with(".inner"))
    );
    // The MV carries its inner table's size.
    assert_eq!(
        hidden.node(&id("t:mart.mv_hourly")).unwrap().stats.rows,
        Some(24)
    );
    assert_eq!(
        hidden.node(&id("t:ord.mv_ord")).unwrap().stats.rows,
        Some(7)
    );
    assert!(shown.node(&inner).unwrap().flags.inner_table);
    assert!(has_edge(
        &shown,
        "t:mart.mv_hourly",
        &inner.0,
        EdgeKind::InnerStorage
    ));
    assert!(has_edge(
        &shown,
        "t:ord.mv_ord",
        &ordinary.0,
        EdgeKind::InnerStorage
    ));
    for g in [&hidden, &shown] {
        assert!(g.nodes.iter().all(|node| !node.id.0.contains(".tmp.")));
        assert!(g.edges.iter().all(|edge| !edge.id.0.contains(".tmp.")));
        assert!(g.diagnostics.contains(&Diagnostic::HiddenTemporary(1)));
    }
    let seed = extract(
        &load("seed-26.9.json"),
        &ExtractOptions {
            show_inner_tables: true,
            databases: None,
        },
    );
    assert!(has_edge(
        &seed,
        "t:mart.mv_hourly",
        "t:mart.`.inner_id.00000000-0000-4000-8000-000000000001`",
        EdgeKind::InnerStorage
    ));
}

#[test]
fn dropped_target_is_missing() {
    for g in [graph("seed-26.9.json"), graph("seed-25.12.json")] {
        assert!(has_edge(
            &g,
            "t:mart.mv_orphan",
            "t:mart.orphan",
            EdgeKind::WritesTo
        ));
        let orphan = g.node(&id("t:mart.orphan")).unwrap();
        assert_eq!(orphan.kind, NodeKind::Missing);
        assert_eq!(orphan.database.as_deref(), Some("mart"));
        assert_eq!(orphan.role, Role::Target);
        assert!(
            g.node(&id("t:mart.mv_orphan"))
                .unwrap()
                .flags
                .missing_target
        );
        assert!(g.diagnostics.contains(&Diagnostic::MissingReference {
            from: id("t:mart.mv_orphan"),
            to: id("t:mart.orphan")
        }));
    }
    let edge_cases = graph("edge-cases.json");
    assert!(has_edge(
        &edge_cases,
        "t:mart.mv_dropped",
        "t:mart.gone",
        EdgeKind::WritesTo
    ));
}

#[test]
fn cycle_kept_and_reported_once() {
    let g = graph("edge-cases.json");
    let cycles: Vec<&Diagnostic> = g
        .diagnostics
        .iter()
        .filter(|d| matches!(d, Diagnostic::Cycle(_)))
        .collect();
    let members = ["t:a.mv12", "t:a.t1", "t:b.mv21", "t:b.t2"]
        .map(id)
        .to_vec();
    assert_eq!(cycles, [&Diagnostic::Cycle(members.clone())]);
    assert!(has_edge(&g, "t:a.t1", "t:a.mv12", EdgeKind::Triggers));
    assert!(has_edge(&g, "t:a.mv12", "t:b.t2", EdgeKind::WritesTo));
    assert!(has_edge(&g, "t:b.t2", "t:b.mv21", EdgeKind::Triggers));
    assert!(has_edge(&g, "t:b.mv21", "t:a.t1", EdgeKind::WritesTo));
    assert!(members.iter().all(|m| g.node(m).unwrap().flags.in_cycle));
    assert!(g.downstream(&id("t:a.t1")).contains(&id("t:b.mv21")));
    assert!(!g.downstream(&id("t:a.t1")).contains(&id("t:a.t1")));
}

#[test]
fn dictionaries_and_refreshable_views() {
    let g = graph("seed-26.9.json");
    assert!(has_edge(
        &g,
        "t:raw.geo",
        "t:raw.dict_geo",
        EdgeKind::LoadsFrom
    ));
    assert!(has_edge(
        &g,
        "t:raw.dict_geo",
        "t:raw.mv_geo",
        EdgeKind::Lookup
    ));
    let rmv = g.node(&id("t:raw.rmv_s3")).unwrap();
    assert_eq!(rmv.kind, NodeKind::RefreshableView);
    assert!(matches!(&rmv.state, NodeState::Failed { message } if message.contains("DNS_ERROR")));
    assert_eq!(
        rmv.detail.get("schedule").map(String::as_str),
        Some("EVERY 1 DAY")
    );
    let s3 = id("x:s3:wb-fixtures.invalid/logs/");
    assert_eq!(g.node(&s3).unwrap().kind, NodeKind::TableFunction);
    assert!(g.upstream(&id("t:raw.rmv_s3")).contains(&s3));
    let daily = g.node(&id("t:mart.rmv_daily")).unwrap();
    assert_eq!(daily.state, NodeState::Ok);
    assert!(has_edge(
        &g,
        "t:raw.events",
        "t:mart.rmv_daily",
        EdgeKind::Reads
    ));

    let edge = graph("edge-cases.json");
    assert!(has_edge(
        &edge,
        "t:b.rmv_first",
        "t:b.rmv_second",
        EdgeKind::DependsOn
    ));
    assert_eq!(
        edge.node(&id("t:b.rmv_first")).unwrap().state,
        NodeState::Loading
    );
    assert_eq!(
        edge.node(&id("t:b.rmv_second")).unwrap().state,
        NodeState::Paused
    );
    // Config-file dictionary: `d:` id, source from `system.dictionaries.source`.
    assert!(has_edge(
        &edge,
        "t:a.t1",
        "d:geo_config",
        EdgeKind::LoadsFrom
    ));
    assert!(has_edge(
        &edge,
        "d:geo_config",
        "t:a.v_config_dict",
        EdgeKind::Lookup
    ));
    assert!(has_edge(
        &edge,
        "x:pg:pg.invalid:5432/app.public.geo",
        "t:a.dict_remote",
        EdgeKind::LoadsFrom
    ));
    assert!(matches!(
        edge.node(&id("t:a.dict_remote")).unwrap().state,
        NodeState::Failed { .. }
    ));
    assert!(has_edge(
        &edge,
        "x:named:wb_kafka",
        "t:a.kafka_named",
        EdgeKind::Consumes
    ));
    assert!(has_edge(
        &edge,
        "x:pg:pg.invalid:5432/app",
        "db:ext",
        EdgeKind::Consumes
    ));
    assert!(has_edge(
        &edge,
        "db:ext",
        "t:ext.users",
        EdgeKind::Replicates
    ));
    assert!(edge.diagnostics.contains(&Diagnostic::UnknownEngine {
        node: id("t:a.odd"),
        engine: "FancyNewEngine".into()
    }));
}

#[test]
fn unparsed_select_keeps_dependency_edges() {
    let g = graph("edge-cases.json");
    let broken = id("t:mart.mv_broken");
    assert!(
        g.diagnostics
            .contains(&Diagnostic::UnparsedSelect(broken.clone()))
    );
    assert!(g.node(&broken).unwrap().flags.unparsed_select);
    let incoming: Vec<_> = g
        .edges
        .iter()
        .filter(|e| e.to == broken)
        .map(|e| (e.from.0.as_str(), e.kind))
        .collect();
    assert_eq!(incoming, [("t:a.t1", EdgeKind::Triggers)]);
}

#[test]
fn engine_links() {
    let g = graph("seed-26.9.json");
    let routes = g.edges.iter().find(|e| e.kind == EdgeKind::Routes).unwrap();
    assert_eq!(
        (routes.from.0.as_str(), routes.to.0.as_str()),
        ("t:raw.events_dist", "t:raw.events")
    );
    assert_eq!(routes.label.as_deref(), Some("wb_local"));
    assert_eq!(
        g.node(&id("t:raw.events_dist"))
            .unwrap()
            .detail
            .get("cluster")
            .map(String::as_str),
        Some("wb_local")
    );
    assert!(has_edge(
        &g,
        "t:raw.events_buf",
        "t:raw.events",
        EdgeKind::Flushes
    ));
    let unions: Vec<&str> = g
        .edges
        .iter()
        .filter(|e| e.kind == EdgeKind::Unions)
        .map(|e| e.from.0.as_str())
        .collect();
    assert_eq!(unions, ["t:raw.events"]);
    assert!(
        graph("edge-cases.json")
            .diagnostics
            .contains(&Diagnostic::InvalidPattern(id("t:a.bad_merge")))
    );
}

#[test]
fn kafka_table_and_pipe_share_an_endpoint() {
    let g = graph("clickpipes-cloud.json");
    let kafka: Vec<&NodeId> = g
        .nodes
        .iter()
        .filter(|n| n.id.0.starts_with("x:kafka:"))
        .map(|n| &n.id)
        .collect();
    assert_eq!(kafka.len(), 1);
    let endpoint = kafka[0].0.as_str();
    assert_eq!(
        endpoint,
        "x:kafka:b0.kafka.invalid:9092,b1.kafka.invalid:9092/events"
    );
    assert!(has_edge(
        &g,
        endpoint,
        "t:ingest.kafka_events",
        EdgeKind::Consumes
    ));
    assert!(has_edge(
        &g,
        endpoint,
        "p:00000000-0000-4000-8000-0000000000a1",
        EdgeKind::Ingests
    ));
    let cdc = "p:00000000-0000-4000-8000-0000000000a3";
    let targets: Vec<&str> = g
        .edges
        .iter()
        .filter(|e| e.from.0 == cdc && e.kind == EdgeKind::Ingests)
        .map(|e| e.to.0.as_str())
        .collect();
    assert_eq!(targets, ["t:ingest.public_orders", "t:ingest.public_users"]);
    assert!(has_edge(
        &g,
        "x:s3:wb-bucket.s3.invalid/landing/",
        "p:00000000-0000-4000-8000-0000000000a2",
        EdgeKind::Ingests
    ));
    assert_eq!(
        g.node(&id("p:00000000-0000-4000-8000-0000000000a2"))
            .unwrap()
            .state,
        NodeState::Paused
    );
    assert_eq!(g.node(&id("t:ingest.events")).unwrap().role, Role::Landing);

    // The local Kafka chain plus a pipe on the same topic: still one endpoint.
    let mut inputs = load("kafka-mv-chain.json");
    let mut pipes = load("clickpipes-cloud.json").clickpipes;
    pipes.truncate(1);
    if let Some(kafka) = pipes[0].source.as_mut().and_then(|s| s.kafka.as_mut()) {
        kafka.brokers = Some("kafka.invalid:9092".into());
    }
    if let Some(destination) = pipes[0].destination.as_mut() {
        destination.database = Some("raw".into());
        destination.table = Some("events_in".into());
    }
    inputs.clickpipes = pipes;
    let g = extract(&inputs, &ExtractOptions::default());
    let kafka: Vec<&NodeId> = g
        .nodes
        .iter()
        .filter(|n| n.id.0.starts_with("x:kafka:"))
        .map(|n| &n.id)
        .collect();
    assert_eq!(kafka, [&id("x:kafka:kafka.invalid:9092/events")]);
    assert!(has_edge(
        &g,
        &kafka[0].0,
        "t:raw.kafka_events",
        EdgeKind::Consumes
    ));
    assert!(has_edge(
        &g,
        &kafka[0].0,
        "p:00000000-0000-4000-8000-0000000000a1",
        EdgeKind::Ingests
    ));
    assert!(has_edge(
        &g,
        "t:raw.mv_kafka",
        "t:raw.events_in",
        EdgeKind::WritesTo
    ));
}

#[test]
fn no_credentials_in_any_graph() {
    let url_userinfo = regex::Regex::new(r"[a-zA-Z][a-zA-Z0-9+.\-]*://[^/\s\x22'@]*@").unwrap();
    for name in FIXTURES {
        for show_inner_tables in [false, true] {
            let g = extract(
                &load(name),
                &ExtractOptions {
                    show_inner_tables,
                    databases: None,
                },
            );
            let text = format!("{g:?}");
            for secret in [
                "[HIDDEN]",
                "not-a-secret",
                "AKIA",
                "FAKE-AUTH",
                "BEGIN CERTIFICATE",
                "arn:aws",
                "X-Amz",
            ] {
                assert!(!text.contains(secret), "{name}: graph contains {secret}");
            }
            assert!(
                !url_userinfo.is_match(&text),
                "{name}: graph contains a URL with userinfo"
            );
        }
    }
}

#[test]
fn database_filter_makes_missing_nodes() {
    let only_mart = ExtractOptions {
        show_inner_tables: false,
        databases: Some(BTreeSet::from(["mart".to_string()])),
    };
    let g = extract(&load("seed-26.9.json"), &only_mart);
    let events = g.node(&id("t:raw.events")).unwrap();
    assert_eq!(
        (events.kind, events.database.as_deref()),
        (NodeKind::Missing, Some("raw"))
    );
    assert!(g.diagnostics.contains(&Diagnostic::MissingReference {
        from: id("t:mart.v_by_country"),
        to: id("t:raw.events")
    }));
    assert!(
        g.nodes
            .iter()
            .all(|n| n.kind == NodeKind::Missing || n.database.as_deref() == Some("mart"))
    );
}

#[test]
fn roles_and_graph_queries() {
    let g = graph("seed-26.9.json");
    let role = |text: &str| g.node(&id(text)).unwrap().role;
    assert_eq!(role("t:raw.events_in"), Role::Landing);
    assert_eq!(role("t:raw.geo"), Role::Landing);
    assert_eq!(role("t:raw.mv_geo"), Role::Transform);
    assert_eq!(role("t:raw.dict_geo"), Role::Serving);
    assert_eq!(role("t:raw.pg_users"), Role::Source);
    assert_eq!(role("x:s3:wb-fixtures.invalid/logs/"), Role::Source);
    assert_eq!(role("t:mart.events_geo"), Role::Target);
    let upstream = g.upstream(&id("t:mart.events_geo"));
    assert_eq!(
        upstream,
        [
            "t:raw.dict_geo",
            "t:raw.events_in",
            "t:raw.geo",
            "t:raw.mv_geo"
        ]
        .map(id)
        .into()
    );
    assert!(
        g.downstream(&id("t:raw.events_in"))
            .contains(&id("t:mart.orphan"))
    );
    assert_eq!(g.edges_of(&id("t:raw.dict_geo")).len(), 2);
    assert!(g.node(&id("t:nope.nope")).is_none());
    let kafka = graph("kafka-mv-chain.json");
    assert_eq!(
        kafka.node(&id("t:raw.kafka_events")).unwrap().role,
        Role::Source
    );
}

#[test]
fn clickpipe_rows_decode_allow_listed_fields() {
    let pipes = load("clickpipes-cloud.json").clickpipes;
    assert_eq!(pipes.len(), 3);
    let kafka = pipes[0]
        .source
        .as_ref()
        .and_then(|s| s.kafka.as_ref())
        .unwrap();
    assert_eq!(kafka.consumer_group.as_deref(), Some("clickpipes-events"));
    let pg = pipes[2]
        .source
        .as_ref()
        .and_then(|s| s.postgres.as_ref())
        .unwrap();
    assert_eq!(pg.table_mappings.as_ref().map(Vec::len), Some(2));
    assert_eq!(
        pipes[2]
            .destination
            .as_ref()
            .and_then(|d| d.database.as_deref()),
        Some("ingest")
    );
}

/// Fisher-Yates with a small LCG, so shuffles come from a proptest-chosen seed.
fn shuffle<T>(items: &mut [T], mut seed: u64) {
    for i in (1..items.len()).rev() {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let j = (seed >> 33) as usize % (i + 1);
        items.swap(i, j);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn shuffled_inputs_give_an_equal_graph(fixture in 0usize..FIXTURES.len(), seed in any::<u64>(), show in any::<bool>()) {
        let inputs = load(FIXTURES[fixture]);
        let opts = ExtractOptions { show_inner_tables: show, databases: None };
        let expected = extract(&inputs, &opts);
        let mut shuffled = inputs.clone();
        shuffle(&mut shuffled.databases, seed);
        shuffle(&mut shuffled.tables, seed ^ 1);
        shuffle(&mut shuffled.dictionaries, seed ^ 2);
        shuffle(&mut shuffled.refreshes, seed ^ 3);
        shuffle(&mut shuffled.clickpipes, seed ^ 4);
        prop_assert_eq!(extract(&shuffled, &opts), expected);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(10_000))]

    #[test]
    fn arbitrary_rows_never_panic(inputs in inputs(), show in any::<bool>()) {
        let g = extract(&inputs, &ExtractOptions { show_inner_tables: show, databases: None });
        // Sorted, unique ids; every edge endpoint is a node.
        prop_assert!(g.nodes.windows(2).all(|w| w[0].id < w[1].id));
        prop_assert!(g.edges.windows(2).all(|w| w[0].id < w[1].id));
        prop_assert!(g.edges.iter().all(|e| g.node(&e.from).is_some() && g.node(&e.to).is_some()));
    }
}

/// `n` source tables, each with an MV that joins a shared table and writes to its own target.
fn wide_inputs(n: usize) -> Inputs {
    let table = |name: String, engine: &str| wb_lineage::TableRow {
        database: "w".to_string(),
        uuid: format!("00000000-0000-4000-8000-{:012}", name.len()),
        name,
        engine: engine.to_string(),
        engine_full: format!("{engine} ORDER BY x"),
        ..Default::default()
    };
    let mut tables = vec![table("shared".to_string(), "MergeTree")];
    for i in 0..n {
        let select = format!("SELECT * FROM w.src{i} JOIN w.shared USING x");
        let mut mv = table(format!("mv{i}"), "MaterializedView");
        mv.uuid = format!("00000000-0000-4000-9000-{i:012}");
        mv.engine_full = String::new();
        mv.create_table_query = format!("CREATE MATERIALIZED VIEW w.mv{i} TO w.dst{i} AS {select}");
        mv.as_select = select;
        let mut source = table(format!("src{i}"), "MergeTree");
        source.dependencies_database = vec!["w".to_string()];
        source.dependencies_table = vec![format!("mv{i}")];
        tables.extend([source, table(format!("dst{i}"), "MergeTree"), mv]);
    }
    Inputs {
        tables,
        ..Default::default()
    }
}

/// `extract` plus one upstream and one downstream walk on `wide_inputs(n)`.
fn time_wide(n: usize) -> std::time::Duration {
    let inputs = wide_inputs(n);
    let start = std::time::Instant::now();
    let graph = extract(&inputs, &ExtractOptions::default());
    let downstream = graph.downstream(&id("t:w.src0"));
    let upstream = graph.upstream(&id("t:w.dst0"));
    let elapsed = start.elapsed();
    assert_eq!(graph.nodes.len(), 3 * n + 1);
    assert!(downstream.contains(&id("t:w.dst0")), "{downstream:?}");
    assert!(upstream.contains(&id("t:w.shared")), "{upstream:?}");
    elapsed
}

#[test]
fn extraction_scales_linearly() {
    // Warm up allocators and lazy regexes so the small run is not dominated by one-off costs.
    time_wide(200);
    let small = time_wide(2_500);
    let large = time_wide(10_000);
    // 4x the input: linear-log work takes about 4-5x as long, quadratic work 16x.
    assert!(
        large < small * 10,
        "2.5k sources took {small:?}, 10k took {large:?}"
    );
    assert!(large < std::time::Duration::from_secs(60), "{large:?}");
}
