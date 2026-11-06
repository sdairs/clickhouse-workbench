//! `get_open_query`: the SQL in a query tab (redacted), its target, caret statement and file.

use serde_json::json;

use super::{Call, Tool, ToolResult};
use crate::policy;
use crate::{ErrorCode, ToolError};

pub const GET_OPEN_QUERY: Tool = Tool {
    name: "get_open_query",
    description: "The SQL in a query tab (the active one by default), redacted of secrets: its target, database, the statement under the caret, the selection, whether it is unsaved, its file, and the other open query tabs.",
    properties: r#"{
        "tab": {"type": "string", "description": "A tab id from get_context; default the active query tab"}
    }"#,
    required: &[],
    defs: "",
    action: false,
    limit: policy::MAX_RESPONSE,
};

pub fn get_open_query(c: &Call<'_>) -> ToolResult {
    let s = &c.snap;
    let q = s.query(c.str("tab")).ok_or_else(|| match c.str("tab") {
        Some(t) => ToolError::new(ErrorCode::NotFound, format!("no query tab {t}")),
        None => ToolError::new(ErrorCode::NotFound, "no query tab is open"),
    })?;
    let others: Vec<_> = s
        .open_queries
        .iter()
        .filter(|o| o.tab != q.tab)
        .map(|o| json!({ "tab": o.tab, "title": o.title, "target": o.target, "dirty": o.dirty }))
        .collect();
    Ok(json!({
        "tab": q.tab,
        "title": q.title,
        "target": q.target,
        "target_name": q.target_name,
        "database": q.database,
        "sql": policy::redact_sql(&q.sql),
        "cursor_statement": q.cursor_statement.as_deref().map(policy::redact_sql),
        "caret": q.caret,
        "selection": q.selection.map(|(a, b)| json!({ "start": a, "end": b })),
        "dirty": q.dirty,
        "file": q.file,
        "other_tabs": others,
    }))
}
