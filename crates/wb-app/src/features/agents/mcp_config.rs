//! Per-session MCP wiring (WB-045): the session's private directory, the config files in it, and
//! the argv each harness is started with. Nothing here touches the person's own harness config
//! (`~/.claude.json`, `~/.codex/config.toml`, OpenCode's global config).
//!
//! `$TMPDIR/chwb-sessions/<session-id>/` (0700, the root too) holds, each 0600:
//!
//! - `mcp.json`: Claude Code's `--mcp-config`, `{"mcpServers":{"clickhouse_workbench":{"type":"stdio",
//!   "command":"<shim>","args":[],"env":{WB_BRIDGE_*}}}}`, without `--strict-mcp-config`;
//! - `workbench-mcp.json`: the same, for the generic contract (`WB_MCP_CONFIG`);
//! - `opencode.json`: `{"mcp":{"clickhouse_workbench":{"type":"local","command":["<shim>"],
//!   "environment":{…},"enabled":true}}}`, which `OPENCODE_CONFIG` merges over the person's;
//! - `owner`: the app's pid, so a second instance's sweep leaves this one's sessions alone.
//!
//! Codex takes `-c` overrides whose values parse as TOML. The directory goes when the session
//! ends; at start the app sweeps directories whose owner isn't running.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use wb_term::SpawnSpec;

use super::env;
use super::profiles::{AgentProfile, McpWiring};
use crate::features::terminal::profiles::spawn_spec;

/// The server's name in every config (Claude's tool prefix is `mcp__clickhouse_workbench`).
pub const SERVER: &str = "clickhouse_workbench";
pub const CLAUDE_FILE: &str = "mcp.json";
/// Claude Code's ephemeral per-session `--settings` file wiring `wb-bridge-hook` (D-22 Layer 3).
pub const CLAUDE_SETTINGS_FILE: &str = "claude-settings.json";
pub const GENERIC_FILE: &str = "workbench-mcp.json";
pub const OPENCODE_FILE: &str = "opencode.json";
pub const OWNER_FILE: &str = "owner";
/// The hook forwarder binary sitting alongside `wb-bridge-stdio`.
pub const HOOK_BIN: &str = "wb-bridge-hook";
/// The sessions root under `$TMPDIR`.
pub const ROOT: &str = "chwb-sessions";

/// What a session's wiring names: the bridge's socket (absent when there is no home for it), the
/// session and its token, the shim, and the context file while it is on.
#[derive(Clone, Copy, Debug)]
pub struct Wiring<'a> {
    pub session: &'a str,
    pub token: &'a str,
    pub socket: Option<&'a Path>,
    pub shim: &'a Path,
    pub context_file: Option<&'a Path>,
}

/// Where a session starts: the login shell and the cwd.
#[derive(Clone, Copy, Debug)]
pub struct Place<'a> {
    pub shell: &'a Path,
    pub cwd: &'a Path,
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// `WB_BRIDGE_SOCKET`, `WB_BRIDGE_SESSION`, `WB_BRIDGE_TOKEN`: what the shim reads.
pub fn bridge_env(w: &Wiring<'_>) -> Vec<(String, String)> {
    let mut v = Vec::new();
    if let Some(sock) = w.socket {
        v.push((wb_bridge::ENV_SOCKET.to_owned(), s(sock)));
    }
    v.push((wb_bridge::ENV_SESSION.to_owned(), w.session.to_owned()));
    v.push((wb_bridge::ENV_TOKEN.to_owned(), w.token.to_owned()));
    v
}

fn env_object(w: &Wiring<'_>) -> Value {
    Value::Object(
        bridge_env(w)
            .into_iter()
            .map(|(k, v)| (k, Value::String(v)))
            .collect(),
    )
}

/// Claude Code's (and the generic contract's) `mcpServers` file.
pub fn claude_json(w: &Wiring<'_>) -> Value {
    json!({ "mcpServers": { SERVER: {
        "type": "stdio",
        "command": s(w.shim),
        "args": [],
        "env": env_object(w),
    }}})
}

/// Resolves the `wb-bridge-hook` binary next to `shim` (`wb-bridge-stdio`), falling back to
/// `current_exe()`'s directory (and its parent for `target/<profile>/deps/` test binaries).
pub fn locate_hook_bin(shim: &Path) -> PathBuf {
    if let Some(dir) = shim.parent()
        && !dir.as_os_str().is_empty()
    {
        let sibling = dir.join(HOOK_BIN);
        if sibling.exists() || !shim.exists() {
            return sibling;
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let here = dir.join(HOOK_BIN);
        if here.exists() {
            return here;
        }
        if let Some(up) = dir.parent() {
            let up_bin = up.join(HOOK_BIN);
            if up_bin.exists() {
                return up_bin;
            }
        }
    }
    shim.parent()
        .filter(|d| !d.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from(HOOK_BIN), |d| d.join(HOOK_BIN))
}

/// Claude Code's ephemeral `--settings` JSON wiring `PreToolUse`, `PostToolUse`, `Notification`,
/// and `Stop` hooks to `wb-bridge-hook` inside the session's private temp dir (never touching
/// `~/.claude/`).
pub fn claude_hooks_settings_json(hook_bin: &Path) -> Value {
    let bin = wb_chctl::invocation::shell_quote(&s(hook_bin));
    let cmd = |event: &str| format!("{bin} --harness claude-code --event {event}");
    let matched = |event: &str| {
        json!([{
            "matcher": "*",
            "hooks": [{
                "type": "command",
                "command": cmd(event),
            }],
        }])
    };
    let unmatched = |event: &str| {
        json!([{
            "hooks": [{
                "type": "command",
                "command": cmd(event),
            }],
        }])
    };
    json!({
        "hooks": {
            "PreToolUse": matched("PreToolUse"),
            "PostToolUse": matched("PostToolUse"),
            "Notification": matched("Notification"),
            "Stop": unmatched("Stop"),
        }
    })
}

/// OpenCode's per-session config.
pub fn opencode_json(w: &Wiring<'_>) -> Value {
    json!({ "mcp": { SERVER: {
        "type": "local",
        "command": [s(w.shim)],
        "environment": env_object(w),
        "enabled": true,
    }}})
}

/// A TOML basic string (quotes and escapes).
fn toml_str(v: &str) -> String {
    toml::Value::String(v.to_owned()).to_string()
}

/// Codex's `-c` overrides: the server's command and its env as an inline TOML table.
pub fn codex_overrides(w: &Wiring<'_>) -> Vec<String> {
    let table: Vec<String> = bridge_env(w)
        .into_iter()
        .map(|(k, v)| format!("{k}={}", toml_str(&v)))
        .collect();
    vec![
        "-c".to_owned(),
        format!("mcp_servers.{SERVER}.command={}", toml_str(&s(w.shim))),
        "-c".to_owned(),
        format!("mcp_servers.{SERVER}.env={{{}}}", table.join(",")),
    ]
}

/// `$TMPDIR/chwb-sessions`.
pub fn sessions_root() -> PathBuf {
    std::env::temp_dir().join(ROOT)
}

#[cfg(unix)]
fn set_mode(p: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(p, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_: &Path, _: u32) -> io::Result<()> {
    Ok(())
}

/// Creates `<root>/<session>/` (0700, `root` 0700 too) with an `owner` file naming this app.
pub fn create_dir(root: &Path, session: &str) -> io::Result<PathBuf> {
    if session.is_empty() || session.contains(['/', '\\']) || session.starts_with('.') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "bad session id",
        ));
    }
    fs::create_dir_all(root)?;
    set_mode(root, 0o700)?;
    let dir = root.join(session);
    fs::create_dir_all(&dir)?;
    set_mode(&dir, 0o700)?;
    write_private(
        &dir.join(OWNER_FILE),
        std::process::id().to_string().as_bytes(),
    )?;
    Ok(dir)
}

/// Writes `bytes` to `path` with mode 0600 (set before anything is written).
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    set_mode(path, 0o600)?;
    f.write_all(bytes)?;
    f.flush()
}

fn write_json(path: &Path, v: &Value) -> io::Result<()> {
    let text = serde_json::to_vec_pretty(v).map_err(io::Error::other)?;
    write_private(path, &text)
}

/// Removes a session's directory (gone already is fine).
pub fn remove_dir(dir: &Path) -> io::Result<()> {
    match fs::remove_dir_all(dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Removes every session directory under `root` that isn't `live` and whose owner (the app pid
/// in its `owner` file) is this process or not running. Returns what it removed.
pub fn sweep(
    root: &Path,
    live: impl Fn(&str) -> bool,
    owner_running: impl Fn(u32) -> bool,
) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let me = std::process::id();
    let mut gone = Vec::new();
    for e in entries.flatten() {
        let path = e.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
            continue;
        };
        if !path.is_dir() || live(&name) {
            continue;
        }
        let owner = fs::read_to_string(path.join(OWNER_FILE))
            .ok()
            .and_then(|o| o.trim().parse::<u32>().ok());
        if let Some(pid) = owner
            && pid != me
            && owner_running(pid)
        {
            continue;
        }
        if remove_dir(&path).is_ok() {
            gone.push(path);
        }
    }
    gone
}

/// Writes `p`'s config files into `dir` and returns how its session starts: argv through the
/// login shell (`$SHELL -l -c 'exec …'`, WB-042's `spawn_spec`), and the environment.
pub fn launch_spec(
    p: &AgentProfile,
    w: &Wiring<'_>,
    at: &Place<'_>,
    dir: &Path,
) -> io::Result<SpawnSpec> {
    let mcp = claude_json(w);
    write_json(&dir.join(CLAUDE_FILE), &mcp)?;
    write_json(&dir.join(GENERIC_FILE), &mcp)?;
    write_json(&dir.join(OPENCODE_FILE), &opencode_json(w))?;
    let mut args: Vec<String> = match p.mcp {
        McpWiring::ClaudeConfigFile => {
            let settings_path = dir.join(CLAUDE_SETTINGS_FILE);
            let hook_bin = locate_hook_bin(w.shim);
            write_json(&settings_path, &claude_hooks_settings_json(&hook_bin))?;
            let mut a = vec![
                "--mcp-config".to_owned(),
                s(&dir.join(CLAUDE_FILE)),
                "--settings".to_owned(),
                s(&settings_path),
            ];
            if p.preapprove {
                a.extend(["--allowedTools".to_owned(), format!("mcp__{SERVER}")]);
            }
            a
        }
        McpWiring::CodexOverrides => codex_overrides(w),
        McpWiring::OpenCodeEnvConfig => vec!["--standalone".to_owned()],
        McpWiring::Generic => Vec::new(),
    };
    args.extend(p.extra_args.iter().cloned());
    let tp = crate::features::terminal::profiles::TerminalProfile {
        args,
        ..p.terminal_profile()
    };
    let mut spec = spawn_spec(&tp, at.shell, at.cwd, &env::session_env(p, w, dir));
    if !p.is_agent() {
        spec.env_remove.push(env::ACTOR.to_owned());
    }
    Ok(spec)
}
