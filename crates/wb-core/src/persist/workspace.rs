//! `workspace.json`: the window as the person left it (WB-007).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::paths::FileKind;
use super::versioned::Versioned;

/// `workspace.json`, version 1.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkspaceFile {
    pub version: u32,
    /// WB-003's `ShellSnapshot`, stored as it comes: tabs, panes and dock.
    pub shell: serde_json::Value,
    /// WB-011's open projects.
    pub open_projects: Vec<PathBuf>,
    /// The last selected target, as `TargetId::key()`.
    pub last_target: Option<String>,
    /// Keys this build doesn't know (and owners' sections, such as WB-011's `projects`).
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl Default for WorkspaceFile {
    fn default() -> Self {
        WorkspaceFile {
            version: WorkspaceFile::CURRENT,
            shell: serde_json::Value::Null,
            open_projects: Vec::new(),
            last_target: None,
            extra: serde_json::Map::new(),
        }
    }
}

impl Versioned for WorkspaceFile {
    const CURRENT: u32 = 1;
    const KIND: FileKind = FileKind::Workspace;
}
