//! Explain → Pipeline: `EXPLAIN PIPELINE` parsed by indentation into a tree. `(Step)` rows are
//! plan steps (strong ink; a tree row has one font, so steps keep their parentheses), the others
//! processors, with `× N` parallelism and `A → B` port counts as badges.

use std::sync::Arc;

use rune::{El, col, row, text};
use rune_kit::{Tree, TreeItem, TreeModel, TreeRow};
use wb_query::explain::PipeNode;

use crate::feature::ViewCtx;
use crate::state::AppState;

pub const TREE_KEY: &str = "explain-pipeline";

/// One row of the pipeline tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PipeRow {
    pub label: String,
    pub is_step: bool,
    pub parallel: Option<u32>,
    pub ports: Option<(u32, u32)>,
}

impl PipeRow {
    pub fn label(&self) -> &str {
        &self.label
    }
}

fn add(m: &mut TreeModel<PipeRow>, parent: Option<&str>, id: String, n: &PipeNode) {
    m.insert(
        parent,
        id.clone(),
        PipeRow {
            label: if n.is_step {
                format!("({})", n.label)
            } else {
                n.label.clone()
            },
            is_step: n.is_step,
            parallel: n.parallel,
            ports: n.ports,
        },
    );
    for (i, c) in n.children.iter().enumerate() {
        add(m, Some(&id), format!("{id}-{i}"), c);
    }
    m.set_expanded(&id, true);
}

/// The pipeline as a tree model, every step open.
pub fn build(p: &[PipeNode]) -> TreeModel<PipeRow> {
    let mut m = TreeModel::new().key(TREE_KEY);
    for (i, n) in p.iter().enumerate() {
        add(&mut m, None, format!("p{i}"), n);
    }
    m
}

fn chip(k: &rune_kit::Kit, key: &str, words: String) -> El {
    row()
        .key(key.to_owned())
        .h(16.0)
        .px(5.0)
        .center()
        .radius(3.0)
        .fill(k.c.layer_02)
        .border(0.5, k.c.border_base)
        .child(
            text(words)
                .font(k.ty.text_xsmall_medium.features("'tnum' 1"))
                .color(k.c.text_muted),
        )
}

pub fn view(s: &AppState, _p: &Arc<Vec<PipeNode>>, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let kit = k.clone();
    let tree = Tree::new(
        |s: &AppState| &super::current(s).pipe_tree,
        |s: &mut AppState| &mut super::current_mut(s).pipe_tree,
        PipeRow::label,
    )
    .name("Query pipeline")
    .row(move |n: &PipeRow, _r: &TreeRow<'_>| {
        let mut it = TreeItem::new(n.label.clone()).label_color(if n.is_step {
            kit.c.text_strong
        } else {
            kit.c.text_muted
        });
        if let Some(p) = n.parallel {
            it = it.trailing(chip(&kit, "parallel", format!("× {p}")));
        }
        if let Some((a, b)) = n.ports {
            it = it.trailing(chip(&kit, "ports", format!("{a} → {b}")));
        }
        it
    })
    .build(s, k)
    .grow(1.0)
    .min_h(0.0);
    col()
        .key("explain/pipeline-tree")
        .w_full()
        .grow(1.0)
        .min_h(96.0)
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .padding(4.0)
        .child(tree)
}
