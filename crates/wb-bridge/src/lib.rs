//! `wb-bridge`: the agent context bridge (design/01-architecture.md, "Context bridge"; WB-044).
//!
//! A local MCP server on a unix socket (`<WB_HOME>/bridge.sock`, 0600 in a 0700 directory) that
//! agent harnesses reach through the `wb-bridge-stdio` shim. Each connection proves its peer uid
//! and sends a hello with its session's token ([`SessionTokens`]), then speaks MCP JSON-RPC 2.0,
//! one message per line ([`mcp`]).
//!
//! Read tools answer from the latest [`ContextSnapshot`] the app published; tools that need IO
//! go through [`ContextProvider`], which `wb-app` implements with wb-query (this crate depends on
//! `wb-core` only, so it cannot run chctl or SQL itself). Action tools send an
//! [`ActionRequest`] the app drains on its UI thread. Every rule about what may leave the bridge
//! lives in [`policy`].

pub mod context_file;
pub mod hello;
pub mod hooks;
pub mod mcp;
pub mod policy;
pub mod snapshot;
pub mod socket;
pub mod staged_context;
pub mod tools;

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::oneshot;
use wb_core::TargetId;

pub use hello::{Handshake, SessionInfo, SessionTokens, Token};
pub use hooks::{HookEvent, HookKind, HookNotification};
pub use snapshot::{
    ContextSnapshot, LineageSummary, OpenQuery, ResultSummary, SchemaSummary, Selection,
    TargetSummary,
};
pub use socket::{BridgeServer, StartError};
pub use staged_context::{StagedItem, StagedPrompt, stage_for_agent};

/// The environment variables the shim reads (WB-045 sets them for each session).
pub const ENV_SOCKET: &str = "WB_BRIDGE_SOCKET";
pub const ENV_SESSION: &str = "WB_BRIDGE_SESSION";
pub const ENV_TOKEN: &str = "WB_BRIDGE_TOKEN";

/// The socket's file name under the persistence root (`WB_HOME`, else `~/.clickhouse/workbench`).
pub const SOCKET_NAME: &str = "bridge.sock";

/// A terminal session's id (a uuid, minted by WB-045).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct SessionId(pub String);

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A tool error's code (WB-044's list).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    NotFound,
    TargetUnreachable,
    /// The target is idle or stopped; the bridge never wakes a Cloud service.
    TargetIdle,
    /// The feature isn't built yet.
    NotAvailable,
    /// Policy said no.
    Denied,
    InvalidArgument,
    RateLimited,
}

/// What a tool answers instead of a result: an `isError: true` result with
/// `{"code": …, "message": …}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ToolError {
    pub code: ErrorCode,
    pub message: String,
}

impl ToolError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        ToolError {
            code,
            message: message.into(),
        }
    }

    pub fn not_available(what: &str) -> Self {
        ToolError::new(
            ErrorCode::NotAvailable,
            format!("{what} is not available in this build of ClickHouse Workbench yet"),
        )
    }

    pub fn to_json(&self) -> Value {
        json!({ "code": self.code, "message": self.message })
    }
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.to_json()["code"], self.message)
    }
}

/// The IO the bridge can ask the app for. Read methods only: there is no way through this trait
/// to run a statement of the caller's choosing, chctl, or a lifecycle action.
#[async_trait]
pub trait ContextProvider: Send + Sync {
    /// The target's databases, tables and columns (`ddl`: with `create_table_query`).
    async fn schema(
        &self,
        t: &TargetId,
        db: Option<&str>,
        ddl: bool,
    ) -> Result<SchemaSummary, ToolError>;

    /// The target's lineage, summarised.
    async fn lineage(&self, t: &TargetId, db: Option<&str>) -> Result<LineageSummary, ToolError>;

    /// A schema fetched earlier, for a target that is idle or stopped now (never wakes it).
    fn cached_schema(&self, _t: &TargetId, _db: Option<&str>) -> Option<SchemaSummary> {
        None
    }
}

/// One side of `show_diff`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffSide {
    /// A schema object on a target (WB-039's compare).
    Schema {
        target: TargetId,
        database: Option<String>,
        object: Option<String>,
    },
    /// A text, shown in a text diff tab.
    Text { text: String, title: Option<String> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffRequest {
    pub left: DiffSide,
    pub right: DiffSide,
}

/// A UI-only action an agent asked for. None of them runs anything.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BridgeAction {
    /// Opens a query tab with `sql` in it; never runs it.
    OpenQueryTab {
        target: TargetId,
        sql: String,
        title: Option<String>,
    },
    FocusTarget(TargetId),
    ShowLineage {
        target: TargetId,
        database: Option<String>,
        node: Option<String>,
    },
    ShowDiff(DiffRequest),
}

/// What the app answers an action with.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActionReply {
    /// The tab it opened (`TabId::key()`).
    pub tab: Option<String>,
}

/// An action on its way to the UI thread, with where to send the answer.
#[derive(Debug)]
pub struct ActionRequest {
    pub session: SessionId,
    /// The session's label for the toast ("claude · acme").
    pub label: String,
    pub action: BridgeAction,
    pub reply: oneshot::Sender<Result<ActionReply, ToolError>>,
}

/// Everything a connection needs, shared by all of them.
#[derive(Clone)]
pub struct Shared {
    pub snap: tokio::sync::watch::Receiver<Arc<ContextSnapshot>>,
    pub provider: Arc<dyn ContextProvider>,
    pub actions: tokio::sync::mpsc::Sender<ActionRequest>,
    pub sessions: SessionTokens,
}
