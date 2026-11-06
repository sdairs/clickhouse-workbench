//! `get_last_result_summary`: a query tab's last result — columns, counts, stats, the error —
//! and, only when asked and allowed, up to 50 rows.

use serde_json::{Value, json};

use super::{Call, Tool, ToolResult};
use crate::policy;
use crate::{ErrorCode, ToolError};

pub const GET_LAST_RESULT_SUMMARY: Tool = Tool {
    name: "get_last_result_summary",
    description: "The last result in a query tab (the active one by default): columns, row count, whether it was capped, elapsed time, rows and bytes read, memory, and the error code, message and position if it failed. `sample_rows` adds up to 50 rows (cells cut at 200 characters); rows of prod targets need the session's \"Share prod result rows\" toggle.",
    properties: r#"{
        "tab": {"type": "string"},
        "sample_rows": {"type": "integer", "minimum": 0, "maximum": 50, "default": 0}
    }"#,
    required: &[],
    defs: "",
    action: false,
    limit: policy::MAX_RESPONSE,
};

pub fn get_last_result_summary(c: &Call<'_>) -> ToolResult {
    let s = &c.snap;
    let r = s.result(c.str("tab")).ok_or_else(|| {
        ToolError::new(
            ErrorCode::NotFound,
            "no result yet: the tab has not run a statement",
        )
    })?;
    let n = usize::try_from(c.u64("sample_rows").unwrap_or(0)).unwrap_or(0);
    let mut v = serde_json::to_value(r).unwrap_or_else(|_| json!({}));
    if let Value::Object(m) = &mut v {
        m.insert("sql".into(), json!(policy::redact_sql(&r.sql)));
        if let Some(e) = &r.error {
            m["error"]["message"] = json!(policy::redact_sql(&e.message));
        }
    }
    if n > 0 {
        let target = r.target.as_deref().and_then(|k| s.target(k));
        policy::rows_allowed(target, c.shared.sessions.prod_rows(c.session))?;
        let rows: Vec<Vec<String>> = r
            .rows
            .iter()
            .take(n.min(policy::MAX_SAMPLE_ROWS))
            .map(|row| row.iter().map(|cell| policy::cut_cell(cell)).collect())
            .collect();
        v["rows"] = json!(rows);
    }
    Ok(v)
}
