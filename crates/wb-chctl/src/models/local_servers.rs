//! `local clickhouse list [--global] --json` and `local postgres list --json`: one shape for all
//! three (design/03-chctl-contract.md). `engine` tells ClickHouse and Postgres entries apart.
//!
//! Stopped ClickHouse servers omit `version`, ports and `pid`; Postgres entries keep `version`
//! (the image tag, `postgres:18`) and `tcp_port`. `--global` lists running ClickHouse servers
//! only, each with `project`, and has no `project_scope`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ServerList {
    #[serde(default)]
    pub servers: Vec<ServerEntry>,
    #[serde(default)]
    pub total_servers: usize,
    #[serde(default)]
    pub total_running_servers: usize,
    #[serde(default)]
    pub project_scope: Option<ProjectScope>,
    #[serde(default)]
    pub guidance: Vec<ListGuidance>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ServerEntry {
    /// The display name. For Postgres this is the friendly name; the on-disk key is
    /// `<name>-pg<major>` (`wb_core::map::pg_key`).
    pub name: String,
    #[serde(default)]
    pub running: bool,
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub http_port: Option<u16>,
    #[serde(default)]
    pub tcp_port: Option<u16>,
    /// Set by `--global` only.
    #[serde(default)]
    pub project: Option<String>,
    /// `"clickhouse"` or `"postgres"`; older chctl builds omit it (ClickHouse only).
    #[serde(default = "clickhouse")]
    pub engine: String,
    #[serde(default)]
    pub container_id: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn clickhouse() -> String {
    "clickhouse".to_owned()
}

/// Where chctl looked: `{kind, path, parent_projects_searched}`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ProjectScope {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub parent_projects_searched: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// One `guidance[]` hint: `{action, message, command?}`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ListGuidance {
    #[serde(default)]
    pub action: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> ServerList {
        let path = crate::fake::fixtures_dir().join("chctl").join(name);
        let src = std::fs::read_to_string(&path).expect("read fixture");
        crate::decode(&src).expect("decode")
    }

    #[test]
    fn decodes_empty_clickhouse_list() {
        let l = fixture("local-clickhouse-list.empty.json");
        assert!(l.servers.is_empty());
        assert_eq!(l.total_servers, 0);
        let scope = l.project_scope.expect("scope");
        assert_eq!(scope.kind, "exact_current_project");
        assert_eq!(l.guidance.len(), 3);
        assert_eq!(
            l.guidance[2].command.as_deref(),
            Some("clickhousectl local clickhouse list --global")
        );
    }

    #[test]
    fn decodes_populated_clickhouse_list() {
        let l = fixture("local-clickhouse-list.populated.json");
        assert_eq!(l.servers.len(), 2);
        let d = &l.servers[0];
        assert_eq!(
            (d.name.as_str(), d.running, d.pid, d.http_port, d.tcp_port),
            ("default", true, Some(4242), Some(8123), Some(9000))
        );
        assert_eq!(d.engine, "clickhouse");
        let dev = &l.servers[1];
        assert!(!dev.running);
        assert_eq!((dev.version.as_deref(), dev.pid), (None, None));
        assert_eq!(l.total_running_servers, 1);
    }

    #[test]
    fn decodes_populated_postgres_list() {
        let l = fixture("local-postgres-list.populated.json");
        let pg = &l.servers[0];
        assert_eq!(pg.engine, "postgres");
        assert_eq!(pg.version.as_deref(), Some("postgres:18"));
        assert_eq!(pg.tcp_port, Some(5432));
        assert_eq!(pg.container_id.as_deref(), Some("0123456789ab"));
        assert!(fixture("local-postgres-list.empty.json").servers.is_empty());
    }

    #[test]
    fn decodes_global_list() {
        let l = fixture("local-clickhouse-list-global.populated.json");
        assert!(l.project_scope.is_none());
        assert_eq!(l.servers[0].project.as_deref(), Some("/home/user/acme"));
    }

    #[test]
    fn tolerates_unknown_fields_and_missing_engine() {
        let l: ServerList = crate::decode(
            r#"{"servers":[{"name":"a","running":true,"uptime_s":3}],"total_servers":1,
                "total_running_servers":1,"warnings":[]}"#,
        )
        .expect("decode");
        assert_eq!(l.servers[0].engine, "clickhouse");
        assert_eq!(l.servers[0].extra["uptime_s"], 3);
        assert!(l.extra.contains_key("warnings"));
    }
}
