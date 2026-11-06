//! The twelve tools: their definitions (name, description, input schema), argument checking
//! against those schemas, target resolution, and the result envelope.
//!
//! Every tool returns `structuredContent` (a JSON object) and the same JSON as one `text`
//! block, at most [`policy::MAX_RESPONSE`] bytes, with every string through WB-048's redactor.
//! Errors are `isError: true` results carrying `{"code", "message"}`.

pub mod actions;
pub mod activity;
pub mod context;
pub mod lineage;
pub mod query;
pub mod results;
pub mod schema;
pub mod targets;
#[cfg(test)]
pub(crate) mod tests;

use std::sync::Arc;

use serde_json::{Map, Value, json};

use crate::policy;
use crate::snapshot::{ContextSnapshot, TargetSummary};
use crate::{ErrorCode, SessionId, Shared, ToolError};

/// What a tool gets.
pub struct Call<'a> {
    pub args: Map<String, Value>,
    pub snap: Arc<ContextSnapshot>,
    pub shared: &'a Shared,
    pub session: &'a SessionId,
}

impl Call<'_> {
    pub fn str(&self, k: &str) -> Option<&str> {
        self.args.get(k).and_then(Value::as_str)
    }

    pub fn bool(&self, k: &str) -> Option<bool> {
        self.args.get(k).and_then(Value::as_bool)
    }

    pub fn u64(&self, k: &str) -> Option<u64> {
        self.args.get(k).and_then(Value::as_u64)
    }
}

pub type ToolResult = Result<Value, ToolError>;

/// One tool's definition.
pub struct Tool {
    pub name: &'static str,
    pub description: &'static str,
    /// `properties`, as JSON text (parsed once per `tools/list`).
    pub properties: &'static str,
    pub required: &'static [&'static str],
    /// Extra top-level schema keys (`$defs`), as JSON text, or "".
    pub defs: &'static str,
    /// An action tool: rate limited, and answered by the UI thread.
    pub action: bool,
    /// The payload limit.
    pub limit: usize,
}

pub const TOOLS: &[Tool] = &[
    context::GET_CONTEXT,
    targets::GET_SELECTED_TARGET,
    targets::LIST_TARGETS,
    schema::GET_SCHEMA,
    query::GET_OPEN_QUERY,
    results::GET_LAST_RESULT_SUMMARY,
    lineage::GET_LINEAGE_SUMMARY,
    activity::GET_RECENT_ACTIVITY,
    actions::OPEN_QUERY_TAB,
    actions::FOCUS_TARGET,
    actions::SHOW_LINEAGE,
    actions::SHOW_DIFF,
];

impl Tool {
    pub fn input_schema(&self) -> Value {
        let props: Value = serde_json::from_str(self.properties).unwrap_or_else(|_| json!({}));
        let mut s = json!({
            "type": "object",
            "properties": props,
            "additionalProperties": false,
        });
        if !self.required.is_empty() {
            s["required"] = json!(self.required);
        }
        if !self.defs.is_empty()
            && let Ok(Value::Object(d)) = serde_json::from_str::<Value>(self.defs)
        {
            s["$defs"] = Value::Object(d);
        }
        s
    }
}

/// `tools/list`'s array.
pub fn definitions() -> Vec<Value> {
    TOOLS
        .iter()
        .map(|t| {
            json!({
                "name": t.name,
                "description": t.description,
                "inputSchema": t.input_schema(),
                "annotations": {
                    "readOnlyHint": !t.action,
                    "destructiveHint": false,
                    "openWorldHint": false,
                },
            })
        })
        .collect()
}

/// Runs tool `name`, or `None` when there is no such tool.
pub async fn call(name: &str, args: Value, shared: &Shared, session: &SessionId) -> Option<Value> {
    let tool = TOOLS.iter().find(|t| t.name == name)?;
    shared.sessions.record_call(session);
    let r = run(tool, args, shared, session).await;
    Some(envelope(r, tool.limit))
}

async fn run(tool: &Tool, args: Value, shared: &Shared, session: &SessionId) -> ToolResult {
    let args = check_args(tool, args)?;
    let snap = shared.snap.borrow().clone();
    let c = Call {
        args,
        snap,
        shared,
        session,
    };
    if tool.action
        && !shared
            .sessions
            .allow_action(session, std::time::Instant::now())
    {
        return Err(ToolError::new(
            ErrorCode::RateLimited,
            format!(
                "at most {} UI actions per {} s per session",
                policy::ACTIONS_PER_WINDOW,
                policy::ACTION_WINDOW.as_secs()
            ),
        ));
    }
    match tool.name {
        "get_context" => context::get_context(&c),
        "get_selected_target" => targets::get_selected_target(&c),
        "list_targets" => targets::list_targets(&c),
        "get_schema" => schema::get_schema(&c).await,
        "get_open_query" => query::get_open_query(&c),
        "get_last_result_summary" => results::get_last_result_summary(&c),
        "get_lineage_summary" => lineage::get_lineage_summary(&c).await,
        "get_recent_activity" => activity::get_recent_activity(&c),
        "open_query_tab" => actions::open_query_tab(&c).await,
        "focus_target" => actions::focus_target(&c).await,
        "show_lineage" => actions::show_lineage(&c).await,
        "show_diff" => actions::show_diff(&c).await,
        _ => Err(ToolError::new(ErrorCode::NotFound, "no such tool")),
    }
}

/// The `tools/call` result for `r`.
pub fn envelope(r: ToolResult, limit: usize) -> Value {
    // Redact before capping, so a cut never splits a secret the redactor would have matched.
    let (v, is_error) = match r {
        Ok(mut v) => {
            policy::redact_value(&mut v);
            (policy::cap(v, limit), false)
        }
        Err(e) => {
            let mut v = e.to_json();
            policy::redact_value(&mut v);
            (v, true)
        }
    };
    json!({
        "content": [{ "type": "text", "text": v.to_string() }],
        "structuredContent": v,
        "isError": is_error,
    })
}

/// Checks `args` against the tool's schema (types, enums, bounds, required, no extra keys) and
/// fills defaults.
fn check_args(tool: &Tool, args: Value) -> Result<Map<String, Value>, ToolError> {
    let bad = |m: String| ToolError::new(ErrorCode::InvalidArgument, m);
    let mut args = match args {
        Value::Object(m) => m,
        Value::Null => Map::new(),
        _ => return Err(bad("arguments must be an object".into())),
    };
    let schema = tool.input_schema();
    let props = schema["properties"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    for k in args.keys() {
        if !props.contains_key(k) {
            return Err(bad(format!("unknown argument: {k}")));
        }
    }
    for r in tool.required {
        if !args.contains_key(*r) {
            return Err(bad(format!("missing argument: {r}")));
        }
    }
    for (k, p) in &props {
        match args.get(k) {
            Some(v) => check_value(k, p, v).map_err(bad)?,
            None => {
                if let Some(d) = p.get("default") {
                    args.insert(k.clone(), d.clone());
                }
            }
        }
    }
    Ok(args)
}

fn check_value(k: &str, p: &Value, v: &Value) -> Result<(), String> {
    if let Some(e) = p.get("enum").and_then(Value::as_array)
        && !e.contains(v)
    {
        return Err(format!("{k} must be one of {}", Value::Array(e.clone())));
    }
    match p.get("type").and_then(Value::as_str) {
        Some("string") => {
            let s = v.as_str().ok_or(format!("{k} must be a string"))?;
            if let Some(max) = p.get("maxLength").and_then(Value::as_u64)
                && s.chars().count() as u64 > max
            {
                return Err(format!("{k} is longer than {max} characters"));
            }
        }
        Some("boolean") => {
            v.as_bool().ok_or(format!("{k} must be a boolean"))?;
        }
        Some("integer") => {
            let n = v.as_i64().ok_or(format!("{k} must be an integer"))?;
            if let Some(min) = p.get("minimum").and_then(Value::as_i64)
                && n < min
            {
                return Err(format!("{k} must be at least {min}"));
            }
            if let Some(max) = p.get("maximum").and_then(Value::as_i64)
                && n > max
            {
                return Err(format!("{k} must be at most {max}"));
            }
        }
        // `$ref` sides (show_diff) are checked by the tool.
        _ => {}
    }
    Ok(())
}

/// The target `s` names: a `TargetId::key()`, else a display name that matches exactly one
/// target. The bool says it was resolved from a name.
pub fn resolve<'a>(
    snap: &'a ContextSnapshot,
    s: &str,
) -> Result<(&'a TargetSummary, bool), ToolError> {
    if let Some(t) = snap.target(s) {
        return Ok((t, false));
    }
    let by_name: Vec<&TargetSummary> = snap.targets.iter().filter(|t| t.name == s).collect();
    match by_name.as_slice() {
        [t] => Ok((t, true)),
        [] => Err(ToolError::new(
            ErrorCode::NotFound,
            format!("no target with key or name {s:?}; list_targets shows them"),
        )),
        many => Err(ToolError::new(
            ErrorCode::InvalidArgument,
            format!(
                "{s:?} names {} targets; pass one of these keys: {}",
                many.len(),
                many.iter()
                    .map(|t| t.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )),
    }
}

/// The parsed `TargetId` of a summary.
pub fn target_id(t: &TargetSummary) -> Result<wb_core::TargetId, ToolError> {
    wb_core::TargetId::from_key(&t.id)
        .ok_or_else(|| ToolError::new(ErrorCode::NotFound, format!("{} has no valid key", t.name)))
}

/// Adds `"resolved": key` to an object answer when the target came from a display name.
pub fn note_resolved(mut v: Value, t: &TargetSummary, by_name: bool) -> Value {
    if by_name && let Value::Object(m) = &mut v {
        m.insert("resolved".into(), json!(t.id));
    }
    v
}
