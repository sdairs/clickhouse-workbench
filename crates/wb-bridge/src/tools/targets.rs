//! `get_selected_target` and `list_targets`.

use serde_json::json;

use super::{Call, Tool, ToolResult};
use crate::policy;
use crate::snapshot::{ContextSnapshot, Selection, TargetFacts, TargetSummary};

pub const GET_SELECTED_TARGET: Tool = Tool {
    name: "get_selected_target",
    description: "The target the person has selected (or the active target when nothing is selected), with its endpoints, facts (replicas, memory, idle) and the clickhousectl commands for it. `target` is null when there is none.",
    properties: "{}",
    required: &[],
    defs: "",
    action: false,
    limit: policy::MAX_RESPONSE,
};

pub const LIST_TARGETS: Tool = Tool {
    name: "list_targets",
    description: "Every target the workbench knows: local servers, Cloud services and remotes, with status, environment tag and clickhousectl commands. Filter by location, env or status.",
    properties: r#"{
        "location": {"type": "string", "enum": ["local", "cloud", "remote"]},
        "env": {"type": "string", "description": "An environment tag: dev, test, staging, prod or a custom label"},
        "status": {"type": "string", "description": "running, idle, stopped, starting, failed, unknown, …"}
    }"#,
    required: &[],
    defs: "",
    action: false,
    limit: policy::MAX_RESPONSE,
};

pub fn get_selected_target(c: &Call<'_>) -> ToolResult {
    Ok(json!({ "target": get_selected_target_of(&c.snap) }))
}

/// The selected target (selection, else the active target).
pub fn get_selected_target_of(s: &ContextSnapshot) -> Option<&TargetSummary> {
    let key = match &s.selection {
        Selection::Target { target }
        | Selection::Table { target, .. }
        | Selection::GraphNode { target, .. } => Some(target.as_str()),
        _ => None,
    };
    key.and_then(|k| s.target(k)).or_else(|| {
        let a = s.active_target.as_ref()?;
        s.target(&a.id).or(Some(a))
    })
}

pub fn list_targets(c: &Call<'_>) -> ToolResult {
    let loc = c.str("location");
    let env = c.str("env");
    let status = c.str("status");
    let list: Vec<TargetSummary> = c
        .snap
        .targets
        .iter()
        .filter(|t| loc.is_none_or(|l| t.location == l))
        .filter(|t| env.is_none_or(|e| t.env == e))
        .filter(|t| status.is_none_or(|st| t.status == st))
        .map(|t| TargetSummary {
            facts: TargetFacts::default(),
            ..t.clone()
        })
        .collect();
    Ok(json!({ "targets": list }))
}
