//! The agent profiles (WB-045): ClickCode, Claude Code, Codex, OpenCode and the Shell, what each
//! runs, how its MCP config reaches the context bridge, which `clickhousectl skills --agent` id it
//! takes, and the actor its chctl runs are recorded as. Registered into WB-042's
//! `ProfileRegistry` as `kind: Agent` (the Shell is WB-042's own login profile).
//!
//! People change a profile in `settings.toml`, never in their harness's own config:
//!
//! ```toml
//! [terminal.agents.claude-code]
//! binary = "/opt/homebrew/bin/claude"  # default: the harness's name on the login PATH
//! args = ["--model", "opus"]           # appended after the wiring
//! preapprove_bridge_tools = true       # Claude Code: --allowedTools mcp__clickhouse_workbench
//! waiting_hint = '^\s*>\s'             # the cursor row's "waiting for input" regex ("" = none)
//! ```

use regex::Regex;

use crate::features::terminal::profiles::{
    CwdRule, LOGIN, ProfileId, ProfileKind, TerminalProfile,
};

/// How a harness gets the bridge in its MCP config.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpWiring {
    /// `--mcp-config <dir>/mcp.json` (no `--strict-mcp-config`: the person's servers still load).
    ClaudeConfigFile,
    /// `-c mcp_servers.clickhouse_workbench.…` overrides; `~/.codex/config.toml` is never edited.
    CodexOverrides,
    /// `OPENCODE_CONFIG=<dir>/opencode.json`, which OpenCode merges over the person's config.
    OpenCodeEnvConfig,
    /// Only the environment (`WB_MCP_CONFIG`, `WB_BRIDGE_*`): ClickCode (D-17), the Shell and
    /// profiles from `settings.toml`.
    Generic,
}

/// One launchable profile.
#[derive(Clone, Debug)]
pub struct AgentProfile {
    /// The WB-042 profile id (`claude-code`; the Shell is `login`). Never contains `/`.
    pub id: String,
    pub name: String,
    /// What to run, looked up on the login shell's PATH; empty runs the login shell itself.
    pub binary: String,
    /// `clickhousectl skills --agent <id>`; `None` offers no skills.
    pub skills_agent: Option<&'static str>,
    /// `CLICKHOUSECTL_ACTOR`: `agent:<id>` for agents, `None` (unset) for a shell, where a person
    /// types.
    pub actor: Option<String>,
    pub mcp: McpWiring,
    /// Matches the cursor row while the harness waits for input.
    pub waiting_hint: Option<Regex>,
    /// Appended after the wiring's own arguments.
    pub extra_args: Vec<String>,
    /// Claude Code: `--allowedTools mcp__clickhouse_workbench`.
    pub preapprove: bool,
    /// Where "How to install" goes.
    pub install_url: Option<&'static str>,
}

impl AgentProfile {
    /// An agent profile: actor `agent:<id>`, the generic wiring, nothing else.
    fn agent(id: &str, name: &str, binary: &str) -> AgentProfile {
        AgentProfile {
            id: id.to_owned(),
            name: name.to_owned(),
            binary: binary.to_owned(),
            skills_agent: None,
            actor: Some(format!("agent:{id}")),
            mcp: McpWiring::Generic,
            waiting_hint: None,
            extra_args: Vec::new(),
            preapprove: false,
            install_url: None,
        }
    }

    /// Whether it is an agent (the Shell isn't).
    pub fn is_agent(&self) -> bool {
        self.actor.is_some()
    }

    /// Whether launching it needs its binary found first.
    pub fn needs_binary(&self) -> bool {
        !self.binary.is_empty()
    }

    /// The profile WB-042 registers and lists.
    pub fn terminal_profile(&self) -> TerminalProfile {
        TerminalProfile {
            id: ProfileId::new(self.id.clone()),
            name: self.name.clone(),
            program: self.binary.clone(),
            args: self.extra_args.clone(),
            env: Vec::new(),
            cwd_rule: CwdRule::Project,
            icon: None,
            kind: if self.is_agent() {
                ProfileKind::Agent
            } else {
                ProfileKind::Shell
            },
        }
    }
}

/// Claude Code's input box: the line the cursor sits on while it waits (`│ > `).
pub const CLAUDE_HINT: &str = r"^\s*│?\s*>\s";

/// The built-ins, in menu order.
pub fn builtins() -> Vec<AgentProfile> {
    let clickcode = AgentProfile {
        skills_agent: Some("agents"),
        ..AgentProfile::agent("clickcode", "ClickCode", "clickcode")
    };
    let claude = AgentProfile {
        skills_agent: Some("claude"),
        mcp: McpWiring::ClaudeConfigFile,
        waiting_hint: Regex::new(CLAUDE_HINT).ok(),
        install_url: Some("https://docs.claude.com/en/docs/claude-code/setup"),
        ..AgentProfile::agent("claude-code", "Claude Code", "claude")
    };
    let codex = AgentProfile {
        skills_agent: Some("codex"),
        mcp: McpWiring::CodexOverrides,
        install_url: Some("https://github.com/openai/codex#quickstart"),
        ..AgentProfile::agent("codex", "Codex", "codex")
    };
    let opencode = AgentProfile {
        skills_agent: Some("opencode"),
        mcp: McpWiring::OpenCodeEnvConfig,
        install_url: Some("https://opencode.ai/docs/"),
        ..AgentProfile::agent("opencode", "OpenCode", "opencode")
    };
    let shell = AgentProfile {
        actor: None,
        ..AgentProfile::agent(LOGIN, "Shell", "")
    };
    vec![clickcode, claude, codex, opencode, shell]
}

/// The built-ins with `[terminal.agents.<id>]` from `settings.toml` applied; returns why entries
/// were skipped.
pub fn with_settings(extra: &toml::Table) -> (Vec<AgentProfile>, Vec<String>) {
    let mut list = builtins();
    let mut skipped = Vec::new();
    let Some(t) = extra
        .get("terminal")
        .and_then(|t| t.get("agents"))
        .and_then(|a| a.as_table())
    else {
        return (list, skipped);
    };
    for (id, v) in t {
        let Some(p) = list.iter_mut().find(|p| &p.id == id) else {
            skipped.push(format!("terminal.agents.{id}: no such agent profile"));
            continue;
        };
        if let Err(e) = apply(p, v) {
            skipped.push(format!("terminal.agents.{id}: {e}"));
        }
    }
    (list, skipped)
}

fn apply(p: &mut AgentProfile, v: &toml::Value) -> Result<(), String> {
    let t = v.as_table().ok_or("not a table")?;
    if let Some(b) = t.get("binary") {
        let b = b.as_str().ok_or("binary is not a string")?;
        if !b.trim().is_empty() && p.needs_binary() {
            p.binary = b.trim().to_owned();
        }
    }
    if let Some(a) = t.get("args") {
        p.extra_args = a
            .as_array()
            .ok_or("args is not a list")?
            .iter()
            .map(|x| x.as_str().map(str::to_owned).ok_or("args must be strings"))
            .collect::<Result<_, _>>()?;
    }
    if let Some(x) = t.get("preapprove_bridge_tools") {
        p.preapprove = x.as_bool().ok_or("preapprove_bridge_tools is not a bool")?;
    }
    if let Some(h) = t.get("waiting_hint") {
        let h = h.as_str().ok_or("waiting_hint is not a string")?;
        p.waiting_hint = if h.is_empty() {
            None
        } else {
            Some(Regex::new(h).map_err(|e| format!("waiting_hint: {e}"))?)
        };
    }
    Ok(())
}

/// The agent profile behind a WB-042 profile: a built-in by id, else (a shell, a profile from
/// `[[terminal.profiles]]`) the generic wiring, an actor for `kind = "agent"` and none for a
/// shell.
pub fn for_terminal(tp: &TerminalProfile, agents: &[AgentProfile]) -> AgentProfile {
    if let Some(p) = agents.iter().find(|p| p.id == tp.id.as_str()) {
        return p.clone();
    }
    let mut p = AgentProfile::agent(tp.id.as_str(), &tp.name, &tp.program);
    p.extra_args = tp.args.clone();
    if tp.kind == ProfileKind::Shell {
        p.actor = None;
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_cover_the_five_profiles() {
        let b = builtins();
        let ids: Vec<&str> = b.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(
            ids,
            ["clickcode", "claude-code", "codex", "opencode", "login"]
        );
        let actors: Vec<Option<&str>> = b.iter().map(|p| p.actor.as_deref()).collect();
        assert_eq!(
            actors,
            [
                Some("agent:clickcode"),
                Some("agent:claude-code"),
                Some("agent:codex"),
                Some("agent:opencode"),
                None
            ]
        );
        let skills: Vec<Option<&str>> = b.iter().map(|p| p.skills_agent).collect();
        assert_eq!(
            skills,
            [
                Some("agents"),
                Some("claude"),
                Some("codex"),
                Some("opencode"),
                None
            ]
        );
        assert_eq!(b[1].terminal_profile().kind, ProfileKind::Agent);
        assert_eq!(b[4].terminal_profile().kind, ProfileKind::Shell);
        let hint = b[1]
            .waiting_hint
            .as_ref()
            .map(|r| r.is_match("│ > ") && r.is_match("> "));
        assert_eq!(hint, Some(true));
    }

    #[test]
    fn settings_override_binary_args_and_preapproval() {
        let extra: toml::Table = toml::from_str(
            r#"
            [terminal.agents.claude-code]
            binary = "/opt/tools/claude"
            args = ["--model", "opus"]
            preapprove_bridge_tools = true
            waiting_hint = ""

            [terminal.agents.nope]
            binary = "x"

            [terminal.agents.codex]
            waiting_hint = "("
            "#,
        )
        .unwrap_or_else(|e| panic!("toml: {e}"));
        let (list, skipped) = with_settings(&extra);
        assert_eq!(skipped.len(), 2, "{skipped:?}");
        let c = &list[1];
        assert_eq!(c.binary, "/opt/tools/claude");
        assert_eq!(c.extra_args, ["--model", "opus"]);
        assert!(c.preapprove);
        assert!(c.waiting_hint.is_none());
    }

    #[test]
    fn other_terminal_profiles_get_the_generic_wiring() {
        let agents = builtins();
        let login = for_terminal(&TerminalProfile::login(), &agents);
        assert_eq!((login.id.as_str(), login.actor), ("login", None));
        let zsh = for_terminal(
            &TerminalProfile::shell("zsh", std::path::Path::new("/bin/zsh")),
            &agents,
        );
        assert_eq!((zsh.mcp, zsh.actor), (McpWiring::Generic, None));
        let custom = TerminalProfile {
            id: ProfileId::new("aider"),
            program: "aider".into(),
            args: vec!["--yes".into()],
            kind: ProfileKind::Agent,
            ..TerminalProfile::login()
        };
        let a = for_terminal(&custom, &agents);
        assert_eq!(a.actor.as_deref(), Some("agent:aider"));
        assert_eq!(a.extra_args, ["--yes"]);
        assert_eq!(a.skills_agent, None);
    }
}
