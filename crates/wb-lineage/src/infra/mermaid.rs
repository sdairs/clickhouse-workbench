//! "Copy as Mermaid" and the view-only fallback renderer (WB-036, D-07).

use std::collections::BTreeMap;

use super::{InfraEdgeKind, InfraGraph, InfraNode, InfraNodeKind, Lane};
use crate::model::NodeId;

/// A `flowchart LR` with one `subgraph` per lane (sources and clients outside them), `-->` for
/// flows and `-.->` for compare pairs. Node ids are `n0…` in node order.
pub fn to_mermaid(g: &InfraGraph) -> String {
    let ids: BTreeMap<&NodeId, String> = g
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (&n.id, format!("n{i}")))
        .collect();
    let quote = |s: &str| s.replace('"', "#quot;").replace(['\n', '|'], " ");
    let decl = |n: &InfraNode| {
        // The CH and PG servers of a project can share a name: "default (PG)" (FU-19).
        let label = if n.postgres {
            quote(&format!("{} (PG)", n.label))
        } else {
            quote(&n.label)
        };
        let id = &ids[&n.id];
        match n.kind {
            InfraNodeKind::Source { .. } => format!("{id}[(\"{label}\")]"),
            InfraNodeKind::Clients => format!("{id}([\"{label}\"])"),
            _ => format!("{id}[\"{label}\"]"),
        }
    };
    let mut out = String::from("flowchart LR\n");
    for n in g
        .nodes
        .iter()
        .filter(|n| matches!(n.kind, InfraNodeKind::Source { .. }))
    {
        out.push_str(&format!("    {}\n", decl(n)));
    }
    for lane in Lane::ALL {
        let members: Vec<&InfraNode> = g
            .nodes
            .iter()
            .filter(|n| match n.kind {
                InfraNodeKind::Target(l) => l == lane,
                InfraNodeKind::UnknownHost => lane == Lane::Remote,
                _ => false,
            })
            .collect();
        if members.is_empty() {
            continue;
        }
        out.push_str(&format!("    subgraph {} [{}]\n", lane.key(), lane.title()));
        for n in members {
            out.push_str(&format!("        {}\n", decl(n)));
        }
        out.push_str("    end\n");
    }
    for n in g.nodes.iter().filter(|n| n.kind == InfraNodeKind::Clients) {
        out.push_str(&format!("    {}\n", decl(n)));
    }
    for e in &g.edges {
        let (Some(a), Some(b)) = (ids.get(&e.from), ids.get(&e.to)) else {
            continue;
        };
        let arrow = if e.kind == InfraEdgeKind::ComparePair {
            "-.->"
        } else {
            "-->"
        };
        match &e.label {
            Some(l) => out.push_str(&format!("    {a} {arrow}|\"{}\"| {b}\n", quote(l))),
            None => out.push_str(&format!("    {a} {arrow} {b}\n")),
        }
    }
    out
}
