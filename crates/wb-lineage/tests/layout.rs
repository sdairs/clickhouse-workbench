//! WB-035 acceptance tests for `layout`: determinism and no overlaps on every WB-034 fixture,
//! left-to-right edges and a pinned crossing count on the seed, and its cost on a generated graph.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use wb_lineage::{
    Edge, EdgeId, EdgeKind, ExtractOptions, Graph, Inputs, Layout, LayoutOptions, Node, NodeFlags,
    NodeId, NodeKind, NodeState, NodeStats, Role, extract, layout,
};

const FIXTURES: [&str; 5] = [
    "seed-26.9.json",
    "seed-25.12.json",
    "kafka-mv-chain.json",
    "clickpipes-cloud.json",
    "edge-cases.json",
];

/// The seed's crossing count on its first green run, reviewed in the `lineage-seed` snap.
const SEED_CROSSINGS: usize = 0;

fn graph(name: &str) -> Graph {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/lineage")
        .join(name);
    let text = std::fs::read_to_string(path).expect("fixture");
    let inputs: Inputs = serde_json::from_str(&text).expect("fixture decodes");
    extract(&inputs, &ExtractOptions::default())
}

/// The app's card size: width by label length, 56 pt tall.
fn size(n: &Node) -> [f32; 2] {
    [
        (n.name.chars().count() as f32 * 7.5 + 64.0).clamp(160.0, 260.0),
        56.0,
    ]
}

fn lay(g: &Graph) -> Layout {
    layout(g, &size, &LayoutOptions::default())
}

fn overlaps(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
}

fn assert_no_overlap(l: &Layout, name: &str) {
    for (i, a) in l.nodes.iter().enumerate() {
        for b in &l.nodes[i + 1..] {
            assert!(
                !overlaps(a.rect, b.rect),
                "{name}: {} {:?} overlaps {} {:?}",
                a.id,
                a.rect,
                b.id,
                b.rect
            );
        }
    }
}

#[test]
fn every_fixture_lays_out_deterministically_without_overlaps() {
    for name in FIXTURES {
        let g = graph(name);
        let a = lay(&g);
        let b = lay(&g.clone());
        assert_eq!(a, b, "{name}: two runs differ");
        assert_eq!(a.nodes.len(), g.nodes.len(), "{name}");
        assert_eq!(a.edges.len(), g.edges.len(), "{name}");
        assert_no_overlap(&a, name);
        for (n, b) in g.nodes.iter().zip(&a.nodes) {
            assert_eq!(n.id, b.id);
            assert_eq!(a.node(&n.id), Some(b));
            let c = [b.rect[0] + b.rect[2] / 2.0, b.rect[1] + b.rect[3] / 2.0];
            assert_eq!(
                a.hit(c),
                Some(&n.id),
                "{name}: hit at the centre of {}",
                n.id
            );
        }
        let [x, y, w, h] = a.bounds;
        for b in &a.nodes {
            let r = b.rect;
            assert!(
                r[0] >= x
                    && r[1] >= y
                    && r[0] + r[2] <= x + w + 0.01
                    && r[1] + r[3] <= y + h + 0.01
            );
        }
        for e in &a.edges {
            assert!(e.points.len() >= 2, "{name}: {} has no route", e.id);
        }
    }
}

#[test]
fn seed_edges_run_left_to_right_with_few_crossings() {
    let g = graph("seed-26.9.json");
    let l = lay(&g);
    let by_id: BTreeMap<&NodeId, _> = l.nodes.iter().map(|b| (&b.id, b)).collect();
    for (e, r) in g.edges.iter().zip(&l.edges) {
        let (from, to) = (by_id[&e.from], by_id[&e.to]);
        if r.reversed {
            continue;
        }
        assert!(
            from.rank < to.rank,
            "{} goes {} -> {}",
            e.id,
            from.rank,
            to.rank
        );
        assert!(from.rect[0] + from.rect[2] <= to.rect[0], "{}", e.id);
        let first = r.points[0];
        let last = *r.points.last().unwrap();
        assert!(first[0] < last[0], "{}: {:?}", e.id, r.points);
        for w in r.points.windows(2) {
            assert!(
                w[0][0] <= w[1][0],
                "{}: a route turns back {:?}",
                e.id,
                r.points
            );
        }
    }
    assert!(l.edges.iter().all(|e| !e.reversed), "the seed has no cycle");
    // Pinned at the first green run's value (0): equality, since nothing is below it.
    assert_eq!(l.crossings, SEED_CROSSINGS, "crossings moved off the pin");
    // Column headers: a role shared by 60% of a rank, else none (rank 0 mixes sources and
    // landing tables).
    let roles: Vec<Option<Role>> = l.ranks.iter().map(|r| r.role).collect();
    assert_eq!(
        roles,
        [
            None,
            None,
            Some(Role::Target),
            Some(Role::Transform),
            Some(Role::Target)
        ]
    );
    assert_eq!(
        by_id[&NodeId("x:s3:wb-fixtures.invalid/logs/".into())].rank,
        0
    );
    // A table with no writer sits just before its nearest reader.
    assert_eq!(by_id[&NodeId("t:raw.events_buf".into())].rank, 1);
}

#[test]
fn cycles_are_reversed_for_ranking_and_drawn_backwards() {
    let g = graph("edge-cases.json");
    let l = lay(&g);
    let back: Vec<_> = l.edges.iter().filter(|e| e.reversed).collect();
    assert!(!back.is_empty(), "edge-cases has a cycle");
    for r in back {
        let first = r.points[0];
        let last = *r.points.last().unwrap();
        assert!(
            first[0] > last[0],
            "{} runs right to left: {:?}",
            r.id,
            r.points
        );
    }
}

#[test]
fn empty_and_single_node_graphs() {
    let l = lay(&Graph::default());
    assert!(l.nodes.is_empty() && l.ranks.is_empty());
    let g = Graph {
        nodes: vec![node(0, NodeKind::Table)],
        ..Graph::default()
    };
    let l = lay(&g);
    assert_eq!(l.nodes[0].rect, [0.0, 0.0, 160.0, 56.0]);
    assert_eq!(l.bounds, [0.0, 0.0, 160.0, 56.0]);
}

fn nid(i: usize) -> NodeId {
    NodeId(format!("t:g.n{i:05}"))
}

fn node(i: usize, kind: NodeKind) -> Node {
    Node {
        id: nid(i),
        kind,
        database: Some("g".into()),
        name: format!("n{i:05}"),
        label: format!("n{i:05}"),
        engine: None,
        role: match kind {
            NodeKind::Endpoint => Role::Source,
            NodeKind::MaterializedView => Role::Transform,
            NodeKind::Dictionary => Role::Serving,
            _ => Role::Target,
        },
        stats: NodeStats::default(),
        state: NodeState::Ok,
        detail: BTreeMap::new(),
        flags: NodeFlags::default(),
    }
}

/// A lineage-shaped graph: databases of 100 objects in eight stages (endpoints, landing tables,
/// MVs, targets, dictionaries, …); edges go one or two stages on inside a database, a few cross
/// databases, and one in fifty goes back a stage, making cycles.
fn generated(nodes: usize, edges: usize) -> Graph {
    const STAGES: usize = 8;
    const DB: usize = 100;
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize
    };
    let kinds = [
        NodeKind::Endpoint,
        NodeKind::Table,
        NodeKind::MaterializedView,
        NodeKind::Table,
        NodeKind::MaterializedView,
        NodeKind::Table,
        NodeKind::Dictionary,
        NodeKind::MaterializedView,
    ];
    let stage = |i: usize| (i % DB) * STAGES / DB;
    let g_nodes: Vec<Node> = (0..nodes).map(|i| node(i, kinds[stage(i)])).collect();
    // Node indices of each (database, stage).
    let dbs = nodes.div_ceil(DB);
    let mut at: Vec<Vec<Vec<usize>>> = vec![vec![Vec::new(); STAGES]; dbs];
    for i in 0..nodes {
        at[i / DB][stage(i)].push(i);
    }
    let mut set = BTreeMap::new();
    while set.len() < edges {
        let a = rnd() % nodes;
        let (db, st) = (a / DB, stage(a));
        let (to_db, to_st) = match rnd() % 50 {
            0 if st > 0 => (db, st - 1),
            1..=3 => ((db + 1) % dbs, (st + 1).min(STAGES - 1)),
            n if n % 3 == 0 => (db, (st + 2).min(STAGES - 1)),
            _ => (db, (st + 1).min(STAGES - 1)),
        };
        let pool = &at[to_db][to_st];
        if pool.is_empty() {
            continue;
        }
        let b = pool[rnd() % pool.len()];
        if a == b {
            continue;
        }
        let id = EdgeId(format!("{}->{}:WritesTo", nid(a), nid(b)));
        set.insert(
            id.clone(),
            Edge {
                id,
                from: nid(a),
                to: nid(b),
                kind: EdgeKind::WritesTo,
                label: None,
            },
        );
    }
    Graph {
        nodes: g_nodes,
        edges: set.into_values().collect(),
        diagnostics: Vec::new(),
    }
}

fn time(g: &Graph) -> (Duration, Layout) {
    let start = Instant::now();
    let l = lay(g);
    (start.elapsed(), l)
}

#[test]
fn layout_scales_linearly() {
    let warm = generated(200, 300);
    time(&warm);
    let small = generated(500, 750);
    let large = generated(2_000, 3_000);
    let (ts, ls) = time(&small);
    let (tl, ll) = time(&large);
    assert_no_overlap(&ls, "small");
    assert_eq!(ll.nodes.len(), 2_000);
    // 4x the input: linear-log work takes about 4-5x as long, quadratic work 16x.
    assert!(
        tl < ts * 10 + Duration::from_millis(20),
        "500 took {ts:?}, 2000 took {tl:?}"
    );
}

/// `cargo test -p wb-lineage --release --test layout -- --ignored --nocapture`
#[test]
#[ignore = "timing: run in release"]
fn perf_2000_nodes_3000_edges_under_60ms() {
    let g = generated(2_000, 3_000);
    time(&g);
    let mut runs: Vec<Duration> = (0..7).map(|_| time(&g).0).collect();
    runs.sort();
    let median = runs[runs.len() / 2];
    let l = lay(&g);
    println!(
        "layout 2000 nodes / 3000 edges: median {median:?}, min {:?}, crossings {}, ranks {}",
        runs[0],
        l.crossings,
        l.ranks.len()
    );
    assert_no_overlap(&l, "generated");
    assert!(median < Duration::from_millis(60), "{median:?}");
}
