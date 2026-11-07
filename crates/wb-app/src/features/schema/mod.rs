//! `schema`: the schema browser (WB-029). A lazily loaded `rune_kit::Tree` of a target's
//! databases → Tables / Views / Materialized views / Dictionaries → objects → columns, with
//! engine badges and sizes from `system.parts`, in the Query tab's side pane (⌥⌘1, following the
//! tab's target) and, through [`tree_view`], on any page that embeds it (the Service page's
//! Databases tab, WB-017, calls [`follow`]). The non-UI catalog is `wb_query::catalog`.
//!
//! - **Loading**: opening the pane loads the database list; a database or table opened in the
//!   tree (watched through `TreeModel::is_expanded` in `poll`, as Rune's tree has no expand
//!   callback) loads its objects or columns, replacing its `load/…` placeholder ([`load`]).
//! - **Filter** ([`filter`]), **inspector** ([`inspector`]), **ids and rows** ([`tree`]).
//! - **Refresh**: a schema-changing (or `TRUNCATE`) statement that finished well on this target
//!   in a query tab, a changed fingerprint (every 30 s while shown, and on window focus), or the
//!   Refresh button reloads what is loaded, keeping open rows open.
//!
//! Keys: `schema/pane`, `schema/filter`, `schema/tree`, `schema/search-columns`,
//! `schema/refresh`, `schema/show-system`, `schema/state`, `schema/fix`, the inspector's
//! `schema/inspector/…`.

pub mod filter;
pub mod inspector;
pub mod load;
pub mod scenes;
pub mod state;
#[cfg(test)]
mod tests;
pub mod tree;

use rune::{El, Key, KeyEvent, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Checkbox, ControlSize, Tree, TreeItem, TreeRow};
use wb_core::{Engine, TargetId, Visibility};
use wb_query::split::StatementKind;

use crate::action::Action;
use crate::feature::{Feature, Selection, ViewCtx};
use crate::features::query::side_pane::{self, SidePaneSpec};
use crate::features::query::state::{Readiness, RunMode};
use crate::shell::TabId;
use crate::state::AppState;
use crate::theme::StatusHue;

pub use state::SchemaState;
use state::{FINGERPRINT_EVERY, Job};
use tree::{Dot, Node, NodeId, NodeKind, SYSTEM_DBS};
pub use tree::{name_text, qualified, qualified_name};

/// The feature id, the element-key prefix and the side pane id.
pub const ID: &str = "schema";

pub static FEATURE: Feature = Feature {
    id: ID,
    poll: Some(poll),
    inspector: Some(inspector::inspector),
    ..Feature::NONE
};

/// The Query tab's Schema pane (registered in `query/side_panes.rs`).
pub static PANE: SidePaneSpec = SidePaneSpec {
    id: ID,
    title: "Schema",
    view: pane_view,
};

pub static TOGGLE: Action = Action {
    id: "schema.toggle",
    title: "Toggle schema pane",
    section: "Query",
    keywords: &["tables", "databases", "browser", "side pane"],
    shortcut: Some("alt+cmd+1"),
    enabled: has_query_tab,
    run: |s, _| toggle(s),
    ..Action::BASE
};

pub static REFRESH: Action = Action {
    id: "schema.refresh",
    title: "Refresh schema",
    section: "Query",
    keywords: &["reload", "tables"],
    enabled: |s| {
        s.schema
            .current
            .as_ref()
            .map(|_| ())
            .ok_or("no schema is shown")
    },
    run: |s, _| refresh(s),
    ..Action::BASE
};

pub static INSERT_NAME: Action = Action {
    id: "schema.insert_name",
    title: "Insert selected name into the editor",
    section: "Query",
    keywords: &["table", "column", "identifier"],
    enabled: |s| {
        has_query_tab(s)?;
        selected(s)
            .map(|_| ())
            .ok_or("nothing is selected in the schema tree")
    },
    run: |s, _| {
        if let Some(id) = selected(s) {
            insert_name(s, &id);
        }
    },
    ..Action::BASE
};

fn has_query_tab(s: &AppState) -> Result<(), &'static str> {
    crate::features::query::active(s)
        .map(|_| ())
        .ok_or("no query tab is active")
}

/// The tree's cursor row.
fn selected(s: &AppState) -> Option<String> {
    s.schema.model().cursor().map(str::to_owned)
}

/// ⌥⌘1: opens the side pane on Schema, or closes it when Schema shows.
pub fn toggle(s: &mut AppState) {
    let Some(tab) = crate::features::query::active(s) else {
        return;
    };
    if pane_shows_schema(s, tab) {
        s.query.tab_mut(tab).side.pane.toggle();
        s.shell.generation += 1;
    } else {
        side_pane::show(s, tab, ID);
    }
}

/// Whether `tab`'s side pane is open on Schema.
fn pane_shows_schema(s: &AppState, tab: TabId) -> bool {
    let Some(t) = s.query.tabs.get(&tab) else {
        return false;
    };
    if !t.side.pane.is_open() {
        return false;
    }
    let panes = crate::features::query::side_panes::SIDE_PANES;
    let sel = t
        .side
        .selected
        .as_deref()
        .filter(|id| panes.iter().any(|p| p.id == *id))
        .or_else(|| panes.first().map(|p| p.id));
    sel == Some(ID)
}

/// Shows `target`'s tree on a page other than the Query tab (WB-017's Databases tab), while no
/// query tab is active; `None` when that page closes.
#[allow(dead_code, reason = "called by WB-017's Service page")]
pub fn follow(s: &mut AppState, target: Option<TargetId>) {
    s.schema.host = target;
}

/// The target whose tree shows now: the active query tab's (when its pane shows Schema), else
/// the host page's.
fn shown_target(s: &AppState) -> Option<TargetId> {
    if let Some(tab) = crate::features::query::active(s) {
        if !pane_shows_schema(s, tab) {
            return None;
        }
        return s.query.tabs.get(&tab).and_then(|t| t.target.clone());
    }
    s.schema.host.clone()
}

fn pane_view(s: &AppState, tab: TabId, vcx: &mut ViewCtx<'_>) -> El {
    let target = s.query.tabs.get(&tab).and_then(|t| t.target.clone());
    tree_view(s, target.as_ref(), vcx)
        .key("schema/pane")
        .grow(1.0)
        .min_h(0.0)
}

/// The schema browser for `target`: filter, toggles and the tree, or the state that stands in
/// for it (no target, Postgres, not running).
pub fn tree_view(s: &AppState, target: Option<&TargetId>, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let pane = col().w_full().h_full().min_h(0.0).gap(8.0);
    let note = |words: String| {
        text(words)
            .key("schema/state")
            .font(k.ty.small)
            .color(k.c.text_muted)
            .wrap()
            .w_full()
    };
    let Some(target_id) = target else {
        return pane.child(note("Pick a ClickHouse target".into()));
    };
    let Some(target) = s.inventory.store.get(target_id) else {
        return pane.child(note("Pick a ClickHouse target".into()));
    };
    if target.kind == Engine::Postgres {
        return pane.child(note("Pick a ClickHouse target".into()));
    }
    match crate::features::query::run::readiness_of(target) {
        Readiness::Ready { .. } => {}
        Readiness::NotReady(st) => {
            let mut p = pane.child(note(format!(
                "{} is {}: its schema shows once it runs.",
                target.display_name,
                format!("{st:?}").to_lowercase()
            )));
            if let Some(fix) = crate::features::query::target_chip::fix_for(st) {
                let id = target_id.clone();
                p = p.child(
                    Button::new(fix.label())
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Contrast)
                        .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                            if let Some(hook) = s.query.on_fix {
                                hook(s, &id, fix, tx);
                            }
                        })
                        .build(k)
                        .key("schema/fix"),
                );
            }
            return p;
        }
        _ => return pane.child(note("Pick a ClickHouse target".into())),
    }
    let shown = s.schema.current.as_ref() == Some(target_id);
    let header = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(col().grow(1.0).min_w(0.0).child(filter::view(s, k)))
        .child(
            Button::new("Refresh")
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut AppState| refresh(s))
                .build(k)
                .key("schema/refresh"),
        );
    let toggles = row()
        .w_full()
        .gap(12.0)
        .center_y()
        .child(
            Checkbox::new(s.schema.search_columns)
                .label("Search columns too")
                .on_toggle(|s: &mut AppState| {
                    s.schema.search_columns ^= true;
                    s.schema.searched = None;
                    filter::request(s);
                })
                .build(k)
                .key("schema/search-columns"),
        )
        .child(
            Checkbox::new(s.schema.show_system)
                .label("System")
                .on_toggle(|s: &mut AppState| {
                    s.schema.show_system ^= true;
                    for t in s.schema.targets.values_mut() {
                        t.dirty = true;
                    }
                })
                .build(k)
                .key("schema/show-system"),
        );
    let body = if shown {
        tree_el(s, vcx)
    } else {
        note("Loading…".into())
    };
    pane.child(header).child(toggles).child(body)
}

/// Colours a row reads.
#[derive(Clone, Copy)]
struct RowInk {
    faint: rune::Color,
    muted: rune::Color,
    danger: rune::Color,
    dots: [rune::Color; 4],
}

fn tree_el(s: &AppState, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let t = vcx.th.t;
    let ink = RowInk {
        faint: k.c.text_faint,
        muted: k.c.text_muted,
        danger: k.c.danger.fg,
        dots: [
            t.status(StatusHue::Running),
            t.status(StatusHue::Transition),
            t.status(StatusHue::Failed),
            t.status(StatusHue::Stopped),
        ],
    };
    let mono = k.ty.mono;
    let small = k.ty.text_xsmall_medium;
    let kit = k.clone();
    let q = s.schema.query().to_owned();
    let tree = Tree::new(
        |s: &AppState| s.schema.model(),
        |s: &mut AppState| s.schema.model_mut(),
        Node::label,
    )
    .name("Schema")
    .row(move |n: &Node, r: &TreeRow<'_>| row_item(n, r, &q, ink, mono, small, &kit))
    .on_select(|s: &mut AppState, id: &str, _tx: &mut Tx| {
        s.shell.selection = Selection::Item {
            feature: ID,
            id: id.to_owned(),
        };
    })
    .on_open(|s: &mut AppState, id: &str, _tx: &mut Tx| open(s, id))
    .build(s, k)
    .grow(1.0)
    .min_h(0.0);
    col()
        .key("schema/tree-keys")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .on_key(tree_key)
        .child(tree)
}

fn row_item(
    n: &Node,
    r: &TreeRow<'_>,
    q: &str,
    ink: RowInk,
    mono: rune::TextStyle,
    small: rune::TextStyle,
    k: &rune_kit::Kit,
) -> TreeItem {
    let mut it = TreeItem::new(n.label.clone()).highlight(q.to_owned());
    match n.kind {
        NodeKind::Loading => it = it.label_color(ink.faint),
        NodeKind::Group | NodeKind::System => it = it.label_color(ink.muted),
        NodeKind::Failed => {
            let parent = r.id.strip_prefix("load/").unwrap_or_default().to_owned();
            let id = r.id.to_owned();
            it = it
                .label_color(ink.danger)
                .trailing(
                    Button::new("Details")
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Ghost)
                        .on_press(move |s: &mut AppState| show_error(s, &id))
                        .build(k)
                        .key("details"),
                )
                .trailing(
                    Button::new("Retry")
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Ghost)
                        .on_press(move |s: &mut AppState| retry(s, &parent))
                        .build(k)
                        .key("retry"),
                );
        }
        _ => {}
    }
    if let Some(b) = n.badge {
        it = it.badge(b);
    }
    if !n.marker.is_empty() {
        it = it.trailing(
            text(n.marker.clone())
                .key("marker")
                .font(small)
                .color(ink.muted),
        );
    }
    if !n.trailing.is_empty() {
        let key = if n.kind == NodeKind::Column {
            "type"
        } else {
            "size"
        };
        it = it.trailing(
            text(n.trailing.clone())
                .key(key)
                .font(mono)
                .color(ink.faint)
                .max_w(120.0)
                .shrink()
                .truncate(),
        );
    }
    if let Some(d) = n.dot {
        it = it.dot(match d {
            Dot::Loaded => ink.dots[0],
            Dot::Loading => ink.dots[1],
            Dot::Failed => ink.dots[2],
            Dot::NotLoaded => ink.dots[3],
        });
    }
    it
}

/// Return on a leaf: a column inserts its name; a failed placeholder retries.
fn open(s: &mut AppState, id: &str) {
    match NodeId::parse(id) {
        Some(NodeId::Load(parent)) => retry(s, &parent.id()),
        Some(NodeId::Column(..)) => {
            insert_name(s, id);
        }
        _ => {}
    }
}

/// ⌥↩ inserts the cursor row's name; ⌘C copies its qualified name.
fn tree_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(id) = selected(s) else {
        return false;
    };
    if ev.key == Key::Enter && ev.mods.alt && !ev.mods.cmd {
        return insert_name(s, &id);
    }
    if ev.is_command('c')
        && let Some(name) = NodeId::parse(&id).as_ref().and_then(qualified_name)
    {
        tx.copy(name);
        return true;
    }
    false
}

/// Inserts node `id`'s name at the active query tab's caret. True when it did.
pub fn insert_name(s: &mut AppState, id: &str) -> bool {
    let Some(tab) = crate::features::query::active(s) else {
        return false;
    };
    let Some(node) = NodeId::parse(id) else {
        return false;
    };
    let tab_db = s.query.tabs.get(&tab).and_then(|t| t.database.clone());
    let Some(name) = name_text(&node, tab_db.as_deref()) else {
        return false;
    };
    s.query.tab_mut(tab).edit.insert(&name);
    crate::features::query::run::shift_ranges(s, tab);
    s.shell.generation += 1;
    true
}

/// Select top 100: a new query tab on the current target running `SELECT * … LIMIT 100`.
pub fn select_top(s: &mut AppState, db: &str, name: &str, tx: &mut Tx) {
    let Some(target) = s.schema.current.clone() else {
        return;
    };
    let id = crate::features::query::new_tab(s);
    let sql = format!("SELECT * FROM {} LIMIT 100", qualified(db, name));
    let t = s.query.tab_mut(id);
    t.target = Some(target);
    t.set_text(&sql);
    t.edit.set_caret(sql.len());
    crate::features::query::run::start(s, id, RunMode::All, tx);
}

/// The Refresh button: re-reads the database list and everything loaded.
pub fn refresh(s: &mut AppState) {
    if let Some(t) = s.schema.current.clone() {
        reload_loaded(s, &t);
    }
}

/// Re-reads `target`'s database list, its loaded databases and the columns of open tables.
/// Loaded data stays until the new answer replaces it, so open rows stay open.
pub fn reload_loaded(s: &mut AppState, target: &TargetId) {
    let Some(t) = s.schema.targets.get_mut(target) else {
        return;
    };
    t.ddl.clear();
    let dbs = t.catalog.loaded_databases();
    let open = tree::open_ids(&t.tree);
    let mut cols = Vec::new();
    for (db, tb) in t.catalog.loaded_columns() {
        if open.contains(&NodeId::Object(db.clone(), tb.clone()).id()) {
            cols.push((db, tb));
        } else {
            t.catalog.forget_columns(&db, &tb);
            t.dirty = true;
        }
    }
    load::queue(s, target, Job::Databases);
    for db in dbs {
        load::queue(s, target, Job::Objects(db));
    }
    for (db, tb) in cols {
        load::queue(s, target, Job::Columns(db, tb));
    }
}

/// Selects the failed placeholder `id` and opens the inspector on its error (FU-14).
fn show_error(s: &mut AppState, id: &str) {
    s.schema.model_mut().select(id);
    s.shell.selection = Selection::Item {
        feature: ID,
        id: id.to_owned(),
    };
    s.schema.error_details_open = true;
    s.shell.inspector.set_open(true);
}

/// Retry a failed load under `parent` (a database, a table, or the root).
pub(super) fn retry(s: &mut AppState, parent: &str) {
    let Some(target) = s.schema.current.clone() else {
        return;
    };
    let job = match NodeId::parse(parent) {
        Some(NodeId::Database(db)) => Job::Objects(db),
        Some(NodeId::Object(db, tb)) => Job::Columns(db, tb),
        _ => Job::Databases,
    };
    let t = s.schema.target_mut(&target);
    match &job {
        Job::Objects(db) => {
            t.db_marks.remove(db);
        }
        Job::Columns(db, tb) => {
            t.col_marks.remove(&(db.clone(), tb.clone()));
        }
        _ => t.databases_failed = None,
    }
    load::queue(s, &target, job);
}

/// Starts the loads the tree needs: the database list, opened databases and the opened table
/// under the cursor (every open/close happens on the cursor's row).
fn want_loads(s: &mut AppState, target: &TargetId) {
    let show_system = s.schema.show_system;
    let t = s.schema.target_mut(target);
    let mut jobs = Vec::new();
    match t.catalog.databases() {
        None => {
            if t.databases_failed.is_none() {
                jobs.push(Job::Databases);
                jobs.push(Job::Fingerprint);
            }
        }
        Some(dbs) if !t.tree.is_filtering() => {
            for d in dbs {
                if !show_system && SYSTEM_DBS.contains(&d.name.as_str()) {
                    continue;
                }
                let failed = matches!(t.db_marks.get(&d.name), Some(tree::LoadMark::Failed(_)));
                if !failed
                    && !t.db_loaded(&d.name)
                    && t.tree.is_expanded(&NodeId::Database(d.name.clone()).id())
                {
                    jobs.push(Job::Objects(d.name.clone()));
                }
            }
            if let Some(NodeId::Object(db, tb)) = t.tree.cursor().and_then(NodeId::parse)
                && t.tree
                    .is_expanded(&NodeId::Object(db.clone(), tb.clone()).id())
                && t.catalog.columns(&db, &tb).is_none()
                && !matches!(
                    t.col_marks.get(&(db.clone(), tb.clone())),
                    Some(tree::LoadMark::Failed(_))
                )
            {
                jobs.push(Job::Columns(db, tb));
            }
        }
        Some(_) => {}
    }
    // The selected node's DDL, for the inspector.
    if let Selection::Item { feature: ID, id } = &s.shell.selection
        && let Some(node) = NodeId::parse(id)
        && let Some(job) = load::ddl_job(&node, s.schema.target_mut(target))
        && !s.schema.target_mut(target).ddl.contains_key(&node.id())
    {
        jobs.push(job);
    }
    for j in jobs {
        load::queue(s, target, j);
    }
}

/// New finished runs: a schema change (or `TRUNCATE`, for sizes) that went well reloads that
/// target's loaded catalog.
fn read_runs(s: &mut AppState) {
    let seen = s.schema.seen_seq;
    let mut reload = Vec::new();
    for r in s.query.finished.iter().filter(|r| r.seq > seen) {
        if r.ok()
            && (r.kind.changes_schema() || r.kind == StatementKind::Truncate)
            && s.schema.targets.contains_key(&r.target)
            && !reload.contains(&r.target)
        {
            reload.push(r.target.clone());
        }
    }
    if let Some(last) = s.query.finished.back() {
        s.schema.seen_seq = s.schema.seen_seq.max(last.seq);
    }
    for t in reload {
        reload_loaded(s, &t);
    }
}

/// Rebuilds the current tree when its data changed: on the UI thread when small (and always
/// headless, where nothing waits), else on a `Latest` worker. True when the drawn tree changed.
fn rebuild(s: &mut AppState) -> bool {
    let Some(cur) = s.schema.current.clone() else {
        return false;
    };
    let show_system = s.schema.show_system;
    let off_thread = s.services.waker().is_some() && !rune::is_headless();
    let t = s.schema.target_mut(&cur);
    if !t.dirty || t.building.is_some() {
        return false;
    }
    t.dirty = false;
    let input = t.build_input(show_system);
    if off_thread && tree::size_of(&input) > state::BIG_BUILD {
        t.generation += 1;
        t.building = Some(t.generation);
        let build_gen = t.generation;
        s.schema
            .built
            .request((cur, build_gen, input), |(id, build_gen, input)| {
                (id, build_gen, tree::build(&input))
            });
        return false;
    }
    t.tree = tree::build(&input);
    true
}

/// Lands a tree built off the UI thread, keeping rows opened meanwhile.
fn land_built(s: &mut AppState) -> bool {
    let Some((id, build_gen, mut model)) = s.schema.built.take() else {
        return false;
    };
    let Some(t) = s.schema.targets.get_mut(&id) else {
        return false;
    };
    if t.building != Some(build_gen) {
        return false;
    }
    t.building = None;
    let open = if t.tree.is_filtering() {
        t.unfiltered_open.clone()
    } else {
        tree::open_ids(&t.tree)
    };
    for o in &open {
        model.set_expanded(o, true);
    }
    if let Some(sel) = t.tree.selected().next() {
        model.select(sel);
    }
    t.tree = model;
    s.schema.current.as_ref() == Some(&id)
}

fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    s.schema.now = now;
    if !s.schema.waker_set
        && let Some(w) = s.services.waker()
    {
        s.schema.search.set_waker(w.clone());
        s.schema.built.set_waker(w);
        s.schema.waker_set = true;
    }
    let mut changed = load::land_all(s);
    changed |= filter::land(s);
    changed |= land_built(s);
    read_runs(s);
    let shown = shown_target(s).filter(|t| {
        s.inventory.store.get(t).is_some_and(|x| {
            x.kind == Engine::ClickHouse
                && matches!(
                    crate::features::query::run::readiness_of(x),
                    Readiness::Ready { .. }
                )
        })
    });
    let mut force_filter = false;
    if shown != s.schema.current {
        s.schema.current = shown.clone();
        if let Some(t) = &shown {
            s.schema.target_mut(t).dirty = true;
        }
        force_filter = true;
        changed = true;
    }
    let runtime = load::handle(s).is_some();
    if let Some(t) = &shown
        && runtime
    {
        // Window focus checks the fingerprint at once.
        let v = s.inventory.scheduler.visibility();
        if s.schema.visibility != Some(v) {
            if v == Visibility::Focused && s.schema.visibility.is_some() {
                s.schema.target_mut(t).next_fingerprint = now;
            }
            s.schema.visibility = Some(v);
        }
        want_loads(s, t);
        let ts = s.schema.target_mut(t);
        if ts.catalog.databases().is_some() && now >= ts.next_fingerprint {
            ts.next_fingerprint = now + FINGERPRINT_EVERY;
            load::queue(s, t, Job::Fingerprint);
        }
        let next = s.schema.target_mut(t).next_fingerprint;
        tx.wake_after(std::time::Duration::from_secs_f64((next - now).max(0.0)));
    }
    load::pump(s);
    if rebuild(s) {
        changed = true;
        force_filter = true;
    }
    changed |= filter::apply_if_changed(s, force_filter && !s.schema.query().is_empty());
    let busy = s.schema.targets.values().any(|t| t.inflight > 0)
        || s.schema.search.is_pending()
        || s.schema.built.is_pending();
    if busy && s.services.waker().is_none() {
        // No waker (tests): look again next frame while work is in flight.
        tx.wake_after(std::time::Duration::from_millis(16));
    }
    changed
}
