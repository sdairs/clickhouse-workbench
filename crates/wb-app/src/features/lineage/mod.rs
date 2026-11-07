//! `lineage`: the Lineage tab (WB-035, 02-ux "Lineage", D-07). Tab kind `"lineage"`, one per
//! target: fetches lineage rows through [`source::LineageSource`], runs `wb_lineage::extract` and
//! `wb_lineage::layout` off the UI thread, and draws the graph on a canvas with live pan and zoom
//! (`canvas.rs`), node cards (`cards.rs`), upstream/downstream highlighting, a database filter, `/`
//! search, fit-to-view and a node inspector (`inspector.rs`).
//!
//! Cache: per `TargetId` (inputs, graph, layout, fetch time), in memory only. Opening a tab uses a
//! cache younger than 60 s; ⟳ and ⌘R refetch; [`mark_stale`] (WB-047's `SchemaChanged` and
//! `PipesChanged`) refetches at once when the tab shows. Fetches land through one `rune::Latest`,
//! so a slow fetch for a target the person left is dropped.
//!
//! Keys: `lineage/tab/<id>`, `lineage/toolbar`, `lineage/db/<name>` (`lineage/db/all`),
//! `lineage/diagnostics` (+ `lineage/diagnostic/<i>`), `lineage/warning/<i>`, `lineage/refresh`,
//! `lineage/fit`, `lineage/canvas`, `lineage/world`, `lineage/headers`, `lineage/edges`,
//! `lineage/edges-lit`, `lineage/node/<NodeId>`, `lineage/search`, `lineage/empty`,
//! `lineage/loading`, `lineage/error` (+ `lineage/error/details`, `lineage/retry`); the inspector's
//! `inspector/lineage/{summary,ddl,upstream,downstream,edges,actions}`.

pub mod canvas;
pub mod cards;
pub mod inspector;
pub mod metrics;
pub mod metrics_scenes;
pub mod metrics_view;
pub mod scenes;
pub mod source;
#[cfg(test)]
mod tests;
mod view;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use rune::{Key, KeyEvent, Latest, TextEdit, Tx};
use serde_json::{Value, json};
use wb_core::{Engine, Location, Status, TargetId};
use wb_lineage::{
    EdgeId, ExtractOptions, Graph, Inputs, Layout, LayoutOptions, NodeId, extract, layout,
};

use crate::action::Action;
use crate::feature::{CloseVerdict, Feature, Selection, TabSpec, TabTitle};
use crate::shell::TabId;
use crate::state::AppState;
use source::{FetchWarning, LineageError, LineageSource, PipesFetch, QueryLineageSource};

/// The tab kind, and the feature's id and key prefix.
pub const KIND: &str = "lineage";
/// A cache younger than this is used as is when a tab opens.
pub const FRESH_FOR: f64 = 60.0;

pub static FEATURE: Feature = Feature {
    id: KIND,
    tabs: &[TabSpec {
        kind: KIND,
        singleton: false,
        title,
        view: view::view,
        save,
        restore,
        close,
    }],
    inspector: Some(inspector::inspector),
    poll: Some(poll),
    on_key: Some(on_key),
    ..Feature::NONE
};

pub static OPEN: Action = Action {
    id: "lineage.open",
    title: "Show lineage",
    section: "Lineage",
    keywords: &["graph", "materialized views", "flow", "dependencies"],
    shortcut: Some("cmd+l"),
    enabled: |s| {
        lineage_target(s)
            .map(|_| ())
            .ok_or("no ClickHouse target to show")
    },
    run: |s, _| {
        if let Some(t) = lineage_target(s) {
            open_at(s, t, None, None);
        }
    },
    ..Action::BASE
};

pub static FIT: Action = Action {
    id: "lineage.fit",
    title: "Fit lineage graph",
    section: "Lineage",
    keywords: &["zoom", "view", "all"],
    shortcut: Some("cmd+0"),
    enabled: has_lineage_tab,
    run: |s, _| {
        if let Some(id) = active(s)
            && let Some(t) = s.lineage.tabs.get_mut(&id)
        {
            canvas::fit(t);
        }
    },
    ..Action::BASE
};

pub static REFRESH: Action = Action {
    id: "lineage.refresh",
    title: "Refresh lineage",
    section: "Lineage",
    keywords: &["reload", "refetch"],
    shortcut: Some("cmd+r"),
    enabled: has_lineage_tab,
    run: |s, _| {
        if let Some(id) = active(s) {
            refresh(s, id);
        }
    },
    ..Action::BASE
};

fn has_lineage_tab(s: &AppState) -> Result<(), &'static str> {
    active(s).map(|_| ()).ok_or("no lineage tab is active")
}

/// Builds the source for a target on the UI thread; the source fetches off it.
pub type SourceFactory = Arc<dyn Fn(&AppState, &TargetId) -> Arc<dyn LineageSource> + Send + Sync>;

/// One fetch, extracted and laid out.
pub struct Data {
    pub inputs: Arc<Inputs>,
    pub graph: Arc<Graph>,
    pub layout: Arc<Layout>,
    pub warnings: Vec<FetchWarning>,
    /// Bumped by every landed fetch: tabs re-derive their filtered view when it moves.
    pub generation: u64,
}

/// A target's cache entry.
#[derive(Default)]
pub struct Cached {
    pub data: Option<Arc<Data>>,
    pub error: Option<LineageError>,
    /// App time of the last landed fetch.
    pub fetched_at: f64,
    pub loading: bool,
    /// Marked by WB-047's schema and pipe events.
    pub stale: bool,
}

/// What the fetch worker hands back.
pub struct Landed {
    target: TargetId,
    result: Result<Data, LineageError>,
}

/// What a tab draws: the graph after the database filter, its layout and the world geometry.
pub struct Shown {
    pub graph: Arc<Graph>,
    pub layout: Arc<Layout>,
    /// Out-of-filter neighbours kept as faint context cards.
    pub context: BTreeSet<NodeId>,
    pub generation: u64,
    pub database: Option<String>,
    /// Added to layout coordinates to get world coordinates (room for the column headers).
    pub offset: [f32; 2],
    /// The world element's size.
    pub size: [f32; 2],
}

/// The open `/` search.
#[derive(Default)]
pub struct Search {
    pub edit: TextEdit,
    /// Matching nodes, left to right then top to bottom.
    pub matches: Vec<NodeId>,
    /// The match Enter last centred.
    pub at: Option<usize>,
}

/// One Lineage tab.
pub struct LineageTab {
    pub target: TargetId,
    /// `None` = All.
    pub database: Option<String>,
    pub selected: Option<NodeId>,
    pub selected_edge: Option<EdgeId>,
    pub search: Option<Search>,
    pub cam: canvas::Camera,
    /// The canvas viewport's size, from its last layout.
    pub viewport: Option<[f32; 2]>,
    /// Fit once the viewport and a layout are known (the tab's first layout).
    pub fit_pending: bool,
    /// The person moved the camera since the last fit.
    pub moved: bool,
    /// Pending fits take the whole graph, however small (metrics on: every node, edge chip and
    /// lane header in view; FU-10), instead of [`canvas::fit_readable`]'s floor.
    pub fit_whole: bool,
    pub shown: Option<Arc<Shown>>,
    /// Lit nodes and edges; `None` lights everything.
    pub lit: Option<Arc<Lit>>,
    /// The world rect cards were last built for (graphs above [`canvas::CULL_ABOVE`] nodes).
    pub cull: Option<[f32; 4]>,
    pub diagnostics_open: bool,
    pub details_open: bool,
}

/// What stays lit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lit {
    pub nodes: BTreeSet<NodeId>,
    pub edges: BTreeSet<EdgeId>,
}

impl LineageTab {
    pub fn new(target: TargetId) -> Self {
        LineageTab {
            target,
            database: None,
            selected: None,
            selected_edge: None,
            search: None,
            cam: canvas::Camera::default(),
            viewport: None,
            fit_pending: true,
            moved: false,
            fit_whole: false,
            shown: None,
            lit: None,
            cull: None,
            diagnostics_open: false,
            details_open: false,
        }
    }
}

/// `AppState::lineage`.
pub struct State {
    pub tabs: BTreeMap<TabId, LineageTab>,
    pub cache: BTreeMap<TargetId, Cached>,
    pub source: SourceFactory,
    pub fetch: Latest<Landed>,
    /// The last poll's app time.
    pub now: f64,
    next_generation: u64,
    /// The active tab the last poll saw, to notice a lineage tab coming into view.
    last_active: Option<TabId>,
    waker_set: bool,
    /// The search field's edit when its tab is gone (a handler racing a close).
    scratch: TextEdit,
}

impl Default for State {
    fn default() -> Self {
        State {
            tabs: BTreeMap::new(),
            cache: BTreeMap::new(),
            source: Arc::new(query_source),
            fetch: Latest::default(),
            now: 0.0,
            next_generation: 1,
            last_active: None,
            waker_set: false,
            scratch: TextEdit::default(),
        }
    }
}

impl State {
    /// The search field's edit for `id` (opening the search if it isn't).
    pub fn search_edit(&mut self, id: TabId) -> &mut TextEdit {
        match self.tabs.get_mut(&id) {
            Some(t) => &mut t.search.get_or_insert_with(Search::default).edit,
            None => &mut self.scratch,
        }
    }

    pub fn data(&self, t: &TargetId) -> Option<&Arc<Data>> {
        self.cache.get(t).and_then(|c| c.data.as_ref())
    }
}

/// The real source: WB-024's transport from the query feature's resolver, and ClickPipes for
/// Cloud services through the auth-aware chctl (an exit 4 reaches WB-016's sign-in flow).
pub fn query_source(s: &AppState, t: &TargetId) -> Arc<dyn LineageSource> {
    let target = s.inventory.store.get(t).cloned();
    let resolver = s.query.resolver.clone();
    let resolve: source::Resolve = Arc::new(move || {
        let target = target.clone().ok_or_else(|| {
            LineageError::NotReady("the target is not in the inventory yet: refresh".into())
        })?;
        resolver(&target)
            .map(|r| r.transport)
            .map_err(|e| LineageError::NotReady(format!("{}: {e}", target.display_name)))
    });
    let chctl = crate::features::cloud_auth::aware_chctl(s).or_else(|| {
        s.services
            .fake()
            .map(|f| f.clone() as Arc<dyn wb_chctl::Chctl>)
    });
    let pipes = match (t, chctl) {
        (TargetId::CloudService { org, id }, Some(chctl)) => Some(PipesFetch {
            chctl,
            org: org.clone(),
            service: id.clone(),
            cwd: crate::features::cloud_auth::cloud_cwd(s),
        }),
        _ => None,
    };
    Arc::new(QueryLineageSource {
        resolve,
        cloud: matches!(t, TargetId::CloudService { .. }),
        pipes,
    })
}

/// The active tab, when it is a Lineage tab.
pub fn active(s: &AppState) -> Option<TabId> {
    let id = s.shell.tabs.active()?;
    (s.shell.tabs.get(id)?.kind == KIND).then_some(id)
}

/// ⌘L's target: the active query tab's, else the toolbar's active target, else the first
/// running local ClickHouse, else any ClickHouse target.
pub fn lineage_target(s: &AppState) -> Option<TargetId> {
    if let Some(id) = crate::features::query::active(s)
        && let Some(t) = s.query.tabs.get(&id).and_then(|t| t.target.clone())
    {
        return Some(t);
    }
    if let Some(id) = active(s)
        && let Some(t) = s.lineage.tabs.get(&id)
    {
        return Some(t.target.clone());
    }
    if let Some(t) = &s.query.active_target
        && s.inventory.store.get(t).is_some()
    {
        return Some(t.clone());
    }
    let mut ch: Vec<_> = s
        .inventory
        .store
        .iter()
        .filter(|t| t.kind == Engine::ClickHouse)
        .collect();
    ch.sort_by_key(|t| {
        (
            t.status != Status::Running,
            !matches!(t.location, Location::Local { .. }),
            t.display_name.clone(),
        )
    });
    ch.first().map(|t| t.id.clone())
}

/// Opens or focuses the Lineage tab for `target`, filtered to `database` when given, and selects
/// `node`. WB-036's edges and WB-044's `ShowLineage` call it.
pub fn open_at(
    s: &mut AppState,
    target: TargetId,
    database: Option<String>,
    node: Option<NodeId>,
) -> TabId {
    let existing = s
        .lineage
        .tabs
        .iter()
        .find(|(id, t)| t.target == target && s.shell.tabs.contains(**id))
        .map(|(id, _)| *id);
    let id = match existing {
        Some(id) => {
            s.shell.tabs.activate(id);
            id
        }
        None => {
            let id = s.shell.tabs.open(KIND);
            s.lineage.tabs.insert(id, LineageTab::new(target.clone()));
            id
        }
    };
    if let Some(t) = s.lineage.tabs.get_mut(&id) {
        if database.is_some() {
            t.database = database;
        }
        if node.is_some() {
            t.selected = node;
            t.selected_edge = None;
        }
    }
    s.lineage.last_active = Some(id);
    ensure(s, &target, false);
    sync_tab(s, id);
    if s.lineage
        .tabs
        .get(&id)
        .is_some_and(|t| t.selected.is_some())
    {
        select_shell(s, id);
    }
    s.shell.sync();
    id
}

/// Fetches `target` unless its cache is fresh (or a fetch is running), or always when `force`.
fn ensure(s: &mut AppState, target: &TargetId, force: bool) {
    let now = s.lineage.now;
    if let Some(c) = s.lineage.cache.get(target) {
        let fresh =
            !c.stale && (c.data.is_some() || c.error.is_some()) && now - c.fetched_at < FRESH_FOR;
        if !force && (fresh || c.loading) {
            return;
        }
    }
    let src = (s.lineage.source)(s, target);
    let handle = s.services.runtime_handle();
    let generation = s.lineage.next_generation;
    s.lineage.next_generation += 1;
    // The Latest drops any other target's fetch: it fetches again when it next shows.
    for (t, c) in s.lineage.cache.iter_mut() {
        if c.loading && t != target {
            c.loading = false;
            c.stale = true;
        }
    }
    s.lineage.cache.entry(target.clone()).or_default().loading = true;
    s.lineage.fetch.request(target.clone(), move |t: TargetId| {
        let result = block_on(handle, src.fetch(&t)).map(|f| build(f, generation));
        Landed { target: t, result }
    });
}

/// Extract and lay out a fetch (on the fetch worker).
pub fn build(f: source::Fetched, generation: u64) -> Data {
    let graph = extract(&f.inputs, &ExtractOptions::default());
    let lay = layout(&graph, &cards::size, &LayoutOptions::default());
    Data {
        inputs: Arc::new(f.inputs),
        graph: Arc::new(graph),
        layout: Arc::new(lay),
        warnings: f.warnings,
        generation,
    }
}

fn block_on<F: std::future::Future<Output = Result<T, LineageError>>, T>(
    h: Option<tokio::runtime::Handle>,
    f: F,
) -> Result<T, LineageError> {
    match h {
        Some(h) => h.block_on(f),
        None => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| LineageError::Query {
                message: format!("could not start a runtime: {e}"),
                details: None,
            })?
            .block_on(f),
    }
}

/// ⟳: refetch the tab's target.
pub fn refresh(s: &mut AppState, id: TabId) {
    if let Some(t) = s.lineage.tabs.get(&id).map(|t| t.target.clone()) {
        ensure(s, &t, true);
    }
}

/// WB-047's `SchemaChanged { target, .. }` and `PipesChanged { target }`: the cache is stale,
/// refetched at once if its tab shows.
#[allow(dead_code, reason = "WB-047's bus events call it")]
pub fn mark_stale(s: &mut AppState, target: &TargetId) {
    if let Some(c) = s.lineage.cache.get_mut(target) {
        c.stale = true;
    }
    if let Some(id) = active(s)
        && s.lineage.tabs.get(&id).is_some_and(|t| &t.target == target)
    {
        ensure(s, target, false);
    }
}

fn land(s: &mut AppState, l: Landed) {
    let now = s.lineage.now;
    let c = s.lineage.cache.entry(l.target.clone()).or_default();
    c.loading = false;
    c.fetched_at = now;
    c.stale = false;
    match l.result {
        Ok(d) => {
            c.data = Some(Arc::new(d));
            c.error = None;
        }
        Err(e) => c.error = Some(e),
    }
    let ids: Vec<TabId> = s
        .lineage
        .tabs
        .iter()
        .filter(|(_, t)| t.target == l.target)
        .map(|(id, _)| *id)
        .collect();
    for id in ids {
        sync_tab(s, id);
    }
}

/// Re-derive a tab's filtered view when its data or filter moved, keeping the camera unless the
/// person has not moved it since the last fit.
fn sync_tab(s: &mut AppState, id: TabId) -> bool {
    let Some(tab) = s.lineage.tabs.get(&id) else {
        return false;
    };
    let Some(data) = s.lineage.data(&tab.target).cloned() else {
        return false;
    };
    if tab
        .shown
        .as_ref()
        .is_some_and(|sh| sh.generation == data.generation && sh.database == tab.database)
    {
        return false;
    }
    let shown = Arc::new(view::derive(&data, tab.database.as_deref()));
    let Some(tab) = s.lineage.tabs.get_mut(&id) else {
        return false;
    };
    let first = tab.shown.is_none();
    tab.shown = Some(shown);
    if first || !tab.moved {
        tab.fit_pending = true;
    }
    if tab.selected.as_ref().is_some_and(|n| {
        tab.shown
            .as_ref()
            .is_some_and(|sh| sh.graph.node(n).is_none())
    }) {
        tab.selected = None;
        tab.selected_edge = None;
    }
    if let Some(search) = &mut tab.search {
        search.matches = view::matches(tab.shown.as_deref(), &search.edit.text);
        search.at = None;
    }
    relight(tab);
    canvas::fit_if_pending(tab);
    true
}

/// Recompute what is lit: the search's matches while it has text, else the selected edge's
/// ends, else the selected node with everything up- and downstream of it.
pub fn relight(tab: &mut LineageTab) {
    let Some(sh) = tab.shown.clone() else {
        tab.lit = None;
        return;
    };
    let g = &sh.graph;
    let nodes: Option<BTreeSet<NodeId>> = match (&tab.search, &tab.selected_edge, &tab.selected) {
        (Some(search), _, _) if !search.edit.text.trim().is_empty() => {
            Some(search.matches.iter().cloned().collect())
        }
        (_, Some(e), _) => g
            .edges
            .iter()
            .find(|x| &x.id == e)
            .map(|x| [x.from.clone(), x.to.clone()].into_iter().collect()),
        (_, _, Some(n)) => {
            let mut set = g.upstream(n);
            set.extend(g.downstream(n));
            set.insert(n.clone());
            Some(set)
        }
        _ => None,
    };
    tab.lit = nodes.map(|nodes| {
        let edges = match &tab.selected_edge {
            Some(e)
                if tab
                    .search
                    .as_ref()
                    .is_none_or(|s| s.edit.text.trim().is_empty()) =>
            {
                [e.clone()].into_iter().collect()
            }
            _ => g
                .edges
                .iter()
                .filter(|e| nodes.contains(&e.from) && nodes.contains(&e.to))
                .map(|e| e.id.clone())
                .collect(),
        };
        Arc::new(Lit { nodes, edges })
    });
}

/// Select `node` in tab `id` (`None` clears).
pub fn select(s: &mut AppState, id: TabId, node: Option<NodeId>) {
    let Some(tab) = s.lineage.tabs.get_mut(&id) else {
        return;
    };
    tab.selected = node;
    tab.selected_edge = None;
    tab.diagnostics_open = false;
    relight(tab);
    select_shell(s, id);
}

/// Select an edge from the inspector's edge list.
pub fn select_edge(s: &mut AppState, id: TabId, edge: EdgeId) {
    if let Some(tab) = s.lineage.tabs.get_mut(&id) {
        tab.selected_edge = Some(edge);
        relight(tab);
    }
}

fn select_shell(s: &mut AppState, id: TabId) {
    let has = s
        .lineage
        .tabs
        .get(&id)
        .is_some_and(|t| t.selected.is_some());
    let ours = matches!(&s.shell.selection, Selection::Item { feature, .. } if *feature == KIND);
    if has {
        s.shell.selection = Selection::Item {
            feature: KIND,
            id: id.key(),
        };
    } else if ours {
        s.shell.selection = Selection::None;
    }
}

/// Choose the database filter (`None` = All).
pub fn filter(s: &mut AppState, id: TabId, database: Option<String>) {
    if let Some(t) = s.lineage.tabs.get_mut(&id) {
        t.database = database;
    }
    sync_tab(s, id);
}

fn title(s: &AppState, id: TabId) -> TabTitle {
    let Some(t) = s.lineage.tabs.get(&id) else {
        return TabTitle::new("Lineage");
    };
    TabTitle {
        text: format!("Lineage: {}", target_name(s, &t.target)),
        busy: s.lineage.cache.get(&t.target).is_some_and(|c| c.loading),
        ..TabTitle::default()
    }
}

/// The target's display name, else its key.
pub fn target_name(s: &AppState, t: &TargetId) -> String {
    s.inventory.store.get(t).map_or_else(
        || match t {
            TargetId::LocalClickHouse { name, .. } => name.clone(),
            other => other.key(),
        },
        |x| x.display_name.clone(),
    )
}

fn save(s: &AppState, id: TabId) -> Option<Value> {
    let t = s.lineage.tabs.get(&id)?;
    let m = metrics::saved(s, id);
    Some(json!({ "target": t.target.key(), "database": t.database, "metrics": m }))
}

fn restore(s: &mut AppState, id: TabId, v: &Value) -> bool {
    let Some(target) = v
        .get("target")
        .and_then(Value::as_str)
        .and_then(TargetId::from_key)
    else {
        return false;
    };
    let mut t = LineageTab::new(target);
    t.database = v.get("database").and_then(Value::as_str).map(str::to_owned);
    metrics::restore(s, id, v);
    s.lineage.tabs.insert(id, t);
    true
}

fn close(s: &mut AppState, id: TabId) -> CloseVerdict {
    s.lineage.tabs.remove(&id);
    if matches!(&s.shell.selection, Selection::Item { feature, id: sel } if *feature == KIND && *sel == id.key())
    {
        s.shell.selection = Selection::None;
    }
    CloseVerdict::Close
}

fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    s.lineage.now = now;
    if !s.lineage.waker_set
        && let Some(w) = s.services.waker()
    {
        s.lineage.fetch.set_waker(w);
        s.lineage.waker_set = true;
    }
    let mut changed = false;
    if let Some(l) = s.lineage.fetch.take() {
        land(s, l);
        changed = true;
    }
    let gone: Vec<TabId> = s
        .lineage
        .tabs
        .keys()
        .copied()
        .filter(|id| !s.shell.tabs.contains(*id))
        .collect();
    for id in gone {
        s.lineage.tabs.remove(&id);
        changed = true;
    }
    let act = active(s);
    if act != s.lineage.last_active {
        s.lineage.last_active = act;
        if let Some(id) = act
            && let Some(t) = s.lineage.tabs.get(&id).map(|t| t.target.clone())
        {
            ensure(s, &t, false);
            changed = true;
        }
    }
    if let Some(id) = act {
        changed |= sync_tab(s, id);
        if let Some(t) = s.lineage.tabs.get(&id).map(|t| t.target.clone())
            && s.lineage
                .cache
                .get(&t)
                .is_some_and(|c| c.stale && !c.loading)
        {
            ensure(s, &t, false);
            changed = true;
        }
    }
    if s.lineage.fetch.is_pending() && !s.lineage.waker_set {
        // No waker (tests without Services): look again soon while a fetch runs.
        tx.wake_after(Duration::from_millis(16));
    }
    changed
}

fn on_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(id) = active(s) else {
        return false;
    };
    let m = ev.mods;
    if ev.is_command('=') || ev.is_command('+') {
        return canvas::step_zoom(s, id, 1.25);
    }
    if ev.is_command('-') {
        return canvas::step_zoom(s, id, 1.0 / 1.25);
    }
    if m.cmd || m.ctrl || m.alt {
        return false;
    }
    match &ev.key {
        Key::Text(t) if t == "/" => {
            view::open_search(s, id);
            true
        }
        Key::Escape => escape(s, id),
        Key::Left | Key::Right | Key::Up | Key::Down => {
            view::step_selection(s, id, &ev.key, tx);
            s.lineage
                .tabs
                .get(&id)
                .is_some_and(|t| t.selected.is_some())
        }
        _ => false,
    }
}

/// Escape: close the search (restoring the selection's dimming), else the diagnostics list,
/// else clear the selection.
pub fn escape(s: &mut AppState, id: TabId) -> bool {
    let Some(tab) = s.lineage.tabs.get_mut(&id) else {
        return false;
    };
    if tab.search.is_some() {
        tab.search = None;
        relight(tab);
        return true;
    }
    if tab.diagnostics_open {
        tab.diagnostics_open = false;
        return true;
    }
    if tab.selected.is_some() || tab.selected_edge.is_some() {
        select(s, id, None);
        return true;
    }
    false
}
