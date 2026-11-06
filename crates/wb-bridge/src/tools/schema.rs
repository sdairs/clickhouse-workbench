//! `get_schema`: databases → tables (engine, rows, bytes, columns, DDL on request), through the
//! app's [`crate::ContextProvider`]. Never wakes an idle Cloud service; DDL is redacted; at most
//! 500 tables, 200 columns each, DDL for at most 50.

use serde_json::json;

use super::{Call, Tool, ToolResult, note_resolved, resolve, target_id};
use crate::policy::{self, Reach};
use crate::snapshot::SchemaSummary;
use crate::{ErrorCode, ToolError};

pub const GET_SCHEMA: Tool = Tool {
    name: "get_schema",
    description: "A target's databases and tables with engine, row count, size and columns (name, type); `include_ddl` adds CREATE statements (redacted, at most 50 tables). Idle Cloud services answer from cache (`stale`) or `target_idle`: they are never woken.",
    properties: r#"{
        "target": {"type": "string", "description": "A target key from list_targets, or an unambiguous name"},
        "database": {"type": "string"},
        "include_ddl": {"type": "boolean", "default": false},
        "table_filter": {"type": "string", "description": "Case-insensitive substring of table names"}
    }"#,
    required: &["target"],
    defs: "",
    action: false,
    limit: policy::MAX_RESPONSE,
};

pub async fn get_schema(c: &Call<'_>) -> ToolResult {
    let (t, by_name) = resolve(&c.snap, c.str("target").unwrap_or_default())?;
    if t.engine != "clickhouse" {
        return Err(ToolError::new(
            ErrorCode::InvalidArgument,
            format!(
                "{} is a {} target; schemas are read from ClickHouse targets",
                t.name, t.engine
            ),
        ));
    }
    let id = target_id(t)?;
    let db = c.str("database");
    let ddl = c.bool("include_ddl").unwrap_or(false);
    let mut schema = match policy::reach(t) {
        Reach::Ok => c.shared.provider.schema(&id, db, ddl).await?,
        r @ Reach::Idle => match c.shared.provider.cached_schema(&id, db) {
            Some(s) => SchemaSummary { stale: true, ..s },
            None => return Err(policy::reach_error(t, r)),
        },
        r => return Err(policy::reach_error(t, r)),
    };
    bound(&mut schema, c.str("table_filter"), ddl);
    let v = serde_json::to_value(&schema).unwrap_or_else(|_| json!({}));
    Ok(note_resolved(v, t, by_name))
}

/// Applies the filter and the table, column and DDL bounds, and redacts DDL.
pub fn bound(s: &mut SchemaSummary, filter: Option<&str>, ddl: bool) {
    let f = filter.map(str::to_lowercase);
    if let Some(f) = &f {
        for d in &mut s.databases {
            d.tables
                .retain(|t| t.name.to_lowercase().contains(f.as_str()));
        }
        s.databases.retain(|d| !d.tables.is_empty());
    }
    let mut left = policy::MAX_TABLES;
    for d in &mut s.databases {
        if d.tables.len() > left {
            d.tables.truncate(left);
            s.truncated = true;
        }
        left -= d.tables.len();
        for t in &mut d.tables {
            if t.columns.len() > policy::MAX_COLUMNS {
                t.columns.truncate(policy::MAX_COLUMNS);
                s.truncated = true;
            }
        }
    }
    let tables: usize = s.databases.iter().map(|d| d.tables.len()).sum();
    let keep_ddl = ddl && tables <= policy::MAX_DDL_TABLES;
    s.ddl_omitted = ddl && !keep_ddl;
    for t in s.databases.iter_mut().flat_map(|d| d.tables.iter_mut()) {
        t.ddl = if keep_ddl {
            t.ddl.as_deref().map(policy::redact_sql)
        } else {
            None
        };
    }
}
