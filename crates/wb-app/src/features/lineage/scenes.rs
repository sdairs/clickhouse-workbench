//! The Lineage tab's scenes (WB-035), over the `m0-demo` inventory with the cache primed from
//! WB-034's fixtures (scenes cannot await): `lineage-empty`, `lineage-loading`, `lineage-seed`,
//! `lineage-selected` (`raw.mv_geo`), `lineage-filtered` (`mart`), `lineage-search` (`geo`),
//! `lineage-error`, `lineage-cloud-pipes` and `lineage-large` (a generated 2 000-node graph).

use std::collections::BTreeMap;
use std::sync::Arc;

use wb_core::TargetId;
use wb_lineage::{
    Edge, EdgeId, EdgeKind, Graph, Inputs, LayoutOptions, Node, NodeFlags, NodeId, NodeKind,
    NodeState, NodeStats, Role, layout,
};

use super::source::{FetchWarning, Fetched, FixtureLineageSource, LineageError};
use super::{Data, build, cards, open_at};
use crate::shell::TabId;
use crate::state::AppState;

/// The m0-demo project's running local server.
pub fn local() -> TargetId {
    TargetId::LocalClickHouse {
        project: "/fixture/acme".into(),
        name: "default".into(),
    }
}

/// m0-demo's `analytics` Cloud service.
pub fn cloud() -> TargetId {
    TargetId::CloudService {
        org: "00000000-0000-4000-8000-000000000001".into(),
        id: "00000000-0000-4000-8000-000000000002".into(),
    }
}

fn demo(s: &mut AppState) {
    if let Err(e) = crate::services::prime(s, "m0-demo.toml", "/fixture/acme") {
        s.services.error = Some(format!("m0-demo: {e}"));
    }
}

/// The canvas viewport at the snapshot size (1280×800, sidebar and inspector open), so a
/// one-frame `--snap` draws the graph fitted: the canvas only learns its size from its first
/// layout. The fit stays pending, so a live run refits to the real size.
const SNAP_VIEWPORT: [f32; 2] = [720.0, 630.0];

fn fit_for_snap(s: &mut AppState) {
    for t in s.lineage.tabs.values_mut() {
        if t.viewport.is_none() && t.shown.is_some() {
            t.viewport = Some(SNAP_VIEWPORT);
            super::canvas::fit_readable(t);
            t.viewport = None;
            t.fit_pending = true;
        }
    }
}

/// Puts `result` in `target`'s cache as a fetch that just landed.
pub fn prime(s: &mut AppState, target: &TargetId, result: Result<Fetched, LineageError>) {
    let generation = s.lineage.next_generation;
    s.lineage.next_generation += 1;
    let c = s.lineage.cache.entry(target.clone()).or_default();
    c.fetched_at = s.lineage.now;
    c.loading = false;
    c.stale = false;
    match result {
        Ok(f) => c.data = Some(Arc::new(build(f, generation))),
        Err(e) => c.error = Some(e),
    }
}

fn fixture(name: &str) -> Result<Fetched, LineageError> {
    FixtureLineageSource::named(name).load_now()
}

/// A tab on the local server showing the seed.
pub fn seed_tab(s: &mut AppState) -> TabId {
    demo(s);
    prime(s, &local(), fixture("seed-26.9.json"));
    open_at(s, local(), None, None)
}

pub fn empty(s: &mut AppState) {
    demo(s);
    prime(
        s,
        &local(),
        Ok(Fetched {
            inputs: Inputs::default(),
            warnings: Vec::new(),
        }),
    );
    open_at(s, local(), None, None);
    fit_for_snap(s);
}

pub fn loading(s: &mut AppState) {
    demo(s);
    s.lineage.cache.entry(local()).or_default().loading = true;
    open_at(s, local(), None, None);
    fit_for_snap(s);
}

pub fn seed(s: &mut AppState) {
    seed_tab(s);
    fit_for_snap(s);
}

pub fn selected(s: &mut AppState) {
    let id = seed_tab(s);
    super::select(s, id, Some(NodeId("t:raw.mv_geo".into())));
    fit_for_snap(s);
}

pub fn filtered(s: &mut AppState) {
    let id = seed_tab(s);
    super::filter(s, id, Some("mart".into()));
    fit_for_snap(s);
}

pub fn search(s: &mut AppState) {
    let id = seed_tab(s);
    super::view::open_search(s, id);
    let edit = s.lineage.search_edit(id);
    *edit = rune::TextEdit::new("geo");
    edit.set_caret(3);
    edit.focused = true;
    if let Some(tab) = s.lineage.tabs.get_mut(&id) {
        let shown = tab.shown.clone();
        if let Some(sr) = &mut tab.search {
            sr.matches = super::view::matches(shown.as_deref(), "geo");
        }
        super::relight(tab);
    }
    fit_for_snap(s);
}

pub fn error(s: &mut AppState) {
    demo(s);
    prime(
        s,
        &local(),
        Err(LineageError::Query {
            message: "Code 497 ACCESS_DENIED: default: Not enough privileges.".into(),
            details: Some(
                "default: Not enough privileges. To execute this query, it's necessary to have \
                 the grant SHOW TABLES ON *.*. (ACCESS_DENIED) (version 26.9.1.1312 (official build))"
                    .into(),
            ),
        }),
    );
    let id = open_at(s, local(), None, None);
    if let Some(t) = s.lineage.tabs.get_mut(&id) {
        t.details_open = true;
    }
    fit_for_snap(s);
}

pub fn cloud_pipes(s: &mut AppState) {
    demo(s);
    prime(s, &cloud(), fixture("clickpipes-cloud.json"));
    open_at(s, cloud(), None, None);
    fit_for_snap(s);
}

pub fn cloud_pipes_signin(s: &mut AppState) {
    demo(s);
    let mut f = fixture("clickpipes-cloud.json");
    if let Ok(f) = &mut f {
        f.inputs.clickpipes.clear();
        f.warnings.push(FetchWarning::PipesNeedSignIn);
    }
    // Signed in with OAuth (read-only): the exit 4 needs an API key, not a sign-in (FU-19).
    super::pipes_auth::scene_auth(s, "oauth");
    prime(s, &cloud(), f);
    open_at(s, cloud(), None, None);
    fit_for_snap(s);
}

pub fn large(s: &mut AppState) {
    demo(s);
    let graph = generated(2_000, 3_000);
    let lay = layout(&graph, &cards::size, &LayoutOptions::default());
    let generation = s.lineage.next_generation;
    s.lineage.next_generation += 1;
    let c = s.lineage.cache.entry(local()).or_default();
    c.data = Some(Arc::new(Data {
        inputs: Arc::new(Inputs::default()),
        graph: Arc::new(graph),
        layout: Arc::new(lay),
        warnings: Vec::new(),
        generation,
    }));
    c.fetched_at = s.lineage.now;
    open_at(s, local(), None, None);
    fit_for_snap(s);
}

/// A lineage-shaped graph: 20 databases of 100 objects in eight stages; edges go one or two
/// stages on inside a database, a few cross databases, and one in fifty goes back a stage.
pub fn generated(nodes: usize, edges: usize) -> Graph {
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
        (NodeKind::StreamSource, Role::Source, "Kafka"),
        (NodeKind::NullTable, Role::Landing, "Null"),
        (
            NodeKind::MaterializedView,
            Role::Transform,
            "MaterializedView",
        ),
        (NodeKind::Table, Role::Target, "MergeTree"),
        (
            NodeKind::MaterializedView,
            Role::Transform,
            "MaterializedView",
        ),
        (NodeKind::Table, Role::Target, "SummingMergeTree"),
        (NodeKind::Dictionary, Role::Serving, "Dictionary"),
        (NodeKind::Distributed, Role::Serving, "Distributed"),
    ];
    let stage = |i: usize| (i % DB) * STAGES / DB;
    let id = |i: usize| NodeId(format!("t:db{:02}.obj_{i:04}", i / DB));
    let mut g_nodes: Vec<Node> = (0..nodes)
        .map(|i| {
            let (kind, role, engine) = kinds[stage(i)];
            Node {
                id: id(i),
                kind,
                database: Some(format!("db{:02}", i / DB)),
                name: format!("obj_{i:04}"),
                label: format!("obj_{i:04}"),
                engine: Some(engine.into()),
                role,
                stats: NodeStats::default(),
                state: NodeState::Ok,
                detail: BTreeMap::new(),
                flags: NodeFlags::default(),
            }
        })
        .collect();
    g_nodes.sort_by(|a, b| a.id.cmp(&b.id));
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
        let eid = EdgeId(format!("{}->{}:WritesTo", id(a), id(b)));
        set.insert(
            eid.clone(),
            Edge {
                id: eid,
                from: id(a),
                to: id(b),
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
