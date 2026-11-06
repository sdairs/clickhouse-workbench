//! `get_lineage_summary`: node counts, sources, MVs (from → to) and targets, at most 300 nodes,
//! through the app's provider (which answers `not_available` until WB-035's fetch lands).

use serde_json::json;

use super::{Call, Tool, ToolResult, note_resolved, resolve, target_id};
use crate::policy::{self, Reach};

pub const GET_LINEAGE_SUMMARY: Tool = Tool {
    name: "get_lineage_summary",
    description: "How data flows through a target: node counts by kind, ingest sources, materialized views (from → to) and target tables, at most 300 nodes. Never wakes an idle Cloud service.",
    properties: r#"{
        "target": {"type": "string"},
        "database": {"type": "string"}
    }"#,
    required: &["target"],
    defs: "",
    action: false,
    limit: policy::MAX_RESPONSE,
};

pub async fn get_lineage_summary(c: &Call<'_>) -> ToolResult {
    let (t, by_name) = resolve(&c.snap, c.str("target").unwrap_or_default())?;
    match policy::reach(t) {
        Reach::Ok => {}
        r => return Err(policy::reach_error(t, r)),
    }
    let id = target_id(t)?;
    let mut l = c.shared.provider.lineage(&id, c.str("database")).await?;
    let nodes = l.sources.len() + l.views.len() + l.targets.len();
    if nodes > policy::MAX_LINEAGE_NODES {
        let mut left = policy::MAX_LINEAGE_NODES;
        let take = |n: usize, left: &mut usize| {
            let k = n.min(*left);
            *left -= k;
            k
        };
        let k = take(l.views.len(), &mut left);
        l.views.truncate(k);
        let k = take(l.sources.len(), &mut left);
        l.sources.truncate(k);
        let k = take(l.targets.len(), &mut left);
        l.targets.truncate(k);
        l.truncated = true;
    }
    let v = serde_json::to_value(&l).unwrap_or_else(|_| json!({}));
    Ok(note_resolved(v, t, by_name))
}
