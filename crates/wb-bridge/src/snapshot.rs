//! The context snapshot: an immutable picture of what the workbench shows, published by the UI
//! thread (`wb-app`'s `features::bridge`) at most every 100 ms and read by every tool. Nothing in
//! it is a secret: the app builds it from the inventory (no passwords), and the tools redact SQL
//! on the way out ([`crate::policy`]).
//!
//! Result rows are held in [`ResultSummary::rows`] (at most [`crate::policy::MAX_SAMPLE_ROWS`],
//! cells already cut) and skipped by serde: only `get_last_result_summary` with `sample_rows`
//! returns them, after the prod-rows check.

use std::path::PathBuf;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

/// A shell tab id as text (`wb-app`'s `TabId::key()`).
pub type TabId = String;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContextSnapshot {
    pub app_version: String,
    pub project: Option<PathBuf>,
    pub active_target: Option<TargetSummary>,
    pub selection: Selection,
    pub tabs: Vec<TabSummary>,
    pub active_tab: Option<TabId>,
    pub open_queries: Vec<OpenQuery>,
    /// Per query tab, the last statement's result.
    pub last_results: Vec<ResultSummary>,
    pub targets: Vec<TargetSummary>,
    /// Newest first. Empty until WB-046's activity timeline lands (`activity_available`).
    pub recent_activity: Vec<ActivitySummary>,
    /// Whether the app has an activity source yet; `get_recent_activity` is `not_available`
    /// until it does.
    #[serde(default)]
    pub activity_available: bool,
    #[serde(with = "unix_ms")]
    pub generated_at: SystemTime,
}

impl Default for ContextSnapshot {
    fn default() -> Self {
        ContextSnapshot {
            app_version: String::new(),
            project: None,
            active_target: None,
            selection: Selection::None,
            tabs: Vec::new(),
            active_tab: None,
            open_queries: Vec::new(),
            last_results: Vec::new(),
            targets: Vec::new(),
            recent_activity: Vec::new(),
            activity_available: false,
            generated_at: SystemTime::UNIX_EPOCH,
        }
    }
}

impl ContextSnapshot {
    /// The target with this `TargetId::key()`.
    pub fn target(&self, key: &str) -> Option<&TargetSummary> {
        self.targets.iter().find(|t| t.id == key)
    }

    /// The open query tab `tab`, else the active tab when it is a query tab, else the first.
    pub fn query(&self, tab: Option<&str>) -> Option<&OpenQuery> {
        match tab {
            Some(t) => self.open_queries.iter().find(|q| q.tab == t),
            None => self
                .active_tab
                .as_deref()
                .and_then(|a| self.open_queries.iter().find(|q| q.tab == a))
                .or_else(|| self.open_queries.first()),
        }
    }

    /// The last result of query tab `tab` (same default as [`Self::query`]).
    pub fn result(&self, tab: Option<&str>) -> Option<&ResultSummary> {
        let tab = self.query(tab).map(|q| q.tab.as_str()).or(tab)?;
        self.last_results.iter().find(|r| r.tab == tab)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TargetSummary {
    /// `TargetId::key()`.
    pub id: String,
    pub name: String,
    /// `clickhouse` or `postgres`.
    pub engine: String,
    /// `local`, `cloud` or `remote`.
    pub location: String,
    /// The environment tag (`dev`, `test`, `staging`, `prod`, a custom label), or empty.
    pub env: String,
    /// The 02-ux status vocabulary word (`running`, `idle`, `stopped`, …).
    pub status: String,
    pub version: Option<String>,
    pub endpoints: Vec<EndpointSummary>,
    /// The clickhousectl commands for it, e.g. `clickhousectl local client default` (cwd noted).
    pub chctl: Vec<String>,
    /// Facts the inventory has (replicas, memory, profile, idle); `get_selected_target` only.
    #[serde(default, skip_serializing_if = "TargetFacts::is_empty")]
    pub facts: TargetFacts,
}

impl TargetSummary {
    pub fn is_prod(&self) -> bool {
        self.env == "prod"
    }

    pub fn is_cloud(&self) -> bool {
        self.location == "cloud"
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TargetFacts {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replicas: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_gb: Option<(f64, f64)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_scaling: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_timeout_min: Option<f64>,
}

impl TargetFacts {
    pub fn is_empty(&self) -> bool {
        *self == TargetFacts::default()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndpointSummary {
    pub host: String,
    pub port: u16,
    pub protocol: String,
    pub tls: bool,
}

/// What the person has selected.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Selection {
    #[default]
    None,
    Target {
        target: String,
    },
    Table {
        target: String,
        database: String,
        table: String,
    },
    GraphNode {
        target: String,
        node: String,
    },
    ActivityEvent {
        id: String,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabSummary {
    pub id: TabId,
    /// The tab kind (`query`, `env_tags`, …).
    pub kind: String,
    pub title: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct OpenQuery {
    pub tab: TabId,
    pub title: String,
    /// `TargetId::key()`.
    pub target: Option<String>,
    pub target_name: Option<String>,
    pub database: Option<String>,
    /// The buffer as typed (tools redact it before it leaves).
    pub sql: String,
    /// The caret, in bytes.
    pub caret: usize,
    /// The selected byte range, when there is one.
    pub selection: Option<(usize, usize)>,
    /// The statement under the caret.
    pub cursor_statement: Option<String>,
    pub dirty: bool,
    pub file: Option<PathBuf>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ColumnSummary {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ResultError {
    pub code: Option<i32>,
    pub name: Option<String>,
    pub message: String,
    /// Byte offset into the statement.
    pub position: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ResultSummary {
    pub tab: TabId,
    pub target: Option<String>,
    /// The statement that produced it.
    pub sql: String,
    pub columns: Vec<ColumnSummary>,
    pub row_count: u64,
    /// The app capped the rows it kept.
    pub truncated: bool,
    pub elapsed_ms: u64,
    pub read_rows: Option<u64>,
    pub read_bytes: Option<u64>,
    pub memory_bytes: Option<u64>,
    pub error: Option<ResultError>,
    /// The first rows as text, cells cut (never serialized: see the module docs).
    #[serde(skip)]
    pub rows: Vec<Vec<String>>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ActivitySummary {
    /// RFC 3339.
    pub time: String,
    /// CHG-02's vocabulary: `human`, `agent:<id>`, `app:workbench`, …
    pub actor: String,
    pub target: Option<String>,
    pub kind: String,
    pub summary: String,
    /// The chctl command or SQL (redacted on the way out).
    pub command: Option<String>,
}

/// `get_schema`'s answer (from a [`crate::ContextProvider`]).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SchemaSummary {
    pub target: String,
    pub databases: Vec<DatabaseSummary>,
    /// Answered from cache because the target is idle or stopped.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stale: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
    /// DDL was asked for but more than `MAX_DDL_TABLES` tables matched: narrow the filter.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ddl_omitted: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DatabaseSummary {
    pub name: String,
    pub tables: Vec<TableSummary>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TableSummary {
    pub name: String,
    pub engine: String,
    pub rows: Option<u64>,
    pub bytes: Option<u64>,
    pub columns: Vec<ColumnSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ddl: Option<String>,
}

/// `get_lineage_summary`'s answer.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LineageSummary {
    pub target: String,
    /// Node counts by kind.
    pub counts: std::collections::BTreeMap<String, u64>,
    pub sources: Vec<String>,
    /// Materialized views: name, from, to.
    pub views: Vec<LineageView>,
    pub targets: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LineageView {
    pub name: String,
    pub from: Vec<String>,
    pub to: Vec<String>,
}

/// Milliseconds since the epoch, both ways.
mod unix_ms {
    use std::time::{Duration, SystemTime};

    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(t: &SystemTime, s: S) -> Result<S::Ok, S::Error> {
        let ms = t
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        s.serialize_u64(u64::try_from(ms).unwrap_or(u64::MAX))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<SystemTime, D::Error> {
        let ms = u64::deserialize(d)?;
        Ok(SystemTime::UNIX_EPOCH + Duration::from_millis(ms))
    }
}
