//! The local ClickHouse server lifecycle commands' JSON (WB-013), all run with cwd = the project:
//!
//! - `local clickhouse start [NAME] [-v V] [--http-port P] [--tcp-port P] [--config N] --json
//!   [-- ARGS]` → [`ServerStart`] `{ name, pid, http_port, tcp_port, version }`.
//! - `local clickhouse configs --json` → [`ServerConfigs`] `{ dir, configs[] }`.
//! - `local clickhouse stop NAME [--global --project P] --json` → [`ServerStop`]
//!   `{ name, already_stopped, selection? }`.
//! - `local clickhouse stop-all [--global] --json` → [`ServerStopAll`] `{ servers[]{ name,
//!   engine, version?, stopped, error? } }`. It exits 0 even when an entry failed to stop.
//! - `local clickhouse remove NAME --json` → [`ServerRemove`] `{ name, selection? }`.
//! - `local clickhouse dotenv NAME [--local] [--user U] [--database D] --json` →
//!   [`ServerDotenv`] `{ file, server, vars[]{ key, value } }`.
//!
//! Failures are the usual envelope on stderr; callers branch on its `code` only.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// `local clickhouse start … --json`: the server that is now running.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ServerStart {
    pub name: String,
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub http_port: Option<u16>,
    #[serde(default)]
    pub tcp_port: Option<u16>,
    /// The exact build it runs (`26.9.1.1312`).
    #[serde(default)]
    pub version: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// `local clickhouse configs --json`: the config directory and the names `--config` accepts.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ServerConfigs {
    #[serde(default)]
    pub dir: String,
    #[serde(default)]
    pub configs: Vec<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// `local clickhouse stop NAME --json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ServerStop {
    pub name: String,
    /// The server existed but was already stopped (an idempotent no-op).
    #[serde(default)]
    pub already_stopped: bool,
    /// `explicit` or `implicit` (chctl chose the server).
    #[serde(default)]
    pub selection: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// `local clickhouse stop-all [--global] --json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ServerStopAll {
    #[serde(default)]
    pub servers: Vec<StopAllEntry>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// One server `stop-all` tried to stop.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StopAllEntry {
    pub name: String,
    /// `clickhouse` or `postgres`.
    #[serde(default)]
    pub engine: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub stopped: bool,
    /// Why it did not stop.
    #[serde(default)]
    pub error: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl ServerStopAll {
    /// The entries that did not stop.
    pub fn failed(&self) -> impl Iterator<Item = &StopAllEntry> {
        self.servers.iter().filter(|e| !e.stopped)
    }

    /// How many stopped.
    pub fn stopped(&self) -> usize {
        self.servers.iter().filter(|e| e.stopped).count()
    }
}

/// `local clickhouse remove NAME --json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ServerRemove {
    pub name: String,
    #[serde(default)]
    pub selection: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// `local clickhouse dotenv NAME … --json`: the file it wrote (relative to the project) and the
/// variables it set there.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ServerDotenv {
    pub file: String,
    #[serde(default)]
    pub server: String,
    #[serde(default)]
    pub vars: Vec<DotenvVar>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DotenvVar {
    pub key: String,
    #[serde(default)]
    pub value: String,
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    fn fixture<T: serde::de::DeserializeOwned>(name: &str) -> T {
        let path = crate::fake::fixtures_dir().join("chctl").join(name);
        let src = std::fs::read_to_string(&path).expect("read fixture");
        crate::decode(&src).expect("decode")
    }

    #[test]
    fn decodes_a_start() {
        let s: ServerStart = fixture("local-clickhouse-start.dev.json");
        assert_eq!(s.name, "dev");
        assert_eq!(s.pid, Some(5252));
        assert_eq!((s.http_port, s.tcp_port), (Some(8124), Some(9001)));
        assert_eq!(s.version.as_deref(), Some("26.9.1.1312"));
    }

    #[test]
    fn decodes_configs() {
        let c: ServerConfigs = fixture("local-clickhouse-configs.json");
        assert!(c.dir.ends_with("/.clickhouse/configs"));
        assert_eq!(c.configs, ["low-memory.xml", "query-log.yaml"]);
    }

    #[test]
    fn decodes_stops() {
        let s: ServerStop = fixture("local-clickhouse-stop.stopped.json");
        assert_eq!(s.name, "default");
        assert!(!s.already_stopped);
        assert_eq!(s.selection.as_deref(), Some("explicit"));
        let a: ServerStop = fixture("local-clickhouse-stop.already.json");
        assert!(a.already_stopped);
    }

    #[test]
    fn decodes_a_partial_stop_all() {
        let s: ServerStopAll = fixture("local-clickhouse-stop-all.partial.json");
        assert_eq!(s.servers.len(), 2);
        assert_eq!(s.stopped(), 1);
        let failed: Vec<&StopAllEntry> = s.failed().collect();
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].name, "dev");
        assert!(failed[0].error.as_deref().is_some_and(|e| !e.is_empty()));
    }

    #[test]
    fn decodes_remove_and_dotenv() {
        let r: ServerRemove = fixture("local-clickhouse-remove.json");
        assert_eq!(r.name, "test");
        let d: ServerDotenv = fixture("local-clickhouse-dotenv.json");
        assert_eq!(d.file, ".env.local");
        assert_eq!(d.server, "default");
        let keys: Vec<&str> = d.vars.iter().map(|v| v.key.as_str()).collect();
        assert_eq!(
            keys,
            ["CLICKHOUSE_HOST", "CLICKHOUSE_PORT", "CLICKHOUSE_HTTP_PORT"]
        );
        assert!(!keys.contains(&"CLICKHOUSE_PASSWORD"));
    }

    #[test]
    fn tolerates_unknown_and_missing_fields() {
        let s: ServerStart = crate::decode(r#"{"name":"x","uptime":3}"#).expect("decode");
        assert_eq!(s.pid, None);
        assert!(s.extra.contains_key("uptime"));
        let a: ServerStopAll = crate::decode(r#"{"servers":[{"name":"y"}]}"#).expect("decode");
        assert_eq!(a.failed().count(), 1);
    }
}
