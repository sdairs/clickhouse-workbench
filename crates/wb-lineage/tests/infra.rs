//! WB-036 acceptance tests for `wb_lineage::infra`: the fleet fixture's node and edge list, shared
//! Kafka sources across an engine table and a ClickPipe, Distributed and host matching, a Postgres
//! engine at a local Postgres target, the lane-band layout and its determinism.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde::Deserialize;
use wb_lineage::infra::{
    self, ClusterRow, ConsumerLink, InfraEdgeKind, InfraGraph, InfraInputs, InfraNode,
    InfraNodeKind, InfraTarget, Lane, PairLink,
};
use wb_lineage::{ClickPipeRow, ExtractOptions, Inputs, LayoutOptions, NodeId, TableRow, extract};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

/// A graph's rows: a `fixtures/lineage/` file name or the rows inline.
#[derive(Deserialize)]
#[serde(untagged)]
enum Lineage {
    File(String),
    Inline(Inputs),
}

#[derive(Deserialize)]
struct Fleet {
    targets: Vec<InfraTarget>,
    #[serde(default)]
    lineage: BTreeMap<String, Lineage>,
    #[serde(default)]
    stale: BTreeSet<String>,
    #[serde(default)]
    clusters: BTreeMap<String, Vec<ClusterRow>>,
    #[serde(default)]
    clickpipes: BTreeMap<String, Vec<ClickPipeRow>>,
    #[serde(default)]
    consumers: Vec<ConsumerLink>,
    #[serde(default)]
    pairs: Vec<PairLink>,
}

fn fleet() -> InfraInputs {
    let text = std::fs::read_to_string(root().join("infra/fleet.json")).expect("fleet.json");
    let f: Fleet = serde_json::from_str(&text).expect("fleet.json decodes");
    let graphs = f
        .lineage
        .into_iter()
        .map(|(k, l)| {
            let inputs = match l {
                Lineage::File(name) => {
                    let t = std::fs::read_to_string(root().join("lineage").join(name)).unwrap();
                    serde_json::from_str(&t).unwrap()
                }
                Lineage::Inline(i) => i,
            };
            (k, extract(&inputs, &ExtractOptions::default()))
        })
        .collect();
    InfraInputs {
        targets: f.targets,
        graphs,
        stale: f.stale,
        clusters: f.clusters,
        clickpipes: f.clickpipes,
        consumers: f.consumers,
        pairs: f.pairs,
        ..InfraInputs::default()
    }
}

/// One line per node and edge, as the expected file holds them.
fn dump(g: &InfraGraph) -> String {
    let mut out = String::new();
    for n in &g.nodes {
        out.push_str(&format!(
            "node {} {:?} {:?} {:?}\n",
            n.id, n.kind, n.label, n.detail
        ));
    }
    for e in &g.edges {
        out.push_str(&format!(
            "edge {} -> {} {:?} label={:?} stale={} by={:?}\n",
            e.from,
            e.to,
            e.kind,
            e.label,
            e.stale,
            e.defined_by.as_ref().map(NodeId::as_str)
        ));
    }
    out
}

const PROD_EU: &str =
    "cloud-service:00000000-0000-4000-8000-000000000001:00000000-0000-4000-8000-000000000005";
const LOCAL: &str = "local-clickhouse:%2Ffixture%2Facme:default";
const SHARD_A: &str = "remote:8d6c3a52-1f0e-4a8e-9b51-0c2d6e5f7a10";
const SHARD_B: &str = "remote:8d6c3a52-1f0e-4a8e-9b51-0c2d6e5f7a11";

fn tg(key: &str) -> NodeId {
    infra::target_node(key)
}

#[test]
fn fleet_matches_expected() {
    let actual = dump(&infra::extract(&fleet()));
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/expected/infra-fleet.txt");
    if std::env::var_os("WB_BLESS").is_some() {
        std::fs::write(&path, &actual).unwrap();
    }
    let expected = std::fs::read_to_string(path).expect("tests/expected/infra-fleet.txt");
    assert_eq!(
        actual, expected,
        "run with WB_BLESS=1 to rewrite tests/expected/infra-fleet.txt"
    );
}

#[test]
fn fleet_has_every_edge_kind_once_at_least() {
    let g = infra::extract(&fleet());
    let has = |f: &dyn Fn(&InfraEdgeKind) -> bool| g.edges.iter().any(|e| f(&e.kind));
    assert!(has(&|k| matches!(k, InfraEdgeKind::ClickPipe { .. })));
    assert!(has(&|k| *k == InfraEdgeKind::StreamEngine));
    assert!(has(&|k| *k == InfraEdgeKind::ExternalEngine));
    assert!(has(&|k| matches!(k, InfraEdgeKind::Distributed { .. })));
    assert!(has(&|k| *k == InfraEdgeKind::RemoteFunction));
    assert!(has(&|k| *k == InfraEdgeKind::Consumer));
    assert!(has(&|k| *k == InfraEdgeKind::ComparePair));
    // Two pipes on prod-eu.
    let pipes = g
        .edges
        .iter()
        .filter(|e| matches!(e.kind, InfraEdgeKind::ClickPipe { .. }) && e.to == tg(PROD_EU))
        .count();
    assert_eq!(pipes, 2);
    // ch-shard-b is stale: its remote() edge is, nothing else from a fresh target is.
    for e in &g.edges {
        assert_eq!(e.stale, e.owner() == Some(SHARD_B), "{}", e.id);
    }
    assert!(
        g.edges
            .iter()
            .any(|e| e.kind == InfraEdgeKind::RemoteFunction
                && e.from == tg(SHARD_B)
                && e.to == tg(SHARD_A))
    );
}

#[test]
fn a_kafka_table_and_a_clickpipe_on_the_same_brokers_share_one_source() {
    let g = infra::extract(&fleet());
    let kafka: Vec<&InfraNode> = g
        .nodes
        .iter()
        .filter(|n| n.id.as_str() == "src:kafka:kafka.invalid:9092")
        .collect();
    assert_eq!(kafka.len(), 1);
    let into: BTreeSet<(&NodeId, String)> = g
        .edges
        .iter()
        .filter(|e| e.from == kafka[0].id)
        .map(|e| (&e.to, format!("{:?}", e.kind)))
        .collect();
    let local = tg(LOCAL);
    let prod = tg(PROD_EU);
    let shard = tg(SHARD_A);
    // The local Kafka engine table, ch-shard-a's, and prod-eu's ClickPipe.
    assert!(
        into.contains(&(&local, "StreamEngine".to_string())),
        "{into:?}"
    );
    assert!(
        into.contains(&(&shard, "StreamEngine".to_string())),
        "{into:?}"
    );
    assert!(
        into.iter()
            .any(|(to, k)| **to == prod && k.starts_with("ClickPipe")),
        "{into:?}"
    );
}

#[test]
fn distributed_rows_local_or_self_add_no_edge_and_unknown_hosts_get_a_node() {
    let g = infra::extract(&fleet());
    // The local server's wb_local cluster routes to localhost:19000: itself.
    assert!(
        !g.edges
            .iter()
            .any(|e| matches!(e.kind, InfraEdgeKind::Distributed { .. }) && e.from == tg(LOCAL))
    );
    let dist: Vec<(&NodeId, &NodeId)> = g
        .edges
        .iter()
        .filter(|e| matches!(e.kind, InfraEdgeKind::Distributed { .. }))
        .map(|e| (&e.from, &e.to))
        .collect();
    let unknown = infra::unknown_node("ch-c.db.example.invalid", 9000);
    // shard-a's is_local row adds nothing; shard-b matches (case and trailing dot ignored);
    // shard-c is unregistered.
    assert_eq!(
        dist,
        vec![(&tg(SHARD_A), &tg(SHARD_B)), (&tg(SHARD_A), &unknown)]
    );
    let unknowns: Vec<&InfraNode> = g
        .nodes
        .iter()
        .filter(|n| n.kind == InfraNodeKind::UnknownHost)
        .collect();
    assert_eq!(unknowns.len(), 1);
    assert_eq!(unknowns[0].id, unknown);
    assert_eq!(
        infra::unknown_host(&unknown),
        Some(("ch-c.db.example.invalid".into(), 9000))
    );
}

fn target(key: &str, lane: Lane, endpoints: &[(&str, u16)]) -> InfraTarget {
    InfraTarget {
        key: key.into(),
        label: key.into(),
        lane,
        env: None,
        postgres: false,
        status: "running".into(),
        endpoints: endpoints.iter().map(|(h, p)| ((*h).into(), *p)).collect(),
    }
}

fn graph_of(tables: Vec<TableRow>) -> wb_lineage::Graph {
    extract(
        &Inputs {
            tables,
            ..Inputs::default()
        },
        &ExtractOptions::default(),
    )
}

fn table(name: &str, engine: &str, engine_full: &str) -> TableRow {
    TableRow {
        database: "db".into(),
        name: name.into(),
        engine: engine.into(),
        engine_full: engine_full.into(),
        ..TableRow::default()
    }
}

#[test]
fn localhost_matches_a_local_server_by_its_tcp_port() {
    let mut i = InfraInputs {
        targets: vec![
            target("a", Lane::Remote, &[("ch-a.invalid", 9000)]),
            target("local", Lane::Local, &[("127.0.0.1", 8123), ("::1", 19000)]),
        ],
        ..InfraInputs::default()
    };
    i.graphs.insert(
        "a".into(),
        graph_of(vec![
            table("t", "MergeTree", "MergeTree ORDER BY x"),
            table("d", "Distributed", "Distributed('c', 'db', 't')"),
        ]),
    );
    let row = |host: &str, port: u16, local: bool| ClusterRow {
        cluster: "c".into(),
        shard_num: 1,
        replica_num: 1,
        host_name: host.into(),
        port,
        is_local: local,
    };
    i.clusters.insert(
        "a".into(),
        vec![
            row("ch-a.invalid", 9000, true),
            row("localhost", 19000, false),
            row("LOCALHOST", 8124, false),
        ],
    );
    let g = infra::extract(&i);
    let to: Vec<&str> = g
        .edges
        .iter()
        .filter(|e| matches!(e.kind, InfraEdgeKind::Distributed { .. }))
        .map(|e| e.to.as_str())
        .collect();
    assert_eq!(to, ["tg:local", "uh:localhost:8124"]);
}

#[test]
fn a_cloud_services_own_cluster_adds_no_unknown_hosts() {
    let mut i = InfraInputs {
        targets: vec![target("svc", Lane::Cloud, &[("svc.invalid", 9440)])],
        ..InfraInputs::default()
    };
    i.graphs.insert(
        "svc".into(),
        graph_of(vec![
            table("t", "SharedMergeTree", "SharedMergeTree ORDER BY x"),
            table("d", "Distributed", "Distributed('default', 'db', 't')"),
        ]),
    );
    let row = |host: &str, local: bool| ClusterRow {
        cluster: "default".into(),
        host_name: host.into(),
        port: 9000,
        is_local: local,
        ..ClusterRow::default()
    };
    i.clusters.insert(
        "svc".into(),
        vec![
            row("c-x-server-0.internal", true),
            row("c-x-server-1.internal", false),
        ],
    );
    let g = infra::extract(&i);
    assert!(g.edges.is_empty(), "{:?}", g.edges);
    assert_eq!(g.nodes.len(), 1);
}

#[test]
fn a_postgres_engine_at_a_local_postgres_port_is_a_target_edge() {
    let mut pg = target("pg", Lane::Local, &[("localhost", 5432)]);
    pg.postgres = true;
    let mut i = InfraInputs {
        targets: vec![target("ch", Lane::Local, &[("localhost", 9000)]), pg],
        ..InfraInputs::default()
    };
    i.graphs.insert(
        "ch".into(),
        graph_of(vec![
            table(
                "users",
                "PostgreSQL",
                "PostgreSQL('127.0.0.1:5432', 'app', 'users', 'app', '[HIDDEN]')",
            ),
            table(
                "other",
                "PostgreSQL",
                "PostgreSQL('pg.invalid:5432', 'app', 'other', 'app', '[HIDDEN]')",
            ),
        ]),
    );
    let g = infra::extract(&i);
    let ext: Vec<(&str, &str)> = g
        .edges
        .iter()
        .filter(|e| e.kind == InfraEdgeKind::ExternalEngine)
        .map(|e| (e.from.as_str(), e.to.as_str()))
        .collect();
    assert_eq!(
        ext,
        [("src:pg:pg.invalid:5432", "tg:ch"), ("tg:pg", "tg:ch")]
    );
    let by = g
        .edges
        .iter()
        .find(|e| e.from.as_str() == "tg:pg")
        .and_then(|e| e.defined_by.clone());
    assert_eq!(by, Some(NodeId("t:db.users".into())));
}

fn size(n: &InfraNode) -> [f32; 2] {
    [
        (n.label.chars().count() as f32 * 7.5 + 64.0).clamp(160.0, 260.0),
        match n.kind {
            InfraNodeKind::Target(_) => 56.0,
            _ => 44.0,
        },
    ]
}

fn inside(outer: [f32; 4], r: [f32; 4]) -> bool {
    r[0] >= outer[0]
        && r[1] >= outer[1]
        && r[0] + r[2] <= outer[0] + outer[2]
        && r[1] + r[3] <= outer[1] + outer[3]
}

#[test]
fn layout_puts_every_target_in_its_lane_band_and_is_deterministic() {
    let g = infra::extract(&fleet());
    let opts = LayoutOptions::default();
    let a = infra::layout_full(&g, &size, &opts);
    let b = infra::layout_full(&g, &size, &opts);
    assert_eq!(a, b);
    assert_eq!(infra::layout(&g, &size, &opts), a.layout);
    // Bands top to bottom, not overlapping.
    let lanes: Vec<Lane> = a.lanes.iter().map(|l| l.lane).collect();
    assert_eq!(lanes, Lane::ALL);
    for w in a.lanes.windows(2) {
        assert!(w[0].rect[1] + w[0].rect[3] <= w[1].rect[1]);
        assert!(w[0].rect[3] >= 64.0);
    }
    for (n, b) in g.nodes.iter().zip(&a.layout.nodes) {
        assert_eq!(n.id, b.id);
        let lane = match n.kind {
            InfraNodeKind::Target(l) => l,
            InfraNodeKind::UnknownHost => Lane::Remote,
            _ => continue,
        };
        let band = a.lanes.iter().find(|l| l.lane == lane).unwrap();
        assert!(
            inside(band.rect, b.rect),
            "{} {:?} not in {:?}",
            n.id,
            b.rect,
            band.rect
        );
        assert_eq!(b.rank, 1);
    }
    // Sources left of targets, clients right of them; no two cards overlap.
    for (n, b) in g.nodes.iter().zip(&a.layout.nodes) {
        match n.kind {
            InfraNodeKind::Source { .. } => assert_eq!(b.rank, 0),
            InfraNodeKind::Clients => assert_eq!(b.rank, 2),
            _ => {}
        }
    }
    let r = &a.layout.nodes;
    for (i, x) in r.iter().enumerate() {
        for y in &r[i + 1..] {
            let o = x.rect[0] < y.rect[0] + y.rect[2]
                && y.rect[0] < x.rect[0] + x.rect[2]
                && x.rect[1] < y.rect[1] + y.rect[3]
                && y.rect[1] < x.rect[1] + x.rect[3];
            assert!(!o, "{} overlaps {}", x.id, y.id);
        }
    }
    // Inside the Cloud band: prod before staging.
    let y_of = |key: &str| a.layout.node(&tg(key)).unwrap().rect[1];
    assert!(
        y_of(PROD_EU)
            < y_of(
                "cloud-service:00000000-0000-4000-8000-000000000001:00000000-0000-4000-8000-000000000007"
            )
    );
    assert_eq!(a.layout.edges.len(), g.edges.len());
}

#[test]
fn an_empty_map_still_has_three_bands() {
    let a = infra::layout_full(&InfraGraph::default(), &size, &LayoutOptions::default());
    assert_eq!(a.lanes.len(), 3);
    assert!(a.lanes.iter().all(|l| l.empty && l.rect[3] >= 64.0));
}

#[test]
fn mermaid_has_a_subgraph_per_lane_and_dashed_pairs() {
    let m = infra::to_mermaid(&infra::extract(&fleet()));
    assert!(m.starts_with("flowchart LR\n"));
    for lane in ["local [Local]", "cloud [Cloud]", "remote [Remote]"] {
        assert!(m.contains(&format!("subgraph {lane}")), "{m}");
    }
    assert_eq!(m.matches("-.->").count(), 1, "{m}");
}

#[test]
fn mermaid_declares_every_target_in_its_lane_and_suffixes_postgres() {
    let i = fleet();
    let m = infra::to_mermaid(&infra::extract(&i));
    // Every lane holds every one of its targets (FU-19: Cloud showed only prod-eu).
    for lane in Lane::ALL {
        let body: String = m
            .split(&format!("subgraph {} [", lane.key()))
            .nth(1)
            .and_then(|rest| rest.split("    end\n").next())
            .unwrap_or_default()
            .to_owned();
        for t in i.targets.iter().filter(|t| t.lane == lane) {
            let label = if t.postgres {
                format!("{} (PG)", t.label)
            } else {
                t.label.clone()
            };
            assert!(
                body.contains(&format!("[\"{label}\"]")),
                "{lane:?} {label}: {m}"
            );
        }
    }
    // The local CH and PG `default`s read apart.
    assert_eq!(m.matches("[\"default (PG)\"]").count(), 1, "{m}");
    assert_eq!(m.matches("[\"default\"]").count(), 1, "{m}");
}
