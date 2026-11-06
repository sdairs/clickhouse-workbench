//! The action tools: UI only. Each sends a [`BridgeAction`] to the app's UI thread and waits up
//! to two seconds for its answer. None runs anything: `open_query_tab` opens a tab with the SQL
//! in it and never runs it, even on non-prod targets.

use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::{Call, Tool, ToolResult, resolve, target_id};
use crate::policy;
use crate::{ActionRequest, BridgeAction, DiffRequest, DiffSide, ErrorCode, ToolError};

pub const OPEN_QUERY_TAB: Tool = Tool {
    name: "open_query_tab",
    description: "Opens a new query tab on a target with this SQL in it, for the person to review. It never runs the SQL. Returns the tab id.",
    properties: r#"{
        "target": {"type": "string"},
        "sql": {"type": "string", "maxLength": 200000},
        "title": {"type": "string"}
    }"#,
    required: &["target", "sql"],
    defs: "",
    action: true,
    limit: policy::MAX_RESPONSE,
};

pub const FOCUS_TARGET: Tool = Tool {
    name: "focus_target",
    description: "Makes a target the workbench's active target and selects it, so the person sees it.",
    properties: r#"{
        "target": {"type": "string"}
    }"#,
    required: &["target"],
    defs: "",
    action: true,
    limit: policy::MAX_RESPONSE,
};

pub const SHOW_LINEAGE: Tool = Tool {
    name: "show_lineage",
    description: "Opens the lineage graph for a target (optionally one database, centred on one node).",
    properties: r#"{
        "target": {"type": "string"},
        "database": {"type": "string"},
        "node": {"type": "string"}
    }"#,
    required: &["target"],
    defs: "",
    action: true,
    limit: policy::MAX_RESPONSE,
};

pub const SHOW_DIFF: Tool = Tool {
    name: "show_diff",
    description: "Opens a diff tab: two texts (`{text, title}` sides), or a schema compare of two targets (`{target, database, object}` sides).",
    properties: r##"{
        "left": {"$ref": "#/$defs/side"},
        "right": {"$ref": "#/$defs/side"}
    }"##,
    required: &["left", "right"],
    defs: r#"{
        "side": {
            "oneOf": [
                {"type": "object", "properties": {"target": {"type": "string"}, "database": {"type": "string"}, "object": {"type": "string"}}, "required": ["target"], "additionalProperties": false},
                {"type": "object", "properties": {"text": {"type": "string", "maxLength": 200000}, "title": {"type": "string"}}, "required": ["text"], "additionalProperties": false}
            ]
        }
    }"#,
    action: true,
    limit: policy::MAX_RESPONSE,
};

/// Sends `action` and waits for the UI thread's answer.
async fn send(c: &Call<'_>, action: BridgeAction) -> Result<crate::ActionReply, ToolError> {
    let (tx, rx) = oneshot::channel();
    let req = ActionRequest {
        session: c.session.clone(),
        label: c.shared.sessions.label(c.session),
        action,
        reply: tx,
    };
    let gone = || {
        ToolError::new(
            ErrorCode::NotAvailable,
            "the workbench window is not answering",
        )
    };
    c.shared.actions.send(req).await.map_err(|_| gone())?;
    match tokio::time::timeout(policy::ACTION_TIMEOUT, rx).await {
        Ok(Ok(r)) => r,
        _ => Err(gone()),
    }
}

fn tab(r: crate::ActionReply) -> Value {
    json!({ "tab": r.tab })
}

pub async fn open_query_tab(c: &Call<'_>) -> ToolResult {
    let (t, by_name) = resolve(&c.snap, c.str("target").unwrap_or_default())?;
    let target = target_id(t)?;
    let r = send(
        c,
        BridgeAction::OpenQueryTab {
            target,
            sql: c.str("sql").unwrap_or_default().to_owned(),
            title: c.str("title").map(str::to_owned),
        },
    )
    .await?;
    Ok(super::note_resolved(tab(r), t, by_name))
}

pub async fn focus_target(c: &Call<'_>) -> ToolResult {
    let (t, by_name) = resolve(&c.snap, c.str("target").unwrap_or_default())?;
    send(c, BridgeAction::FocusTarget(target_id(t)?)).await?;
    Ok(super::note_resolved(json!({ "ok": true }), t, by_name))
}

pub async fn show_lineage(c: &Call<'_>) -> ToolResult {
    let (t, by_name) = resolve(&c.snap, c.str("target").unwrap_or_default())?;
    let r = send(
        c,
        BridgeAction::ShowLineage {
            target: target_id(t)?,
            database: c.str("database").map(str::to_owned),
            node: c.str("node").map(str::to_owned),
        },
    )
    .await?;
    Ok(super::note_resolved(tab(r), t, by_name))
}

pub async fn show_diff(c: &Call<'_>) -> ToolResult {
    let left = side(c, "left")?;
    let right = side(c, "right")?;
    let r = send(c, BridgeAction::ShowDiff(DiffRequest { left, right })).await?;
    Ok(tab(r))
}

/// A `show_diff` side, checked against `$defs/side`.
fn side(c: &Call<'_>, k: &str) -> Result<DiffSide, ToolError> {
    let bad = |m: String| ToolError::new(ErrorCode::InvalidArgument, m);
    let Some(Value::Object(m)) = c.args.get(k) else {
        return Err(bad(format!("{k} must be an object")));
    };
    let s = |f: &str| -> Result<Option<String>, ToolError> {
        match m.get(f) {
            None => Ok(None),
            Some(Value::String(v)) => Ok(Some(v.clone())),
            Some(_) => Err(bad(format!("{k}.{f} must be a string"))),
        }
    };
    let allowed: &[&str] = if m.contains_key("text") {
        &["text", "title"]
    } else {
        &["target", "database", "object"]
    };
    if let Some(extra) = m.keys().find(|x| !allowed.contains(&x.as_str())) {
        return Err(bad(format!("{k}.{extra} is not allowed here")));
    }
    if let Some(text) = s("text")? {
        if text.chars().count() > 200_000 {
            return Err(bad(format!("{k}.text is longer than 200000 characters")));
        }
        return Ok(DiffSide::Text {
            text,
            title: s("title")?,
        });
    }
    let Some(target) = s("target")? else {
        return Err(bad(format!("{k} needs text or target")));
    };
    let (t, _) = resolve(&c.snap, &target)?;
    Ok(DiffSide::Schema {
        target: target_id(t)?,
        database: s("database")?,
        object: s("object")?,
    })
}
