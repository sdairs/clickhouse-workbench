//! `get_context`: what the person is looking at, in at most 8 KiB.

use serde_json::json;

use super::{Call, Tool, ToolResult};
use crate::policy;

pub const GET_CONTEXT: Tool = Tool {
    name: "get_context",
    description: "What ClickHouse Workbench shows right now: the project, the active target, the selection, the open tabs and the calling session. Start here; the other tools take the target keys it returns.",
    properties: "{}",
    required: &[],
    defs: "",
    action: false,
    limit: policy::MAX_CONTEXT,
};

pub fn get_context(c: &Call<'_>) -> ToolResult {
    let s = &c.snap;
    let active = s.active_target.as_ref().map(|t| {
        json!({ "id": t.id, "name": t.name, "env": t.env, "status": t.status, "location": t.location })
    });
    Ok(json!({
        "app_version": s.app_version,
        "project": s.project,
        "active_target": active,
        "selection": s.selection,
        "active_tab": s.active_tab,
        "tabs": s.tabs,
        "session": {
            "id": c.session.0,
            "label": c.shared.sessions.label(c.session),
            "prod_rows_shared": c.shared.sessions.prod_rows(c.session),
        },
        "counts": {
            "targets": s.targets.len(),
            "open_queries": s.open_queries.len(),
            "results": s.last_results.len(),
            "recent_activity": s.recent_activity.len(),
        },
    }))
}
