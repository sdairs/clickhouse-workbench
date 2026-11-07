//! The environment every dock session gets (WB-045), agent and shell alike:
//!
//! | Variable | Value |
//! | --- | --- |
//! | `WB_SESSION_ID`, `CLICKHOUSECTL_SESSION` | the session's uuid (CHG-02 records it as the journal line's `session`) |
//! | `CLICKHOUSECTL_ACTOR` | `agent:<profile>` for agents; **unset** for a shell, where a person types |
//! | `WB_BRIDGE_SOCKET`, `WB_BRIDGE_SESSION`, `WB_BRIDGE_TOKEN`, `WB_BRIDGE_STDIO` | the generic contract: socket, ids, token, shim |
//! | `WB_MCP_CONFIG` | a Claude-style `mcpServers` file (ClickCode, harnesses run by hand) |
//! | `WB_CONTEXT_FILE` | the project's `.clickhouse/workbench/context.md` while it is on |
//! | `OPENCODE_CONFIG` | OpenCode only: its per-session config |
//!
//! The app's own `CLICKHOUSECTL_ACTOR=app:workbench` never reaches a session: `wb_term::child_env`
//! strips any inherited value and a shell lists it in `env_remove` too.

use std::path::Path;

use super::mcp_config::{self, Wiring};
use super::profiles::{AgentProfile, McpWiring};

pub const SESSION_ID: &str = "WB_SESSION_ID";
pub const CHCTL_SESSION: &str = "CLICKHOUSECTL_SESSION";
pub const ACTOR: &str = wb_chctl::runner::ACTOR_ENV;
pub const STDIO: &str = "WB_BRIDGE_STDIO";
pub const MCP_CONFIG: &str = "WB_MCP_CONFIG";
pub const CONTEXT_FILE: &str = "WB_CONTEXT_FILE";
pub const OPENCODE_CONFIG: &str = "OPENCODE_CONFIG";

fn path(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// The ids only: what a session gets when its config couldn't be written.
pub fn ids(p: &AgentProfile, session: &str) -> Vec<(String, String)> {
    let mut env = vec![
        (SESSION_ID.to_owned(), session.to_owned()),
        (CHCTL_SESSION.to_owned(), session.to_owned()),
    ];
    if let Some(a) = &p.actor {
        env.push((ACTOR.to_owned(), a.clone()));
    }
    env
}

/// Everything above for `p`'s session wired by `w`, files in `dir`.
pub fn session_env(p: &AgentProfile, w: &Wiring<'_>, dir: &Path) -> Vec<(String, String)> {
    let mut env = ids(p, w.session);
    env.extend(mcp_config::bridge_env(w));
    env.push((STDIO.to_owned(), path(w.shim)));
    env.push((
        MCP_CONFIG.to_owned(),
        path(&dir.join(mcp_config::GENERIC_FILE)),
    ));
    if let Some(c) = w.context_file {
        env.push((CONTEXT_FILE.to_owned(), path(c)));
    }
    if p.mcp == McpWiring::OpenCodeEnvConfig {
        env.push((
            OPENCODE_CONFIG.to_owned(),
            path(&dir.join(mcp_config::OPENCODE_FILE)),
        ));
    }
    env
}
