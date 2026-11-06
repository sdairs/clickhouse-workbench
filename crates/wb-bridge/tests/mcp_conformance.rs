//! WB-044's MCP conformance test: a bridge on a temp-dir socket over a fixture snapshot, driven
//! through the real `wb-bridge-stdio` shim as a subprocess over stdio, the way a harness would:
//! `initialize` → `notifications/initialized` → `tools/list` (12 tools, schemas checked as JSON
//! Schema) → every tool called once. Also: the shim's "not running" exit, and that the socket
//! lives under the test's own directory, never the real `~/.clickhouse/workbench`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};
use wb_bridge::snapshot::*;
use wb_bridge::{
    ActionReply, BridgeServer, ContextProvider, ENV_SESSION, ENV_SOCKET, ENV_TOKEN, SessionId,
    SessionTokens, ToolError,
};
use wb_core::TargetId;

const SHIM: &str = env!("CARGO_BIN_EXE_wb-bridge-stdio");

struct Provider;

#[async_trait]
impl ContextProvider for Provider {
    async fn schema(
        &self,
        t: &TargetId,
        _: Option<&str>,
        _: bool,
    ) -> Result<SchemaSummary, ToolError> {
        Ok(SchemaSummary {
            target: t.key(),
            databases: vec![DatabaseSummary {
                name: "default".into(),
                tables: vec![TableSummary {
                    name: "events".into(),
                    engine: "MergeTree".into(),
                    rows: Some(10),
                    bytes: Some(1024),
                    columns: vec![ColumnSummary {
                        name: "id".into(),
                        ty: "UInt64".into(),
                    }],
                    ddl: None,
                }],
            }],
            ..SchemaSummary::default()
        })
    }

    async fn lineage(&self, _: &TargetId, _: Option<&str>) -> Result<LineageSummary, ToolError> {
        Err(ToolError::not_available("Lineage (WB-035)"))
    }
}

fn snapshot() -> ContextSnapshot {
    let def = TargetId::LocalClickHouse {
        project: PathBuf::from("/fixture/acme"),
        name: "default".into(),
    };
    let t = TargetSummary {
        id: def.key(),
        name: "default".into(),
        engine: "clickhouse".into(),
        location: "local".into(),
        env: "dev".into(),
        status: "running".into(),
        version: Some("25.8.1".into()),
        endpoints: vec![EndpointSummary {
            host: "localhost".into(),
            port: 8123,
            protocol: "http".into(),
            tls: false,
        }],
        chctl: vec!["clickhousectl local client default  # in /fixture/acme".into()],
        facts: TargetFacts::default(),
    };
    ContextSnapshot {
        app_version: "0.0.1".into(),
        project: Some(PathBuf::from("/fixture/acme")),
        active_target: Some(t.clone()),
        selection: Selection::Target {
            target: t.id.clone(),
        },
        tabs: vec![TabSummary {
            id: "1".into(),
            kind: "query".into(),
            title: "Query 1".into(),
        }],
        active_tab: Some("1".into()),
        open_queries: vec![OpenQuery {
            tab: "1".into(),
            title: "Query 1".into(),
            target: Some(t.id.clone()),
            target_name: Some("default".into()),
            sql: "SELECT * FROM s3('https://bucket.example/a.csv', 'AKIACONFORMANCE1', 'conformanceSecret1', 'CSV')".into(),
            ..OpenQuery::default()
        }],
        last_results: vec![ResultSummary {
            tab: "1".into(),
            target: Some(t.id.clone()),
            sql: "SELECT 1".into(),
            columns: vec![ColumnSummary {
                name: "1".into(),
                ty: "UInt8".into(),
            }],
            row_count: 1,
            rows: vec![vec!["1".into()]],
            ..ResultSummary::default()
        }],
        targets: vec![t],
        ..ContextSnapshot::default()
    }
}

struct Bridge {
    _rt: tokio::runtime::Runtime,
    _server: BridgeServer,
    socket: PathBuf,
    sessions: SessionTokens,
}

fn bridge(dir: &Path) -> Bridge {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let socket = dir.join("home").join("bridge.sock");
    let sessions = SessionTokens::new();
    let (_tx, snap) = watch::channel(Arc::new(snapshot()));
    let (atx, mut arx) = mpsc::channel::<wb_bridge::ActionRequest>(8);
    rt.spawn(async move {
        // Keep the snapshot sender alive with the answering task.
        let _tx = _tx;
        while let Some(r) = arx.recv().await {
            let _ = r.reply.send(Ok(ActionReply {
                tab: Some("9".into()),
            }));
        }
    });
    let server = rt
        .block_on(BridgeServer::start(
            socket.clone(),
            snap,
            Arc::new(Provider),
            atx,
            sessions.clone(),
        ))
        .unwrap();
    Bridge {
        _rt: rt,
        _server: server,
        socket,
        sessions,
    }
}

struct Client {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next: u64,
}

impl Client {
    fn spawn(socket: &Path, session: &str, token: &str) -> Client {
        let mut child = Command::new(SHIM)
            .env(ENV_SOCKET, socket)
            .env(ENV_SESSION, session)
            .env(ENV_TOKEN, token)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Client {
            child,
            stdin,
            stdout,
            next: 1,
        }
    }

    fn send(&mut self, v: &Value) {
        writeln!(self.stdin, "{v}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        let v: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line:?}"));
        assert_eq!(v["jsonrpc"], json!("2.0"));
        assert_eq!(v["id"], json!(id), "{v}");
        v
    }
}

/// The JSON Schema keywords the tool schemas may use, and their value types: a structural
/// meta-check (draft 2020-12 vocabulary) without pulling a validator crate in.
fn check_schema(s: &Value, path: &str) {
    let obj = s
        .as_object()
        .unwrap_or_else(|| panic!("{path}: schema is not an object"));
    let known: BTreeSet<&str> = [
        "type",
        "properties",
        "required",
        "additionalProperties",
        "enum",
        "default",
        "minimum",
        "maximum",
        "maxLength",
        "format",
        "description",
        "$ref",
        "$defs",
        "oneOf",
    ]
    .into_iter()
    .collect();
    for (k, v) in obj {
        assert!(known.contains(k.as_str()), "{path}: unknown keyword {k}");
        match k.as_str() {
            "type" => assert!(
                [
                    "object", "string", "integer", "boolean", "number", "array", "null"
                ]
                .contains(&v.as_str().unwrap()),
                "{path}: bad type {v}"
            ),
            "properties" | "$defs" => {
                for (pk, pv) in v.as_object().unwrap() {
                    check_schema(pv, &format!("{path}/{k}/{pk}"));
                }
            }
            "required" => {
                let props = obj["properties"].as_object().unwrap();
                for r in v.as_array().unwrap() {
                    assert!(
                        props.contains_key(r.as_str().unwrap()),
                        "{path}: required {r} is not a property"
                    );
                }
            }
            "additionalProperties" => assert!(v.is_boolean()),
            "enum" | "oneOf" => {
                assert!(!v.as_array().unwrap().is_empty());
                if k == "oneOf" {
                    for (i, x) in v.as_array().unwrap().iter().enumerate() {
                        check_schema(x, &format!("{path}/oneOf/{i}"));
                    }
                }
            }
            "minimum" | "maximum" | "maxLength" => assert!(v.is_u64()),
            "$ref" => assert!(v.as_str().unwrap().starts_with("#/$defs/")),
            _ => {}
        }
    }
}

#[test]
fn shim_speaks_mcp_to_the_bridge() {
    let dir = tempfile::tempdir().unwrap();
    let b = bridge(dir.path());
    assert!(
        b.socket.starts_with(dir.path()),
        "the socket lives under the test's home"
    );
    let token = b.sessions.mint(SessionId("conf-1".into()));
    let mut c = Client::spawn(&b.socket, "conf-1", token.expose());

    let init = c.request(
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "scripted", "version": "1"}}),
    );
    let r = &init["result"];
    assert_eq!(r["protocolVersion"], json!("2025-06-18"));
    assert_eq!(r["capabilities"], json!({"tools": {}}));
    assert_eq!(r["serverInfo"]["name"], json!("clickhouse-workbench"));
    assert!(
        r["instructions"]
            .as_str()
            .unwrap()
            .contains("clickhousectl")
    );
    c.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

    assert_eq!(c.request("ping", json!({}))["result"], json!({}));

    let list = c.request("tools/list", json!({}));
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 12);
    let names: BTreeSet<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names.len(), 12);
    for t in tools {
        let s = &t["inputSchema"];
        assert_eq!(s["type"], json!("object"), "{t}");
        assert_eq!(s["additionalProperties"], json!(false), "{t}");
        check_schema(s, t["name"].as_str().unwrap());
        assert!(!t["description"].as_str().unwrap().is_empty());
    }

    let calls = [
        ("get_context", json!({}), false),
        ("get_selected_target", json!({}), false),
        ("list_targets", json!({}), false),
        ("get_schema", json!({"target": "default"}), false),
        ("get_open_query", json!({}), false),
        ("get_last_result_summary", json!({"sample_rows": 1}), false),
        ("get_lineage_summary", json!({"target": "default"}), true),
        ("get_recent_activity", json!({}), true),
        (
            "open_query_tab",
            json!({"target": "default", "sql": "SELECT 2"}),
            false,
        ),
        ("focus_target", json!({"target": "default"}), false),
        ("show_lineage", json!({"target": "default"}), false),
        (
            "show_diff",
            json!({"left": {"text": "a"}, "right": {"text": "b"}}),
            false,
        ),
    ];
    assert_eq!(calls.len(), names.len());
    for (name, args, is_error) in calls {
        let v = c.request("tools/call", json!({"name": name, "arguments": args}));
        let r = &v["result"];
        assert_eq!(r["isError"], json!(is_error), "{name}: {v}");
        assert_eq!(r["content"][0]["type"], json!("text"));
        let text: Value = serde_json::from_str(r["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(&text, &r["structuredContent"], "{name}");
        if is_error {
            assert_eq!(
                r["structuredContent"]["code"],
                json!("not_available"),
                "{name}"
            );
        }
        let s = v.to_string();
        assert!(
            !s.contains("AKIACONFORMANCE1") && !s.contains("conformanceSecret1"),
            "{name}: {s}"
        );
    }

    // Protocol errors.
    let v = c.request("no/such", json!({}));
    assert_eq!(v["error"]["code"], json!(-32601));
    let v = c.request("tools/call", json!({"name": "nope"}));
    assert_eq!(v["error"]["code"], json!(-32602));

    // Revoking the session drops the connection: the shim exits.
    b.sessions.revoke(&SessionId("conf-1".into()));
    let status = c.child.wait().unwrap();
    assert!(status.success(), "{status:?}");
}

#[test]
fn shim_without_an_app_fails_clearly() {
    let dir = tempfile::tempdir().unwrap();
    let out = Command::new(SHIM)
        .env(ENV_SOCKET, dir.path().join("bridge.sock"))
        .env(ENV_SESSION, "s")
        .env(ENV_TOKEN, "00")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("not running"), "{err}");
    assert!(out.stdout.is_empty());
}

#[test]
fn shim_with_a_bad_token_gets_closed() {
    let dir = tempfile::tempdir().unwrap();
    let b = bridge(dir.path());
    b.sessions.mint(SessionId("conf-2".into()));
    let mut c = Client::spawn(&b.socket, "conf-2", &"ab".repeat(32));
    c.send(&json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}));
    let mut line = String::new();
    let n = c.stdout.read_line(&mut line).unwrap();
    assert_eq!(n, 0, "closed without an answer: {line}");
    drop(c.stdin);
    assert!(c.child.wait().unwrap().success());
}
