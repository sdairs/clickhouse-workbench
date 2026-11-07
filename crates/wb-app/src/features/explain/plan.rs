//! Explain → Plan: the `EXPLAIN PLAN json = 1` tree. A row per plan step (`Node Type` and its
//! `Description`), a `selected / initial granules` badge on MergeTree reads, and under a step
//! its `Expression.Inputs` and action list (`Result Name : Result Type`) as child rows. Opened
//! three levels deep, and down to every table read. When the plan reads MergeTree tables, a line under it sums up the granules
//! each index kept (the Indexes view has the table).

use std::sync::Arc;

use rune::{El, col, text};
use rune_kit::{Tree, TreeItem, TreeModel, TreeRow};
use wb_query::explain::PlanNode;

use crate::feature::ViewCtx;
use crate::state::AppState;

/// The tree's `TreeModel` key (one part: scroll requests read `/` as a path).
pub const TREE_KEY: &str = "explain-plan";
/// Levels open by default.
pub const OPEN_DEPTH: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKind {
    Step,
    /// "Inputs" or "Actions" under a step.
    Group,
    /// One input or action.
    Item,
}

/// One row of the plan tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanRow {
    pub label: String,
    pub kind: RowKind,
    /// `3 / 77 granules` on a MergeTree read.
    pub badge: Option<String>,
}

impl PlanRow {
    pub fn label(&self) -> &str {
        &self.label
    }
}

fn step_label(n: &PlanNode) -> String {
    match &n.description {
        Some(d) if !d.is_empty() => format!("{}  {d}", n.node_type),
        _ => n.node_type.clone(),
    }
}

fn add(m: &mut TreeModel<PlanRow>, parent: Option<&str>, id: String, n: &PlanNode, depth: u32) {
    let badge = n
        .granules()
        .map(|(sel, init)| format!("{sel} / {init} granules"));
    m.insert(
        parent,
        id.clone(),
        PlanRow {
            label: step_label(n),
            kind: RowKind::Step,
            badge,
        },
    );
    let mut group = |name: &str, items: Vec<String>| {
        if items.is_empty() {
            return;
        }
        let gid = format!("{id}.{}", name.to_ascii_lowercase());
        m.insert(
            Some(&id),
            gid.clone(),
            PlanRow {
                label: format!("{name} · {}", items.len()),
                kind: RowKind::Group,
                badge: None,
            },
        );
        for (i, it) in items.into_iter().enumerate() {
            m.insert(
                Some(&gid),
                format!("{gid}{i}"),
                PlanRow {
                    label: it,
                    kind: RowKind::Item,
                    badge: None,
                },
            );
        }
    };
    group(
        "Inputs",
        n.inputs.iter().map(|(a, b)| format!("{a} : {b}")).collect(),
    );
    group("Actions", n.actions.clone());
    for (i, c) in n.children.iter().enumerate() {
        add(m, Some(&id), format!("{id}-{i}"), c, depth + 1);
    }
    // Three levels open, and every step on the way to a table read, so its granules show.
    if depth < OPEN_DEPTH || n.children.iter().any(reads_below) {
        m.set_expanded(&id, true);
    }
}

/// Whether `n` or a step under it reads a table (`ReadFrom…`).
fn reads_below(n: &PlanNode) -> bool {
    n.node_type.starts_with("ReadFrom") || n.children.iter().any(reads_below)
}

/// The plan as a tree model: steps `n<i>-<j>-…`, their groups `….inputs` / `….actions`.
pub fn build(plan: &[PlanNode]) -> TreeModel<PlanRow> {
    let mut m = TreeModel::new().key(TREE_KEY);
    for (i, root) in plan.iter().enumerate() {
        add(&mut m, None, format!("n{i}"), root, 0);
    }
    m
}

fn row_item(n: &PlanRow, _r: &TreeRow<'_>, ink: [rune::Color; 3]) -> TreeItem {
    let mut it = TreeItem::new(n.label.clone());
    it = match n.kind {
        RowKind::Step => it.label_color(ink[0]),
        RowKind::Group => it.label_color(ink[1]),
        RowKind::Item => it.label_color(ink[2]),
    };
    if let Some(b) = &n.badge {
        it = it.badge(b.clone());
    }
    it
}

/// The plan tree, then the index table when the plan has MergeTree reads.
pub fn view(s: &AppState, plan: &Arc<Vec<PlanNode>>, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    // Steps in strong ink: Rune's tree rows have one font, so this stands in for bold (WB-031).
    let ink = [k.c.text_strong, k.c.text_muted, k.c.text_faint];
    let tree = Tree::new(
        |s: &AppState| &super::current(s).plan_tree,
        |s: &mut AppState| &mut super::current_mut(s).plan_tree,
        PlanRow::label,
    )
    .name("Query plan")
    .row(move |n: &PlanRow, r: &TreeRow<'_>| row_item(n, r, ink))
    .build(s, k)
    .grow(1.0)
    .min_h(0.0);
    let mut c = col()
        .key("explain/plan-tree")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(8.0)
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(96.0)
                .radius(k.radius.md)
                .fill(k.c.layer_01)
                .padding(4.0)
                .child(tree),
        );
    let idx = wb_query::explain::indexes(plan);
    if !idx.is_empty() {
        let line = idx
            .iter()
            .map(|i| format!("{} {}/{}", i.kind, i.granules.0, i.granules.1))
            .collect::<Vec<_>>()
            .join(" · ");
        c = c.child(
            text(format!("Granules kept: {line}"))
                .key("explain/plan-indexes")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate()
                .help_when_truncated(line)
                .px(4.0)
                .pb(10.0),
        );
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(t: &str, children: Vec<PlanNode>) -> PlanNode {
        PlanNode {
            node_type: t.into(),
            children,
            ..PlanNode::default()
        }
    }

    #[test]
    fn opens_three_levels_and_groups_inputs() {
        let mut leaf = node("ReadFromMergeTree", vec![]);
        leaf.description = Some("default.t".into());
        let mut root = node(
            "Expression",
            vec![node("A", vec![node("B", vec![node("C", vec![leaf])])])],
        );
        root.inputs = vec![("x".into(), "UInt8".into())];
        root.actions = vec!["x : UInt8".into()];
        let m = build(&[root]);
        assert!(m.is_expanded("n0") && m.is_expanded("n0-0") && m.is_expanded("n0-0-0"));
        assert!(m.is_expanded("n0-0-0-0"), "the way to a table read opens");
        let other = build(&[node(
            "A",
            vec![node(
                "B",
                vec![node("C", vec![node("D", vec![node("E", vec![])])])],
            )],
        )]);
        assert!(
            !other.is_expanded("n0-0-0-0"),
            "depth 3 stays closed without a read"
        );
        assert_eq!(
            m.get("n0.inputs").map(|r| r.label.as_str()),
            Some("Inputs · 1")
        );
        assert_eq!(
            m.get("n0.inputs0").map(|r| r.label.as_str()),
            Some("x : UInt8")
        );
        assert_eq!(
            m.get("n0-0-0-0-0").map(|r| r.label.as_str()),
            Some("ReadFromMergeTree  default.t")
        );
        assert!(!m.is_expanded("n0.inputs"), "groups start closed");
    }
}
