//! The Lineage tab's view (WB-035 "UI"): the toolbar (title, database chips, warnings,
//! diagnostics, ⟳, fit), then the canvas, or the loading, empty or error state. Also the filter
//! derivation, `/` search and keyboard stepping between neighbours.

use std::collections::BTreeSet;
use std::sync::Arc;

use rune::{Cx, El, Icon, Key, Tx, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, Card, Collapsible, ControlSize, IconButton, IconButtonVariant, Spinner,
    TextInput,
};
use wb_lineage::{Diagnostic, Graph, LayoutOptions, NodeId, NodeKind, NodeState, layout};

use super::canvas::{self, HEADER, PAD};
use super::{Cached, Data, LineageTab, Search, Shown, cards, metrics_view as mv, relight};
use crate::feature::ViewCtx;
use crate::shell::{self as shell_mod, TabId};
use crate::state::AppState;
use crate::theme::{StatusHue, Theme};

static REFRESH_ICON: Icon = Icon {
    name: "wb-lineage-refresh",
    view: 16.0,
    body: r#"<path d="M13 8a5 5 0 1 1-1.5-3.6" stroke="currentColor" stroke-width="1.5" fill="none" stroke-linecap="round"/><path d="M13 2.5v3h-3" stroke="currentColor" stroke-width="1.5" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

static FIT_ICON: Icon = Icon {
    name: "wb-lineage-fit",
    view: 16.0,
    body: r#"<path d="M2.5 6V2.5H6M10 2.5h3.5V6M13.5 10v3.5H10M6 13.5H2.5V10" stroke="currentColor" stroke-width="1.5" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// The graph after the database filter: the filter's nodes plus one hop of out-of-filter
/// neighbours as context, taken from the full graph (a filtered `extract` would turn those
/// neighbours into `Missing` nodes).
pub fn derive(d: &Data, db: Option<&str>) -> Shown {
    let (graph, lay, context) = match db {
        None => (d.graph.clone(), d.layout.clone(), BTreeSet::new()),
        Some(db) => {
            let g = &d.graph;
            let inside: BTreeSet<&NodeId> = g
                .nodes
                .iter()
                .filter(|n| n.database.as_deref() == Some(db))
                .map(|n| &n.id)
                .collect();
            let mut context = BTreeSet::new();
            for e in &g.edges {
                match (inside.contains(&e.from), inside.contains(&e.to)) {
                    (true, false) => {
                        context.insert(e.to.clone());
                    }
                    (false, true) => {
                        context.insert(e.from.clone());
                    }
                    _ => {}
                }
            }
            let keep = |id: &NodeId| inside.contains(id) || context.contains(id);
            let sub = Graph {
                nodes: g.nodes.iter().filter(|n| keep(&n.id)).cloned().collect(),
                edges: g
                    .edges
                    .iter()
                    .filter(|e| {
                        keep(&e.from)
                            && keep(&e.to)
                            && (inside.contains(&e.from) || inside.contains(&e.to))
                    })
                    .cloned()
                    .collect(),
                diagnostics: g.diagnostics.clone(),
            };
            let lay = layout(&sub, &cards::size, &LayoutOptions::default());
            (Arc::new(sub), Arc::new(lay), context)
        }
    };
    let [bx, by, bw, bh] = lay.bounds;
    let (bx, by, bw, bh) = if lay.nodes.is_empty() {
        (0.0, 0.0, 0.0, 0.0)
    } else {
        (bx, by, bw, bh)
    };
    Shown {
        offset: [PAD - bx, PAD + HEADER - by],
        size: [bw + 2.0 * PAD, bh + 2.0 * PAD + HEADER],
        graph,
        layout: lay,
        context,
        generation: d.generation,
        database: db.map(str::to_owned),
    }
}

/// Nodes whose name holds `q` (case-insensitive), left to right then top to bottom.
pub fn matches(sh: Option<&Shown>, q: &str) -> Vec<NodeId> {
    let q = q.trim().to_lowercase();
    let Some(sh) = sh else { return Vec::new() };
    if q.is_empty() {
        return Vec::new();
    }
    let mut hits: Vec<(f32, f32, NodeId)> = sh
        .graph
        .nodes
        .iter()
        .zip(&sh.layout.nodes)
        .filter(|(n, _)| n.name.to_lowercase().contains(&q))
        .map(|(n, b)| (b.rect[0], b.rect[1], n.id.clone()))
        .collect();
    hits.sort_by(|a, b| {
        a.0.total_cmp(&b.0)
            .then(a.1.total_cmp(&b.1))
            .then(a.2.cmp(&b.2))
    });
    hits.into_iter().map(|h| h.2).collect()
}

/// `/`: open (or focus) the search field.
pub fn open_search(s: &mut AppState, id: TabId) {
    let Some(tab) = s.lineage.tabs.get_mut(&id) else {
        return;
    };
    let search = tab.search.get_or_insert_with(Search::default);
    search.edit.focused = true;
    relight(tab);
}

fn search_changed(s: &mut AppState, id: TabId) {
    let Some(tab) = s.lineage.tabs.get_mut(&id) else {
        return;
    };
    let shown = tab.shown.clone();
    if let Some(search) = &mut tab.search {
        search.matches = matches(shown.as_deref(), &search.edit.text);
        search.at = None;
    }
    relight(tab);
}

/// Enter / Shift-Enter in the search: centre the next / previous match.
pub fn step_match(s: &mut AppState, id: TabId, back: bool) {
    let Some(tab) = s.lineage.tabs.get_mut(&id) else {
        return;
    };
    let Some(sh) = tab.shown.clone() else { return };
    let Some(search) = &mut tab.search else {
        return;
    };
    let n = search.matches.len();
    if n == 0 {
        return;
    }
    let at = match (search.at, back) {
        (None, false) => 0,
        (None, true) => n - 1,
        (Some(i), false) => (i + 1) % n,
        (Some(i), true) => (i + n - 1) % n,
    };
    search.at = Some(at);
    let target = search.matches[at].clone();
    centre_node(tab, &sh, &target);
}

fn centre_node(tab: &mut LineageTab, sh: &Shown, node: &NodeId) {
    if let Some(b) = sh.layout.node(node) {
        let r = canvas::world_rect(sh, b.rect);
        canvas::centre_on(tab, [r[0] + r[2] / 2.0, r[1] + r[3] / 2.0]);
    }
}

/// Select `node` and centre it (diagnostics items, keyboard steps off screen).
pub fn focus_node(s: &mut AppState, id: TabId, node: &NodeId) {
    super::select(s, id, Some(node.clone()));
    if let Some(tab) = s.lineage.tabs.get_mut(&id)
        && let Some(sh) = tab.shown.clone()
    {
        centre_node(tab, &sh, node);
    }
}

/// ← / →: the first upstream / downstream neighbour (id order); ↑ / ↓: the neighbour above or
/// below in the same rank.
pub fn step_selection(s: &mut AppState, id: TabId, key: &Key, _tx: &mut Tx) {
    let Some(tab) = s.lineage.tabs.get(&id) else {
        return;
    };
    let (Some(sel), Some(sh)) = (tab.selected.clone(), tab.shown.clone()) else {
        return;
    };
    let g = &sh.graph;
    let next = match key {
        Key::Left => g
            .edges
            .iter()
            .filter(|e| e.to == sel && e.from != sel)
            .map(|e| e.from.clone())
            .min(),
        Key::Right => g
            .edges
            .iter()
            .filter(|e| e.from == sel && e.to != sel)
            .map(|e| e.to.clone())
            .min(),
        Key::Up | Key::Down => {
            let Some(me) = sh.layout.node(&sel) else {
                return;
            };
            let mut same: Vec<_> = sh
                .layout
                .nodes
                .iter()
                .filter(|b| b.rank == me.rank)
                .map(|b| (b.rect[1], b.id.clone()))
                .collect();
            same.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            let i = same.iter().position(|(_, n)| *n == sel).unwrap_or(0);
            let j = if *key == Key::Up {
                i.checked_sub(1)
            } else {
                Some(i + 1).filter(|j| *j < same.len())
            };
            j.map(|j| same[j].1.clone())
        }
        _ => None,
    };
    if let Some(n) = next {
        let visible = tab.viewport.is_some_and(|[vw, vh]| {
            sh.layout.node(&n).is_some_and(|b| {
                let r = canvas::world_rect(&sh, b.rect);
                let (z, p) = (tab.cam.zoom, tab.cam.pan);
                let (x, y) = (r[0] * z + p[0], r[1] * z + p[1]);
                x >= 0.0 && y >= 0.0 && x + r[2] * z <= vw && y + r[3] * z <= vh
            })
        });
        if visible {
            super::select(s, id, Some(n));
        } else {
            focus_node(s, id, &n);
        }
    }
}

/// Whether the object holds rows worth browsing (else its DDL opens).
fn has_data(k: NodeKind) -> bool {
    matches!(
        k,
        NodeKind::Table
            | NodeKind::Distributed
            | NodeKind::Merge
            | NodeKind::Buffer
            | NodeKind::View
            | NodeKind::Dictionary
            | NodeKind::ExternalTable
    )
}

fn quote(ident: &str) -> String {
    format!("`{}`", ident.replace('`', "``"))
}

/// The object's `create_table_query`, from the fetched rows.
pub fn ddl(d: &Data, node: &wb_lineage::Node) -> Option<String> {
    let db = node.database.as_deref()?;
    d.inputs
        .tables
        .iter()
        .find(|t| t.database == db && t.name == node.name)
        .map(|t| t.create_table_query.clone())
        .filter(|q| !q.is_empty())
}

/// Double press / "Open table": the table page (WB-033) for objects with data, which until it
/// lands is a query tab browsing it; the DDL in a query tab otherwise.
pub fn open_object(s: &mut AppState, id: TabId, node: &NodeId) {
    let Some(tab) = s.lineage.tabs.get(&id) else {
        return;
    };
    let target = tab.target.clone();
    let Some(d) = s.lineage.data(&target).cloned() else {
        return;
    };
    let Some(n) = d.graph.node(node).cloned() else {
        return;
    };
    let sql = match (&n.database, has_data(n.kind)) {
        (Some(db), true) => format!("SELECT *\nFROM {}.{}\nLIMIT 100", quote(db), quote(&n.name)),
        _ => match ddl(&d, &n) {
            Some(q) => q,
            None => return,
        },
    };
    query_tab(s, target, n.database.clone(), &sql);
}

/// "Query this": a query tab on the target with `SELECT … LIMIT 100` (or the DDL).
pub fn query_tab(s: &mut AppState, target: wb_core::TargetId, db: Option<String>, sql: &str) {
    let qid = crate::features::query::new_tab(s);
    let t = s.query.tab_mut(qid);
    t.target = Some(target);
    t.database = db;
    t.set_text(sql);
    s.shell.generation += 1;
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// One diagnostics list item: its text and the node it focuses.
pub struct DiagItem {
    pub text: String,
    pub node: Option<NodeId>,
}

/// The toolbar chip's summary and the list it opens, from the full graph.
pub fn diagnostics(g: &Graph) -> (String, Vec<DiagItem>) {
    let mut items = Vec::new();
    let (mut missing, mut cycles, mut unparsed, mut hidden, mut other) = (0, 0, 0, 0, 0);
    for d in &g.diagnostics {
        let (text, node) = match d {
            Diagnostic::MissingReference { to, .. } => {
                missing += 1;
                (format!("missing: {to}"), Some(to.clone()))
            }
            Diagnostic::Cycle(members) => {
                cycles += 1;
                let names: Vec<&str> = members.iter().map(NodeId::as_str).collect();
                (
                    format!("cycle: {}", names.join(" → ")),
                    members.first().cloned(),
                )
            }
            Diagnostic::UnparsedSelect(n) => {
                unparsed += 1;
                (format!("select not parsed: {n}"), Some(n.clone()))
            }
            Diagnostic::HiddenTemporary(k) => {
                hidden += *k;
                (
                    plural(
                        *k,
                        "refresh scratch table hidden",
                        "refresh scratch tables hidden",
                    ),
                    None,
                )
            }
            Diagnostic::UnknownEngine { node, engine } => {
                other += 1;
                (
                    format!("unknown engine {engine}: {node}"),
                    Some(node.clone()),
                )
            }
            Diagnostic::InvalidPattern(n) => {
                other += 1;
                (format!("invalid Merge pattern: {n}"), Some(n.clone()))
            }
            Diagnostic::DictionarySourceUnknown(n) => {
                other += 1;
                (format!("dictionary source unknown: {n}"), Some(n.clone()))
            }
        };
        items.push(DiagItem { text, node });
    }
    let mut failed = 0;
    for n in &g.nodes {
        if let NodeState::Failed { message } = &n.state {
            failed += 1;
            let first = message.lines().next().unwrap_or_default();
            items.push(DiagItem {
                text: format!("failed: {} · {first}", n.id),
                node: Some(n.id.clone()),
            });
        }
    }
    let mut parts = Vec::new();
    if missing > 0 {
        parts.push(format!("{missing} missing"));
    }
    if failed > 0 {
        parts.push(format!("{failed} failed"));
    }
    if cycles > 0 {
        parts.push(plural(cycles, "cycle", "cycles"));
    }
    if unparsed > 0 {
        parts.push(plural(unparsed, "select not parsed", "selects not parsed"));
    }
    if hidden > 0 {
        parts.push(format!("{hidden} hidden"));
    }
    if other > 0 {
        parts.push(plural(other, "other", "others"));
    }
    (parts.join(" · "), items)
}

fn chip(th: &Theme, key: String, label: String, on: bool) -> El {
    let k = th.kit;
    let mut c = row()
        .key(key)
        .role("radio")
        .label(label.clone())
        .h(24.0)
        .px(9.0)
        .radius(k.radius.sm)
        .center()
        .child(
            text(label)
                .font(k.ty.small_medium)
                .color(if on { k.c.text_strong } else { k.c.text_muted })
                .a11y_hidden(),
        );
    if on {
        c = c.fill(k.c.layer_03).border(1.0, k.c.border_strong);
    } else {
        c = c.border(1.0, k.c.border_muted);
    }
    c
}

fn toolbar(s: &AppState, id: TabId, tab: &LineageTab, cache: Option<&Cached>, th: &Theme) -> El {
    let k = th.kit;
    let mut bar = row()
        .key("lineage/toolbar")
        .w_full()
        .h(40.0)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .child(
            text(format!("Lineage · {}", super::target_name(s, &tab.target)))
                .font(k.ty.ui_medium)
                .color(k.c.text_strong)
                .pr(8.0),
        );
    let data = cache.and_then(|c| c.data.as_ref());
    if let Some(d) = data {
        let mut dbs: std::collections::BTreeMap<&str, usize> = Default::default();
        for n in &d.graph.nodes {
            if let Some(db) = n.database.as_deref() {
                *dbs.entry(db).or_default() += 1;
            }
        }
        let mut chips = row()
            .key("lineage/databases")
            .role("radiogroup")
            .label("Database")
            .gap(4.0)
            .center_y()
            .child(
                chip(
                    th,
                    "lineage/db/all".into(),
                    format!("All {}", d.graph.nodes.len()),
                    tab.database.is_none(),
                )
                .on_press(move |s: &mut AppState| super::filter(s, id, None)),
            );
        for (db, n) in dbs {
            let name = db.to_owned();
            chips = chips.child(
                chip(
                    th,
                    format!("lineage/db/{}", cards::key_part(db)),
                    format!("{db} {n}"),
                    tab.database.as_deref() == Some(db),
                )
                .on_press(move |s: &mut AppState| super::filter(s, id, Some(name.clone()))),
            );
        }
        // Many databases: the chips scroll sideways in a viewport that gives way, so every
        // database stays reachable and ⟳ and fit stay on screen.
        bar = bar.child(
            el().key("lineage/databases/scroll")
                .scroll_x()
                .scroll_edge_fade(48.0)
                .shrink()
                .min_w(0.0)
                .child(chips),
        );
    }
    bar = bar.child(el().grow(1.0));
    if let Some(d) = data {
        for (i, w) in d.warnings.iter().enumerate() {
            bar = bar.child(
                row()
                    .key(format!("lineage/warning/{i}"))
                    .role("status")
                    .label(w.chip())
                    .h(24.0)
                    .px(8.0)
                    .radius(k.radius.sm)
                    .center()
                    .fill(k.c.warning.bg)
                    .border(1.0, k.c.warning.border)
                    .child(
                        text(w.chip())
                            .font(k.ty.small_medium)
                            .color(k.c.warning.fg)
                            .a11y_hidden(),
                    ),
            );
        }
        let (summary, _) = diagnostics(&d.graph);
        if !summary.is_empty() {
            let open = tab.diagnostics_open;
            bar = bar.child(
                row()
                    .key("lineage/diagnostics")
                    .role("button")
                    .label(format!("Diagnostics: {summary}"))
                    .h(24.0)
                    .px(8.0)
                    .gap(6.0)
                    .radius(k.radius.sm)
                    .center()
                    .fill(if open { k.c.layer_03 } else { k.c.layer_01 })
                    .border(1.0, k.c.border_muted)
                    // Muted, not amber: amber is for transitions only (FU-10).
                    .child(text("⚠").font(k.ty.small).color(k.c.text_muted))
                    .child(text(summary).font(k.ty.small).color(k.c.text_base))
                    .on_press(move |s: &mut AppState| {
                        if let Some(t) = s.lineage.tabs.get_mut(&id) {
                            t.diagnostics_open = !t.diagnostics_open;
                        }
                    }),
            );
        }
    }
    let loading = cache.is_some_and(|c| c.loading);
    let refresh = if loading {
        el().key("lineage/refresh")
            .role("progressbar")
            .label("Refreshing")
            .size(28.0, 28.0)
            .center()
            .child(
                Spinner::new()
                    .size(14.0)
                    .color(th.t.status(StatusHue::Transition))
                    .build(k)
                    .a11y_hidden(),
            )
    } else {
        IconButton::new(&REFRESH_ICON)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .label("Refresh lineage")
            .help("Refresh lineage")
            .shortcut("⌘R")
            .on_press(move |s: &mut AppState| super::refresh(s, id))
            .build(k)
            .key("lineage/refresh")
    };
    bar.child(refresh).child(
        IconButton::new(&FIT_ICON)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .label("Fit to view")
            .help("Fit to view")
            .shortcut("⌘0")
            .disabled(tab.shown.is_none())
            .on_press(move |s: &mut AppState| {
                if let Some(t) = s.lineage.tabs.get_mut(&id) {
                    canvas::fit(t);
                }
            })
            .build(k)
            .key("lineage/fit"),
    )
}

fn search_box(id: TabId, tab: &LineageTab, th: &Theme) -> Option<El> {
    let k = th.kit;
    let search = tab.search.as_ref()?;
    let count = if search.edit.text.trim().is_empty() {
        String::new()
    } else {
        match search.at {
            Some(i) => format!("{} of {}", i + 1, search.matches.len()),
            None => plural(search.matches.len(), "match", "matches"),
        }
    };
    let input = TextInput::new(&search.edit)
        .label("Search lineage")
        .placeholder("Find by name")
        .leading_icon(k.glyph.search)
        .width(Some(220.0))
        .on_edit(move |s: &mut AppState| s.lineage.search_edit(id))
        .on_change(move |s: &mut AppState, _| search_changed(s, id))
        .on_key(
            move |s: &mut AppState, ev: &rune::KeyEvent, _tx| match ev.key {
                Key::Enter => {
                    step_match(s, id, ev.mods.shift);
                    true
                }
                Key::Escape => {
                    super::escape(s, id);
                    true
                }
                _ => false,
            },
        )
        .build(k)
        .key("lineage/search");
    Some(
        row()
            .key("lineage/search-box")
            .pin(None, Some(12.0), Some(12.0), None)
            .gap(8.0)
            .padding(6.0)
            .radius(k.radius.md)
            .fill(k.c.layer_02)
            .border(1.0, k.c.border_base)
            .center_y()
            .child(input)
            .child(
                text(count)
                    .key("lineage/search-count")
                    .font(k.ty.small)
                    .color(k.c.text_muted),
            ),
    )
}

fn diagnostics_list(id: TabId, d: &Data, th: &Theme) -> El {
    let k = th.kit;
    let (_, items) = diagnostics(&d.graph);
    let mut list = col()
        .key("lineage/diagnostics-list")
        .role("list")
        .label("Diagnostics")
        .pin(None, Some(12.0), Some(12.0), None)
        .w(360.0)
        .max_h(320.0)
        .padding(6.0)
        .gap(2.0)
        .radius(k.radius.md)
        .fill(k.c.layer_02)
        .border(1.0, k.c.border_base)
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        });
    for (i, it) in items.into_iter().enumerate() {
        let mut r = row()
            .key(format!("lineage/diagnostic/{i}"))
            .role("listitem")
            .w_full()
            .px(8.0)
            .py(5.0)
            .radius(k.radius.sm)
            .child(
                text(it.text)
                    .font(k.ty.small)
                    .color(k.c.text_base)
                    .truncate_middle()
                    .grow(1.0)
                    .shrink(),
            );
        if let Some(n) = it.node {
            r = r.on_press(move |s: &mut AppState| focus_node(s, id, &n));
        }
        list = list.child(r);
    }
    list
}

fn loading(s: &AppState, tab: &LineageTab, th: &Theme) -> El {
    let k = th.kit;
    col()
        .key("lineage/loading")
        .role("progressbar")
        .label("Reading lineage")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .center()
        .gap(10.0)
        .child(
            Spinner::new()
                .size(18.0)
                .color(th.t.status(StatusHue::Transition))
                .build(k)
                .a11y_hidden(),
        )
        .child(
            text(format!(
                "Reading system.tables on {}…",
                super::target_name(s, &tab.target)
            ))
            .font(k.ty.ui)
            .color(k.c.text_muted),
        )
}

fn error(id: TabId, tab: &LineageTab, e: &super::source::LineageError, th: &Theme) -> El {
    let k = th.kit;
    let mut card = Card::new()
        .title("Couldn't read lineage", Some(k.glyph.circle_x))
        .description(e.summary());
    if let Some(details) = e.details() {
        card = card.child(
            Collapsible::new("Details", tab.details_open)
                .child(
                    text(details.to_owned())
                        .key("lineage/error/details")
                        .font(k.ty.mono)
                        .color(k.c.text_muted)
                        .wrap()
                        .selectable(true),
                )
                .on_toggle(move |s: &mut AppState| {
                    if let Some(t) = s.lineage.tabs.get_mut(&id) {
                        t.details_open = !t.details_open;
                    }
                })
                .build(k),
        );
    }
    card = card.child(
        row().pt(4.0).child(
            Button::new("Retry")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut AppState| super::refresh(s, id))
                .build(k)
                .key("lineage/retry"),
        ),
    );
    col()
        .key("lineage/error")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .center()
        .child(el().w(480.0).child(card.accent(k.c.danger.fg).build(k)))
}

pub fn view(s: &AppState, id: TabId, _cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let key = format!("lineage/tab/{}", id.key());
    let Some(tab) = s.lineage.tabs.get(&id) else {
        return col().key(key);
    };
    let cache = s.lineage.cache.get(&tab.target);
    let body = match (&tab.shown, cache) {
        (Some(sh), _) if sh.graph.nodes.is_empty() => shell_mod::empty_state(
            k,
            "lineage/empty",
            "No tables yet",
            shell_mod::empty_detail(
                k,
                &format!(
                    "{} has no tables, views or dictionaries outside the system databases.",
                    super::target_name(s, &tab.target)
                ),
            ),
        ),
        (Some(sh), Some(c)) => {
            let mut stage = col()
                .key("lineage/stage")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(canvas::view(s, id, tab, sh, th));
            if let Some(b) = search_box(id, tab, th) {
                stage = stage.child(b);
            } else if tab.diagnostics_open
                && let Some(d) = &c.data
            {
                stage = stage.child(diagnostics_list(id, d, th));
            }
            stage
        }
        (_, Some(c)) if c.error.is_some() && c.data.is_none() => {
            let e = c.error.as_ref().map_or_else(
                || super::source::LineageError::NotReady(String::new()),
                Clone::clone,
            );
            error(id, tab, &e, th)
        }
        _ => loading(s, tab, th),
    };
    col()
        .key(key)
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(mv::toolbar(s, id, toolbar(s, id, tab, cache, th), vcx))
        .child(el().w_full().h(1.0).fill(k.c.border_muted).a11y_hidden())
        .children(mv::legend(s, id, th))
        .child(body)
}
