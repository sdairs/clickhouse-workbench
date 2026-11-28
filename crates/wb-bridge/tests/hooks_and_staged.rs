//! Integration tests for the ephemeral hook binary (`wb-bridge-hook`), the `wb_hook` unix-socket
//! protocol, and the deterministic staged context packager (D-21 & D-22).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::json;
use tokio::sync::{mpsc, watch};
use wb_bridge::snapshot::{ContextSnapshot, LineageSummary, SchemaSummary};
use wb_bridge::staged_context::{MAX_STAGED_FILES, staged_dir};
use wb_bridge::{
    BridgeServer, ContextProvider, ENV_SESSION, ENV_SOCKET, ENV_TOKEN, HookKind, HookNotification,
    SessionId, SessionTokens, StagedItem, ToolError, stage_for_agent,
};
use wb_core::TargetId;

const HOOK_BIN: &str = env!("CARGO_BIN_EXE_wb-bridge-hook");

struct EmptyProvider;

#[async_trait]
impl ContextProvider for EmptyProvider {
    async fn schema(
        &self,
        _: &TargetId,
        _: Option<&str>,
        _: bool,
    ) -> Result<SchemaSummary, ToolError> {
        Err(ToolError::not_available("schema"))
    }

    async fn lineage(&self, _: &TargetId, _: Option<&str>) -> Result<LineageSummary, ToolError> {
        Err(ToolError::not_available("lineage"))
    }
}

struct HookBridge {
    _rt: tokio::runtime::Runtime,
    _server: BridgeServer,
    socket: PathBuf,
    sessions: SessionTokens,
    hooks_rx: mpsc::Receiver<HookNotification>,
}

fn start_hook_bridge(dir: &Path) -> HookBridge {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let socket = dir.join("home").join("bridge.sock");
    let sessions = SessionTokens::new();
    let (_snap_tx, snap) = watch::channel(Arc::new(ContextSnapshot::default()));
    let (atx, _arx) = mpsc::channel(8);
    let (htx, hrx) = mpsc::channel(16);
    let server = rt
        .block_on(BridgeServer::start_with_hooks(
            socket.clone(),
            snap,
            Arc::new(EmptyProvider),
            atx,
            sessions.clone(),
            Some(htx),
        ))
        .unwrap();
    HookBridge {
        _rt: rt,
        _server: server,
        socket,
        sessions,
        hooks_rx: hrx,
    }
}

#[test]
fn hook_binary_forwards_redacted_claude_hook_event_over_unix_socket() {
    let dir = tempfile::tempdir().unwrap();
    let mut bridge = start_hook_bridge(dir.path());
    let sid = SessionId("sess-hook-1".into());
    let token = bridge.sessions.mint(sid.clone());
    bridge.sessions.set_label(&sid, "Claude Code · acme");

    let payload = json!({
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": {
            "command": "clickhousectl cloud auth login --api-key AK_TEST_1 --api-secret SECRET_TEST_2 --password=PW_TEST_3 --org acme"
        },
        "cwd": "/work/acme"
    });

    let mut child = Command::new(HOOK_BIN)
        .args(["--harness", "claude-code", "--event", "PreToolUse"])
        .env(ENV_SOCKET, &bridge.socket)
        .env(ENV_SESSION, "sess-hook-1")
        .env(ENV_TOKEN, token.expose())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{:?}", out.status);
    assert!(
        out.stdout.is_empty(),
        "hook binary must stay silent on stdout"
    );
    assert!(
        out.stderr.is_empty(),
        "hook binary must stay silent on stderr"
    );

    let note = bridge
        ._rt
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(2), bridge.hooks_rx.recv())
                .await
                .expect("received within 2s")
        })
        .expect("notification present");

    assert_eq!(note.session, sid);
    assert_eq!(note.label, "Claude Code · acme");
    assert_eq!(note.event.kind, HookKind::PreToolUse);
    assert_eq!(note.event.harness, "claude-code");
    assert_eq!(note.event.tool_name.as_deref(), Some("Bash"));
    assert!(note.event.is_chctl);
    assert_eq!(
        note.event.chctl_args,
        vec![
            "cloud",
            "auth",
            "login",
            "--api-key",
            "<redacted>",
            "--api-secret",
            "<redacted>",
            "--password=<redacted>",
            "--org",
            "acme",
        ]
    );
    let serialized = serde_json::to_string(&note.event).unwrap();
    for secret in ["AK_TEST_1", "SECRET_TEST_2", "PW_TEST_3"] {
        assert!(
            !serialized.contains(secret),
            "{secret} leaked: {serialized}"
        );
    }
}

#[test]
fn hook_binary_fails_open_silently_on_missing_env_socket_or_bad_token() {
    let dir = tempfile::tempdir().unwrap();

    // 1. Missing env vars: exits 0 silently.
    let out = Command::new(HOOK_BIN)
        .args(["--harness", "claude-code", "--event", "Stop"])
        .env_remove(ENV_SOCKET)
        .env_remove(ENV_SESSION)
        .env_remove(ENV_TOKEN)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(out.stdout.is_empty());
    assert!(out.stderr.is_empty());

    // 2. Nonexistent socket: exits 0 silently.
    let out = Command::new(HOOK_BIN)
        .args(["--harness", "claude-code", "--event", "Stop"])
        .env(ENV_SOCKET, dir.path().join("does-not-exist.sock"))
        .env(ENV_SESSION, "s1")
        .env(ENV_TOKEN, "00".repeat(32))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(out.stdout.is_empty());
    assert!(out.stderr.is_empty());

    // 3. Running bridge with wrong token: exits 0 silently and drops the event.
    let mut bridge = start_hook_bridge(dir.path());
    bridge.sessions.mint(SessionId("sess-2".into()));
    let out = Command::new(HOOK_BIN)
        .args(["--harness", "claude-code", "--event", "Stop"])
        .env(ENV_SOCKET, &bridge.socket)
        .env(ENV_SESSION, "sess-2")
        .env(ENV_TOKEN, "ff".repeat(32))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(out.stdout.is_empty());
    assert!(out.stderr.is_empty());
    assert!(bridge.hooks_rx.try_recv().is_err());
}

#[test]
fn stage_for_agent_end_to_end_promote_and_prune() {
    let dir = tempfile::tempdir().unwrap();
    let item = StagedItem::PromoteToCloud {
        project_name: "orders-platform".into(),
        local_servers: vec!["default (25.8.1, http://localhost:8123)".into()],
        local_postgres: vec!["orders-pg (17.2, port 5432)".into()],
        ddls: vec![
            "CREATE TABLE orders.raw (id UInt64, payload String) ENGINE = MergeTree ORDER BY id"
                .into(),
        ],
        materialized_views: vec![
            "CREATE MATERIALIZED VIEW orders.mv TO orders.summary AS SELECT id FROM orders.raw"
                .into(),
        ],
        sources: vec!["Kafka broker kafka:9092".into()],
        target_org: Some("acme-org".into()),
        target_region: Some("eu-central-1".into()),
        notes: Some("Zero downtime cutover preferred".into()),
    };

    let staged = stage_for_agent(dir.path(), &item).unwrap();
    assert!(staged.file_path.exists());
    let file_mode = std::fs::metadata(&staged.file_path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(file_mode, 0o600);
    let dir_mode = std::fs::metadata(staged_dir(dir.path()))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(dir_mode, 0o700);
    assert!(
        staged
            .draft_text
            .contains(&format!("@{}", staged.relative_ref))
    );
    assert!(!staged.draft_text.contains('\n') && !staged.draft_text.contains('\r'));

    // Fill past MAX_STAGED_FILES and verify pruning keeps the cap intact.
    for i in 0..(MAX_STAGED_FILES + 3) {
        stage_for_agent(
            dir.path(),
            &StagedItem::Lineage {
                target: "local".into(),
                focus_node: format!("db.t_{i}"),
                upstream: vec![],
                downstream: vec![],
                clickpipes: vec![],
            },
        )
        .unwrap();
    }
    let count = std::fs::read_dir(staged_dir(dir.path())).unwrap().count();
    assert_eq!(count, MAX_STAGED_FILES);
}
