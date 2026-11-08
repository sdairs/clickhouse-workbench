//! `map`: the infrastructure map (WB-036, 02-ux "Infrastructure map", vision item 6). One
//! singleton tab, kind `"map"`: every local and remote target and the active organization's Cloud
//! services (FU-21, D-18) as a card in its lane (Local, Cloud · <org>, Remote), external sources on the left, pinned consumers on the right, and edges for ClickPipes,
//! Kafka / queue / Postgres engines, Distributed and `remote()` links, consumers and compare
//! pairs. `wb_lineage::infra` builds and lays it out; it draws on WB-035's canvas pieces (camera,
//! edge shapes). Facts are fetched only while the tab is visible (`facts.rs`).
//!
//! Pressing a target opens its Service page (a Cloud service or Cloud Postgres) or reveals it in
//! the sidebar (local, remote: they have no page yet); an edge's label chip opens what defines it
//! (a ClickPipe: the inspector; an engine or `remote()`: Lineage on that table; Distributed: the
//! Table page; a consumer: Connections searching its client; a compare pair: Compare). An
//! unregistered host's "Register…" opens WB-021's form with its host and port. `settings.toml`
//! `[map] renderer = "mermaid"` draws the view-only Mermaid fallback instead.
//!
//! Keys: `map/tab`, `map/header`, `map/filter/lane/<lane>`, `map/filter/env`, `map/copy-mermaid`,
//! `map/fit`, `map/refresh`, `map/org`, `map/capped`, `map/load-more`, `map/warning/pipes-auth`,
//! `map/loading`, `map/canvas`, `map/world`, `map/edges`,
//! `map/edges-stale`, `map/lane/<lane>` (+ `/hint`, `/register`), `map/node/<NodeId>`,
//! `map/edge/<EdgeId>`, `map/register/<NodeId>`, `map/as-of/<NodeId>`, `map/mermaid`, `map/empty`;
//! the inspector's `inspector/map/pipe`.

#[cfg(test)]
mod cap_tests;
pub mod facts;
#[cfg(test)]
mod fu19_tests;
mod header;
pub mod scenes;
#[cfg(test)]
mod tests;
mod view;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use rune::{KeyEvent, Tx};
use wb_core::TargetId;
use wb_core::compare_pairs::ComparePairStore;
use wb_core::consumers::ConsumerStore;
use wb_lineage::infra::{self, InfraEdgeKind, InfraGraph, Lane, MapLayout};
use wb_lineage::{EdgeId, LayoutOptions, NodeId};

use crate::action::Action;
use crate::feature::{CloseVerdict, Feature, Selection, TabSpec, TabTitle};
use crate::features::fleet::filters::EnvFilter;
use crate::features::lineage::canvas::Camera;
use crate::shell::TabId;
use crate::state::AppState;

/// The tab kind, and the feature's id and key prefix.
pub const KIND: &str = "map";

pub static FEATURE: Feature = Feature {
    id: KIND,
    tabs: &[TabSpec {
        kind: KIND,
        singleton: true,
        title,
        view: view::view,
        save: |_, _| Some(serde_json::json!({})),
        restore: |_, _, _| true,
        close,
    }],
    inspector: Some(view::inspector),
    poll: Some(poll),
    on_key: Some(on_key),
    ..Feature::NONE
};

pub static OPEN: Action = Action {
    id: "map.open",
    title: "Show infrastructure map",
    section: "Map",
    keywords: &[
        "infra",
        "topology",
        "lanes",
        "clickpipes",
        "distributed",
        "fleet",
    ],
    run: |s, _| {
        open(s);
    },
    ..Action::BASE
};

pub static COPY_MERMAID: Action = Action {
    id: "map.copy-mermaid",
    title: "Copy map as Mermaid",
    section: "Map",
    keywords: &["diagram", "flowchart", "export"],
    enabled: |s| active(s).map(|_| ()).ok_or("no map tab is active"),
    run: |s, tx| tx.copy(mermaid(s)),
    ..Action::BASE
};

/// What the tab draws: the filtered graph, its layout and the world geometry.
pub struct Shown {
    pub graph: Arc<InfraGraph>,
    pub lay: Arc<MapLayout>,
    /// Added to layout coordinates for world coordinates (room for the column headers).
    pub offset: [f32; 2],
    pub size: [f32; 2],
    /// Stale target keys and their "as of" times.
    pub as_of: BTreeMap<String, String>,
    /// The Cloud lane's title: "Cloud · <active organization>".
    pub cloud_title: String,
}

/// What the derived view was built from: it is rebuilt when any of it moves.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Sig {
    inventory: u64,
    facts: u64,
    consumers: u64,
    pairs: u64,
    hidden: BTreeSet<Lane>,
    env: EnvFilter,
    org: Option<String>,
}

/// `AppState::map`.
pub struct State {
    pub tab: Option<TabId>,
    /// Lanes toggled off in the header.
    pub hidden: BTreeSet<Lane>,
    pub env: EnvFilter,
    pub env_open: bool,
    pub cam: Camera,
    pub viewport: Option<[f32; 2]>,
    pub fit_pending: bool,
    pub moved: bool,
    pub facts: facts::Facts,
    /// Running Cloud services that get facts ([`facts::PAGE`] per open, plus "Load 20 more").
    pub limit: usize,
    pub shown: Option<Arc<Shown>>,
    sig: Option<Sig>,
    /// The edge whose chip was pressed (the inspector shows a ClickPipe's).
    pub selected_edge: Option<EdgeId>,
    /// Scenes: the Mermaid fallback regardless of `settings.toml`.
    pub force_mermaid: bool,
    /// Scenes: no fetches start (headless frames can't await them).
    pub frozen: bool,
    /// Scenes and tests: the wall clock "as of" times read.
    pub clock: Option<SystemTime>,
    pub now: f64,
    /// `consumers.toml` / `compare-pairs.toml` when their features haven't loaded them.
    consumers: Option<ConsumerStore>,
    pairs: Option<ComparePairStore>,
    last_active: bool,
}

impl Default for State {
    fn default() -> Self {
        State {
            tab: None,
            hidden: BTreeSet::new(),
            env: EnvFilter::Any,
            env_open: false,
            cam: Camera::default(),
            viewport: None,
            fit_pending: true,
            moved: false,
            facts: facts::Facts::default(),
            limit: facts::PAGE,
            shown: None,
            sig: None,
            selected_edge: None,
            force_mermaid: false,
            frozen: false,
            clock: None,
            now: 0.0,
            consumers: None,
            pairs: None,
            last_active: false,
        }
    }
}

/// The active tab, when it is the map.
pub fn active(s: &AppState) -> Option<TabId> {
    let id = s.shell.tabs.active()?;
    (s.shell.tabs.get(id)?.kind == KIND).then_some(id)
}

/// Opens (or focuses) the Map tab.
pub fn open(s: &mut AppState) -> TabId {
    if !s.map.tab.is_some_and(|t| s.shell.tabs.contains(t)) {
        // A new open: the first page of running Cloud services again.
        s.map.limit = facts::PAGE;
    }
    let id = s.shell.tabs.open(KIND);
    s.map.tab = Some(id);
    s.shell.sync();
    id
}

fn title(_: &AppState, _: TabId) -> TabTitle {
    TabTitle::new("Map")
}

fn close(s: &mut AppState, _: TabId) -> CloseVerdict {
    s.map.tab = None;
    s.map.selected_edge = None;
    if matches!(&s.shell.selection, Selection::Item { feature, .. } if *feature == KIND) {
        s.shell.selection = Selection::None;
    }
    CloseVerdict::Close
}

/// WB-037's pins: the Connections feature's store once it loaded it, else this feature's copy.
pub fn consumer_store(s: &AppState) -> &ConsumerStore {
    if s.connections.consumers_loaded {
        return &s.connections.consumers;
    }
    static EMPTY: std::sync::OnceLock<ConsumerStore> = std::sync::OnceLock::new();
    s.map
        .consumers
        .as_ref()
        .unwrap_or_else(|| EMPTY.get_or_init(ConsumerStore::new))
}

/// WB-039's remembered pairs: the Compare feature's store once loaded, else this feature's copy.
pub fn pair_store(s: &AppState) -> &ComparePairStore {
    if s.compare.store_loaded {
        return &s.compare.store;
    }
    static EMPTY: std::sync::OnceLock<ComparePairStore> = std::sync::OnceLock::new();
    s.map
        .pairs
        .as_ref()
        .unwrap_or_else(|| EMPTY.get_or_init(ComparePairStore::new))
}

/// Reads both files once, for when their features haven't.
fn load_stores(s: &mut AppState) {
    if s.map.consumers.is_none() {
        s.map.consumers = Some(
            ConsumerStore::load_from(s.store.store().as_ref()).unwrap_or_else(|e| {
                log::warn!("{e}");
                ConsumerStore::new()
            }),
        );
    }
    if s.map.pairs.is_none() {
        s.map.pairs = Some(
            ComparePairStore::load_from(s.store.store().as_ref()).unwrap_or_else(|e| {
                log::warn!("{e}");
                ComparePairStore::new()
            }),
        );
    }
}

/// Puts test or scene stores in place of the files, as WB-037's and WB-039's features hold them.
pub fn use_stores(s: &mut AppState, consumers: ConsumerStore, pairs: ComparePairStore) {
    s.connections.consumers = consumers;
    s.connections.consumers_loaded = true;
    s.compare.store = pairs;
    s.compare.store_loaded = true;
    s.map.sig = None;
}

fn sig(s: &AppState) -> Sig {
    Sig {
        inventory: s.inventory.store.generation(),
        facts: s.map.facts.generation,
        consumers: consumer_store(s).generation(),
        pairs: pair_store(s).generation(),
        hidden: s.map.hidden.clone(),
        env: s.map.env,
        org: s.inventory.active_org().map(str::to_owned),
    }
}

/// Re-derives the shown graph when its inputs moved. Returns whether it did.
pub fn sync(s: &mut AppState) -> bool {
    let now = sig(s);
    if s.map.sig.as_ref() == Some(&now) && s.map.shown.is_some() {
        return false;
    }
    let shown = derive(s);
    let first = s.map.shown.is_none();
    s.map.shown = Some(Arc::new(shown));
    s.map.sig = Some(now);
    if first || !s.map.moved {
        s.map.fit_pending = true;
        view::fit_if_pending(s);
    }
    true
}

/// The graph after the lane and env filters: hidden targets go with their edges, and sources,
/// clients and unknown hosts left with no edge go too.
fn derive(s: &AppState) -> Shown {
    let inputs = facts::inputs(s);
    let full = infra::extract(&inputs);
    let tags = &s.env_tags.tags;
    let hidden: BTreeSet<NodeId> = facts::shown_targets(s)
        .into_iter()
        .filter(|t| {
            let lane = facts::infra_target(t).lane;
            s.map.hidden.contains(&lane) || !s.map.env.matches(t, tags)
        })
        .map(|t| infra::target_node(&t.id.key()))
        .collect();
    let edges: Vec<_> = full
        .edges
        .into_iter()
        .filter(|e| !hidden.contains(&e.from) && !hidden.contains(&e.to))
        .collect();
    let linked: BTreeSet<&NodeId> = edges.iter().flat_map(|e| [&e.from, &e.to]).collect();
    let unknown_hidden = s.map.hidden.contains(&Lane::Remote);
    let nodes = full
        .nodes
        .into_iter()
        .filter(|n| match n.kind {
            infra::InfraNodeKind::Target(_) => !hidden.contains(&n.id),
            infra::InfraNodeKind::UnknownHost => !unknown_hidden && linked.contains(&n.id),
            _ => linked.contains(&n.id),
        })
        .collect();
    let graph = InfraGraph { nodes, edges };
    let opts = LayoutOptions {
        node_gap: view::NODE_GAP,
        ..LayoutOptions::default()
    };
    let lay = infra::layout_full(&graph, &view::size, &opts);
    let [bx, by, bw, bh] = lay.layout.bounds;
    let pad = view::PAD;
    Shown {
        offset: [pad - bx, pad + view::HEADER - by],
        size: [bw + 2.0 * pad, bh + 2.0 * pad + view::HEADER],
        graph: Arc::new(graph),
        lay: Arc::new(lay),
        as_of: facts::as_of(s),
        cloud_title: match s.inventory.active_org_name() {
            n if n.is_empty() => Lane::Cloud.title().to_owned(),
            n => format!("{} · {n}", Lane::Cloud.title()),
        },
    }
}

/// "Copy as Mermaid": the shown (filtered) map.
pub fn mermaid(s: &AppState) -> String {
    match &s.map.shown {
        Some(sh) => infra::to_mermaid(&sh.graph),
        None => infra::to_mermaid(&infra::extract(&facts::inputs(s))),
    }
}

/// Whether `settings.toml` asks for the Mermaid renderer (`[map] renderer = "mermaid"`).
pub fn mermaid_renderer(s: &AppState) -> bool {
    s.map.force_mermaid
        || s.store
            .settings
            .extra
            .get("map")
            .and_then(|m| m.get("renderer"))
            .and_then(|r| r.as_str())
            == Some("mermaid")
}

/// Toggles a lane.
pub fn toggle_lane(s: &mut AppState, lane: Lane) {
    if !s.map.hidden.remove(&lane) {
        s.map.hidden.insert(lane);
    }
    sync(s);
}

pub fn set_env(s: &mut AppState, env: EnvFilter) {
    s.map.env = env;
    s.map.env_open = false;
    sync(s);
}

/// The target a `tg:` node names.
pub fn target_of(_: &AppState, node: &NodeId) -> Option<TargetId> {
    infra::target_key(node).and_then(TargetId::from_key)
}

/// A target card's press: its Service page (Cloud), else revealed in the sidebar.
pub fn open_target(s: &mut AppState, id: &TargetId, tx: &mut Tx) {
    crate::features::fleet::cards::select_target(s, id);
    match id {
        TargetId::CloudService { .. } => {
            crate::features::cloud_services::page::open(s, id);
        }
        TargetId::CloudPostgres { .. } => {
            crate::features::cloud_postgres::page::open(s, id);
        }
        TargetId::Remote { id: uuid } => {
            s.shell.sidebar.set_open(true);
            tx.scroll_into_view(crate::features::remotes::sidebar::row_key(*uuid));
        }
        TargetId::LocalPostgres { .. } => {
            s.shell.sidebar.set_open(true);
            tx.scroll_into_view(crate::features::local_postgres::rows::row_key(id));
        }
        TargetId::LocalClickHouse { .. } => {
            s.shell.sidebar.set_open(true);
            tx.scroll_into_view(crate::features::local_servers::rows::row_key(id));
        }
    }
    s.shell.sync();
    tx.wake_after(Duration::ZERO);
}

/// A lineage node of `owner`'s graph, as `(database, name)`.
fn table_of(s: &AppState, owner: &TargetId, node: &NodeId) -> Option<(String, String)> {
    let g = s.map.facts.entries.get(owner)?.graph.as_ref()?;
    let n = g.node(node)?;
    Some((n.database.clone()?, n.name.clone()))
}

/// An edge chip's press: open what defines the edge.
pub fn press_edge(s: &mut AppState, edge: &EdgeId) {
    let Some(e) = s
        .map
        .shown
        .as_ref()
        .and_then(|sh| sh.graph.edge(edge).cloned())
    else {
        return;
    };
    let owner = e.owner().and_then(TargetId::from_key);
    match &e.kind {
        InfraEdgeKind::ClickPipe { .. } => {
            s.map.selected_edge = Some(e.id.clone());
            s.shell.selection = Selection::Item {
                feature: KIND,
                id: e.id.0.clone(),
            };
            s.shell.inspector.set_open(true);
        }
        InfraEdgeKind::StreamEngine
        | InfraEdgeKind::QueueEngine
        | InfraEdgeKind::ExternalEngine
        | InfraEdgeKind::RemoteFunction => {
            if let Some(t) = owner {
                let db = e
                    .defined_by
                    .as_ref()
                    .and_then(|n| table_of(s, &t, n))
                    .map(|x| x.0);
                crate::features::lineage::open_at(s, t, db, e.defined_by.clone());
            }
        }
        InfraEdgeKind::Distributed { .. } => {
            if let Some(t) = owner
                && let Some((db, name)) = e.defined_by.as_ref().and_then(|n| table_of(s, &t, n))
            {
                crate::features::table::open(s, t, &db, &name);
            }
        }
        InfraEdgeKind::Consumer => {
            let Some(t) = target_of(s, &e.from) else {
                return;
            };
            let client = s
                .map
                .shown
                .as_ref()
                .and_then(|sh| sh.graph.node(&e.to))
                .map(|n| n.detail.clone())
                .unwrap_or_default();
            crate::features::connections::open(s, t);
            s.connections.search = rune::TextEdit::new(client);
            s.connections.dirty = true;
        }
        InfraEdgeKind::ComparePair => {
            let (Some(l), Some(r)) = (target_of(s, &e.from), target_of(s, &e.to)) else {
                return;
            };
            let dbs = pair_store(s)
                .pairs()
                .iter()
                .find(|p| p.left == l && p.right == r)
                .map(|p| (p.left_db.clone(), p.right_db.clone()))
                .unwrap_or_else(|| ("default".into(), "default".into()));
            crate::features::compare::open_pair(s, l, r, &dbs.0, &dbs.1, None);
        }
    }
    s.shell.sync();
}

/// "Register…" on an unknown host: WB-021's form with its host and native port.
pub fn register(s: &mut AppState, node: &NodeId) {
    let Some((host, port)) = infra::unknown_host(node) else {
        return;
    };
    crate::features::remotes::dialog::open_new(s, None);
    if let Some(f) = s.remotes.dialog.as_mut() {
        f.host = rune::TextEdit::new(host.clone());
        f.native_port = rune::TextEdit::new(port.to_string());
        f.name = rune::TextEdit::new(host.split('.').next().unwrap_or(&host).to_owned());
    }
    s.remotes.changed();
}

fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    s.map.now = now;
    let mut changed = facts::drain(s);
    if s.map.tab.is_some_and(|id| !s.shell.tabs.contains(id)) {
        s.map.tab = None;
    }
    let act = active(s).is_some();
    if act && !s.map.last_active {
        load_stores(s);
        changed = true;
    }
    s.map.last_active = act;
    if !act {
        return changed;
    }
    if s.map.tab.is_none() {
        s.map.tab = active(s);
    }
    if !s.map.frozen && facts::schedule(s) {
        changed = true;
    }
    if !s.map.frozen
        && let Some(at) = facts::next_expiry(s)
    {
        // The slow auto refresh: look again when the first facts expire.
        tx.wake_after(Duration::from_secs_f64((at - now).max(0.0) + 0.01));
    }
    changed |= sync(s);
    if s.map.facts.inflight() > 0 && s.services.waker().is_none() {
        // No waker (tests without Services): look again soon while a fetch runs.
        tx.wake_after(Duration::from_millis(16));
    }
    changed
}

fn on_key(s: &mut AppState, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    if active(s).is_none() {
        return false;
    }
    if ev.is_command('0') {
        return view::fit(s);
    }
    if ev.is_command('=') || ev.is_command('+') {
        return view::step_zoom(s, 1.25);
    }
    if ev.is_command('-') {
        return view::step_zoom(s, 1.0 / 1.25);
    }
    if ev.key == rune::Key::Escape && s.map.selected_edge.is_some() {
        s.map.selected_edge = None;
        if matches!(&s.shell.selection, Selection::Item { feature, .. } if *feature == KIND) {
            s.shell.selection = Selection::None;
        }
        return true;
    }
    false
}
