//! The inspector for a selected lineage node (WB-035 "UI"): kind, qualified name, engine, rows,
//! bytes, modified, state and exception; the DDL (mono, ClickHouse-highlighted); upstream and
//! downstream neighbours (press to select); its edges with kinds (press to light one); actions
//! (Open table, Query this, Copy name); and, as the shell's Commands section, where the facts came
//! from: the `system.tables` query, or `clickhousectl cloud clickpipe get` for a pipe.

use rune::{El, col, rich, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize};
use wb_core::TargetId;
use wb_lineage::{Node, NodeId, NodeKind, NodeState};

use super::{KIND, LineageTab, Shown, cards, source, view};
use crate::feature::{Inspector, Selection, ViewCtx};
use crate::shell::TabId;
use crate::state::AppState;

/// The tab a lineage selection names.
fn tab_of<'a>(s: &'a AppState, sel: &Selection) -> Option<(TabId, &'a LineageTab)> {
    let Selection::Item { feature, id } = sel else {
        return None;
    };
    if *feature != KIND {
        return None;
    }
    s.lineage
        .tabs
        .iter()
        .find(|(t, _)| t.key() == *id)
        .map(|(t, tab)| (*t, tab))
}

pub fn inspector(s: &AppState, sel: &Selection, vcx: &mut ViewCtx<'_>) -> Option<Inspector> {
    let (id, tab) = tab_of(s, sel)?;
    let sh = tab.shown.as_ref()?;
    let node = sh.graph.node(tab.selected.as_ref()?)?;
    let commands = vec![source_command(&tab.target, node)];
    Some(Inspector {
        title: node.name.clone(),
        body: body(s, id, tab, sh, node, vcx),
        commands,
    })
}

/// An edge kind as words (`writes to`, not `WritesTo`; FU-10).
pub fn edge_word(kind: wb_lineage::EdgeKind) -> &'static str {
    use wb_lineage::EdgeKind as E;
    match kind {
        E::Triggers => "triggers",
        E::WritesTo => "writes to",
        E::Reads => "reads",
        E::Lookup => "looks up",
        E::LoadsFrom => "loads from",
        E::DependsOn => "depends on",
        E::Consumes => "consumes",
        E::Ingests => "ingests",
        E::Routes => "routes to",
        E::Flushes => "flushes to",
        E::Unions => "unions",
        E::Replicates => "replicates",
        E::InnerStorage => "stores in",
    }
}

/// Where the node's facts came from.
fn source_command(target: &TargetId, node: &Node) -> String {
    match (node.kind, target) {
        (NodeKind::ClickPipe, TargetId::CloudService { id, .. }) => format!(
            "clickhousectl cloud clickpipe get {id} {} --json",
            node.id.as_str().trim_start_matches("p:")
        ),
        _ => source::tables_sql(false),
    }
}

fn state_text(n: &Node) -> (String, Option<String>) {
    match &n.state {
        NodeState::Ok => ("ok".into(), None),
        NodeState::Loading => ("loading".into(), None),
        NodeState::Paused => (cards::paused_word(n), None),
        NodeState::Unknown => ("unknown".into(), None),
        NodeState::Failed { message } => (
            cards::badge(n).map_or("failed", |b| b.0).into(),
            Some(message.clone()),
        ),
    }
}

fn qualified(n: &Node) -> String {
    match &n.database {
        Some(db) => format!("{db}.{}", n.name),
        None => n.id.to_string(),
    }
}

fn body(s: &AppState, id: TabId, tab: &LineageTab, sh: &Shown, n: &Node, vcx: &ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let label = |t: &str| text(t.to_owned()).font(k.ty.small).color(k.c.text_faint);
    let value = |t: String| text(t).font(k.ty.ui).color(k.c.text_base).wrap().w_full();
    let field = |name: &str, v: El| col().w_full().gap(2.0).child(label(name)).child(v);
    let section = |key: &'static str, name: &str| {
        col().key(key).w_full().gap(4.0).child(
            text(name.to_owned())
                .font(k.ty.text_xsmall_medium)
                .color(k.c.text_muted),
        )
    };

    let mut summary = col()
        .key("inspector/lineage/summary")
        .w_full()
        .gap(10.0)
        .child(field(
            "Kind",
            row()
                .gap(6.0)
                .center_y()
                .child(
                    text(cards::glyph(n.kind))
                        .font(k.ty.ui)
                        .color(cards::tint(th, n.kind)),
                )
                .child(value(cards::subtitle(n))),
        ))
        .child(field("Name", value(qualified(n)).selectable(true)));
    if let Some(e) = &n.engine {
        summary = summary.child(field("Engine", value(e.clone())));
    }
    let stats = &n.stats;
    if stats.rows.is_some() || stats.bytes.is_some() {
        let rows = stats
            .rows
            .map_or_else(|| "—".into(), |r| format!("{r} rows"));
        let bytes = stats.bytes.map_or_else(|| "—".into(), cards::bytes);
        summary = summary.child(field("Size", value(format!("{rows} · {bytes}"))));
    }
    if let Some(m) = &stats.modified {
        summary = summary.child(field("Modified", value(m.clone())));
    }
    let (state, exception) = state_text(n);
    let state_color = if exception.is_some() || n.kind == NodeKind::Missing {
        k.c.danger.fg
    } else {
        k.c.text_base
    };
    summary = summary.child(field(
        "State",
        text(if n.kind == NodeKind::Missing {
            "missing: referenced but not in system.tables".to_owned()
        } else {
            state
        })
        .font(k.ty.ui)
        .color(state_color)
        .wrap()
        .w_full(),
    ));
    if let Some(e) = exception {
        summary = summary.child(
            text(e)
                .key("inspector/lineage/exception")
                .font(k.ty.mono)
                .color(k.c.danger.fg)
                .wrap()
                .selectable(true)
                .w_full(),
        );
    }
    for (name, v) in &n.detail {
        if matches!(
            *name,
            "schedule" | "cluster" | "pattern" | "next_refresh" | "last_success"
        ) {
            summary = summary.child(field(&name.replace('_', " "), value(v.clone())));
        }
    }

    let mut out = col()
        .key("lineage/inspector")
        .w_full()
        .gap(16.0)
        .child(summary);

    if let Some(ddl) = s.lineage.data(&tab.target).and_then(|d| view::ddl(d, n)) {
        out = out.child(
            // The box is a column around the text so its height includes every wrapped line.
            section("inspector/lineage/ddl", "DDL").child(
                col()
                    .key("inspector/lineage/ddl/box")
                    .w_full()
                    .padding(8.0)
                    .radius(k.radius.sm)
                    .fill(k.c.layer_01)
                    .child(
                        rich(
                            ddl.clone(),
                            crate::features::query::highlight::spans(&ddl, k),
                        )
                        .key("inspector/lineage/ddl/text")
                        .font(k.ty.mono)
                        .color(k.c.text_base)
                        .wrap()
                        .selectable(true)
                        .w_full(),
                    ),
            ),
        );
    }

    let neighbour = |key: String, nid: &NodeId| {
        let name = sh
            .graph
            .node(nid)
            .map_or_else(|| nid.to_string(), qualified);
        let glyph = sh.graph.node(nid).map_or("?", |x| cards::glyph(x.kind));
        let target = nid.clone();
        row()
            .key(key)
            .role("button")
            .label(name.clone())
            .w_full()
            .gap(6.0)
            .py(3.0)
            .center_y()
            .child(text(glyph).font(k.ty.small).color(k.c.text_muted).w(14.0))
            .child(
                text(name)
                    .font(k.ty.small)
                    .color(k.c.text_base)
                    .truncate_middle()
                    .grow(1.0)
                    .shrink(),
            )
            .on_press(move |s: &mut AppState| view::focus_node(s, id, &target))
    };
    let mut up: Vec<&NodeId> = sh
        .graph
        .edges
        .iter()
        .filter(|e| e.to == n.id)
        .map(|e| &e.from)
        .collect();
    let mut down: Vec<&NodeId> = sh
        .graph
        .edges
        .iter()
        .filter(|e| e.from == n.id)
        .map(|e| &e.to)
        .collect();
    up.sort();
    up.dedup();
    down.sort();
    down.dedup();
    let list = |key: &'static str, name: &str, ids: &[&NodeId], part: &str| {
        let mut c = section(key, name);
        if ids.is_empty() {
            c = c.child(text("none").font(k.ty.small).color(k.c.text_faint));
        }
        for (i, nid) in ids.iter().enumerate() {
            c = c.child(neighbour(format!("inspector/lineage/{part}/{i}"), nid));
        }
        c
    };
    out = out
        .child(list("inspector/lineage/upstream", "Upstream", &up, "up"))
        .child(list(
            "inspector/lineage/downstream",
            "Downstream",
            &down,
            "down",
        ));

    let mut edges = section("inspector/lineage/edges", "Edges");
    for (i, e) in sh.graph.edges_of(&n.id).into_iter().enumerate() {
        let lit = tab.selected_edge.as_ref() == Some(&e.id);
        let other = if e.from == n.id { &e.to } else { &e.from };
        let arrow = if e.from == n.id { "→" } else { "←" };
        let other = sh
            .graph
            .node(other)
            .map_or_else(|| other.to_string(), qualified);
        let eid = e.id.clone();
        let mut r = row()
            .key(format!("inspector/lineage/edge/{i}"))
            .role("button")
            .label(format!("{} {arrow} {other}", edge_word(e.kind)))
            .w_full()
            .gap(6.0)
            .py(3.0)
            // No left inset: the rows line up with Upstream and Downstream above (FU-05).
            .pr(4.0)
            .radius(k.radius.sm)
            .center_y()
            .child(
                text(edge_word(e.kind))
                    .font(k.ty.text_xsmall_medium)
                    .color(k.c.text_muted)
                    .w(72.0),
            )
            .child(text(arrow).font(k.ty.small).color(k.c.text_faint))
            .child(
                text(other)
                    .font(k.ty.small)
                    .color(k.c.text_base)
                    .truncate_middle()
                    .grow(1.0)
                    .shrink(),
            )
            .on_press(move |s: &mut AppState| super::select_edge(s, id, eid.clone()));
        if lit {
            r = r.fill(k.c.layer_03);
        }
        edges = edges.child(r);
    }
    out = out.child(edges);

    let small = |l: &str| {
        Button::new(l.to_owned())
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Small)
    };
    let nid = n.id.clone();
    let target = tab.target.clone();
    let db = n.database.clone();
    let q = n.database.as_ref().map(|d| {
        format!(
            "SELECT *\nFROM `{}`.`{}`\nLIMIT 100",
            d.replace('`', "``"),
            n.name.replace('`', "``")
        )
    });
    let copy = qualified(n);
    let mut actions = row()
        .key("inspector/lineage/actions")
        .w_full()
        .gap(6.0)
        .child(
            small("Open table")
                .disabled(n.database.is_none() || n.kind == NodeKind::Missing)
                .on_press(move |s: &mut AppState| view::open_object(s, id, &nid))
                .build(k)
                .key("inspector/lineage/open"),
        );
    if let Some(q) = q.filter(|_| n.kind != NodeKind::Missing) {
        actions = actions.child(
            small("Query this")
                .on_press(move |s: &mut AppState| {
                    view::query_tab(s, target.clone(), db.clone(), &q)
                })
                .build(k)
                .key("inspector/lineage/query"),
        );
    }
    actions = actions.child(
        small("Copy name")
            .on_press_tx(move |_: &mut AppState, tx| tx.copy(copy.clone()))
            .build(k)
            .key("inspector/lineage/copy"),
    );
    out.child(actions)
}
