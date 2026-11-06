//! `get_recent_activity`: the activity timeline's newest events (`not_available` until WB-046
//! gives the app an activity source).

use serde_json::json;

use super::{Call, Tool, ToolResult};
use crate::policy;
use crate::snapshot::ActivitySummary;
use crate::{ErrorCode, ToolError};

pub const GET_RECENT_ACTIVITY: Tool = Tool {
    name: "get_recent_activity",
    description: "Recent changes and who made them (people, agents, the workbench, the Cloud console): time, actor, target, kind, summary and the clickhousectl command or SQL (redacted). Newest first.",
    properties: r#"{
        "limit": {"type": "integer", "minimum": 1, "maximum": 200, "default": 50},
        "since": {"type": "string", "format": "date-time"},
        "target": {"type": "string"},
        "actor": {"type": "string"}
    }"#,
    required: &[],
    defs: "",
    action: false,
    limit: policy::MAX_RESPONSE,
};

pub fn get_recent_activity(c: &Call<'_>) -> ToolResult {
    let s = &c.snap;
    if !s.activity_available {
        return Err(ToolError::not_available("The activity timeline (WB-046)"));
    }
    let target = match c.str("target") {
        Some(k) => Some(super::resolve(s, k)?.0.id.clone()),
        None => None,
    };
    let since = c.str("since");
    if since.is_some_and(|t| t.len() < 10) {
        return Err(ToolError::new(
            ErrorCode::InvalidArgument,
            "since must be an RFC 3339 date-time",
        ));
    }
    let actor = c.str("actor");
    let limit = usize::try_from(c.u64("limit").unwrap_or(50)).unwrap_or(50);
    let events: Vec<ActivitySummary> = s
        .recent_activity
        .iter()
        // RFC 3339 times in one offset sort as text.
        .filter(|e| since.is_none_or(|t| e.time.as_str() >= t))
        .filter(|e| {
            target
                .as_deref()
                .is_none_or(|k| e.target.as_deref() == Some(k))
        })
        .filter(|e| actor.is_none_or(|a| e.actor == a || e.actor.starts_with(&format!("{a}:"))))
        .take(limit)
        .map(|e| ActivitySummary {
            command: e.command.as_deref().map(policy::redact_sql),
            ..e.clone()
        })
        .collect();
    Ok(json!({ "events": events }))
}
