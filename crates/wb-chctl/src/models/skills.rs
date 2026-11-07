//! `clickhousectl skills --agent <id> [--global] --json` (WB-045): which skills it installed, and
//! where for each agent target. The universal `agents` target (`.agents/skills`) is always there.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SkillsReport {
    /// `project` (the cwd, without `--global` and a TTY) or `global`.
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub agents: Vec<SkillsTarget>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// One agent's install directory and what changed in it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SkillsTarget {
    pub agent: String,
    pub path: String,
    #[serde(default)]
    pub created_files: u64,
    #[serde(default)]
    pub updated_files: u64,
    #[serde(default)]
    pub unchanged_files: u64,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl SkillsReport {
    /// The install directories, in chctl's order.
    pub fn paths(&self) -> Vec<&str> {
        self.agents.iter().map(|a| a.path.as_str()).collect()
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn decodes_fixture() {
        let r: SkillsReport = crate::decode(include_str!(
            "../../../../fixtures/chctl/skills-agent-claude.json"
        ))
        .expect("decode");
        assert_eq!(r.scope, "project");
        assert_eq!(r.skills.len(), 11);
        assert!(r.skills.iter().any(|s| s == "infra-clickhouse"));
        let agents: Vec<&str> = r.agents.iter().map(|a| a.agent.as_str()).collect();
        assert_eq!(agents, ["agents", "claude"]);
        assert_eq!(
            r.paths(),
            [
                "/fixture/acme/.agents/skills",
                "/fixture/acme/.claude/skills"
            ]
        );
        assert_eq!(r.agents[1].created_files, 309);
    }

    #[test]
    fn tolerates_missing_and_new_fields() {
        let r: SkillsReport =
            crate::decode(r#"{"agents":[{"agent":"codex","path":"/p","new":true}],"v":2}"#)
                .expect("decode");
        assert!(r.skills.is_empty());
        assert_eq!(r.agents[0].created_files, 0);
        assert_eq!(r.agents[0].extra["new"], true);
        assert_eq!(r.extra["v"], 2);
    }
}
