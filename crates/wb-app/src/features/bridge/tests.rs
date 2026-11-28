//! WB-044 in the app: `rune::Runtime` tests for `open_query_tab` (opens, never runs, keeps the
//! terminal's keyboard, toasts with Undo), the snapshot publisher, the provider's two reads, and
//! the context file on a temp-dir project.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use rune::{Env, Runtime};
use tokio::sync::oneshot;
use wb_bridge::{
    ActionReply, ActionRequest, BridgeAction, ContextProvider, DiffRequest, DiffSide, ErrorCode,
    SessionId, ToolError,
};
use wb_core::{Engine, TargetId};
use wb_query::decode::{RowDecoder, WireFormat};
use wb_query::scripted::ScriptedTransport;
use wb_query::transport::{Caps, Finish, QueryEvent, Resolved, Route};

use super::{Status, scenes};
use crate::shell::poll;
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

fn runtime(s: AppState) -> Runtime<AppState> {
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(poll);
    rt.frame(0.0);
    settle(&mut rt);
    rt
}

fn settle(rt: &mut Runtime<AppState>) {
    for _ in 0..30 {
        rt.frame(DT);
    }
}

fn click(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(rt);
}

fn target(s: &AppState, name: &str) -> TargetId {
    crate::features::env_tags::scenes::find(s, name, Engine::ClickHouse).unwrap()
}

/// Queues `action` as the bridge would and returns where its answer lands.
fn request(
    rt: &mut Runtime<AppState>,
    action: BridgeAction,
) -> oneshot::Receiver<Result<ActionReply, ToolError>> {
    let (tx, rx) = oneshot::channel();
    rt.update(|s, _| {
        s.bridge
            .actions_tx
            .try_send(ActionRequest {
                session: SessionId("3f6c1e2a-claude".into()),
                label: "Claude Code · acme".into(),
                action,
                reply: tx,
            })
            .unwrap();
    });
    settle(rt);
    rx
}

/// The agent-in-the-dock state: settings scene base, Claude's terminal focused.
fn with_agent() -> AppState {
    let mut s = AppState::default();
    scenes::empty(&mut s);
    crate::features::terminal::scenes::claude(&mut s);
    s.terminal.view_mut().unwrap().focused = true;
    s
}

#[test]
fn open_query_tab_opens_unrun_keeps_terminal_focus_and_toasts() {
    let s = with_agent();
    let mut rt = runtime(s);
    let def = target(&rt.state, "default");
    let tabs_before = rt.state.shell.tabs.len();
    let mut rx = request(
        &mut rt,
        BridgeAction::OpenQueryTab {
            target: def.clone(),
            sql: "SELECT count() FROM analytics.events".into(),
            title: None,
        },
    );
    let reply = rx.try_recv().expect("answered").expect("ok");
    let st = &rt.state;
    assert_eq!(st.shell.tabs.len(), tabs_before + 1);
    let id = st.shell.tabs.active().unwrap();
    assert_eq!(reply.tab, Some(id.key()));
    let tab = &st.query.tabs[&id];
    assert_eq!(tab.edit.text, "SELECT count() FROM analytics.events");
    assert_eq!(tab.target.as_ref(), Some(&def));
    // Never run: no run in flight, no results, nothing finished.
    assert!(tab.run.is_none() && tab.results.entries.is_empty());
    assert!(st.query.finished.is_empty());
    // The keyboard stays in the terminal.
    assert!(!tab.edit.focused);
    assert!(st.terminal.view().unwrap().focused);
    // The toast names the session and offers Undo.
    assert!(rt.find("toast/bridge-1").is_some());
    click(&mut rt, "toast/bridge-1/action");
    assert!(!rt.state.shell.tabs.contains(id), "Undo closed the tab");
}

#[test]
fn focus_target_selects_and_undo_restores() {
    let s = with_agent();
    let mut rt = runtime(s);
    let prod = target(&rt.state, "prod-eu");
    let before = rt.state.query.active_target.clone();
    let mut rx = request(&mut rt, BridgeAction::FocusTarget(prod.clone()));
    assert!(rx.try_recv().unwrap().is_ok());
    assert_eq!(rt.state.query.active_target.as_ref(), Some(&prod));
    rt.update(|s, _| super::drain::undo(s));
    assert_eq!(rt.state.query.active_target, before);
}

#[test]
fn unbuilt_and_unknown_actions_answer_errors() {
    let mut rt = runtime(with_agent());
    let def = target(&rt.state, "default");
    let missing = TargetId::CloudService {
        org: "o".into(),
        id: "gone".into(),
    };
    let cases = [
        (
            BridgeAction::ShowLineage {
                target: missing.clone(),
                database: None,
                node: None,
            },
            ErrorCode::NotFound,
        ),
        (BridgeAction::FocusTarget(missing), ErrorCode::NotFound),
        (
            BridgeAction::ShowDiff(DiffRequest {
                left: DiffSide::Schema {
                    target: def.clone(),
                    database: None,
                    object: None,
                },
                right: DiffSide::Text {
                    text: "x".into(),
                    title: None,
                },
            }),
            ErrorCode::NotAvailable,
        ),
    ];
    for (a, code) in cases {
        let mut rx = request(&mut rt, a);
        assert_eq!(rx.try_recv().unwrap().unwrap_err().code, code);
    }
}

#[test]
fn text_diff_opens_a_diff_tab() {
    let mut rt = runtime(with_agent());
    let mut rx = request(
        &mut rt,
        BridgeAction::ShowDiff(DiffRequest {
            left: DiffSide::Text {
                text: "a\nb\n".into(),
                title: Some("left".into()),
            },
            right: DiffSide::Text {
                text: "a\nc\n".into(),
                title: Some("right".into()),
            },
        }),
    );
    let tab = rx.try_recv().unwrap().unwrap().tab.unwrap();
    assert!(rt.find(&format!("bridge/diff/{tab}")).is_some());
}

#[test]
fn settings_toggle_shares_prod_rows_for_that_session_only() {
    let mut s = AppState::default();
    scenes::listening(&mut s);
    let mut rt = runtime(s);
    let claude = SessionId("3f6c1e2a-claude".into());
    let codex = SessionId("8b0d4c7e-codex".into());
    assert!(!rt.state.bridge.sessions.prod_rows(&claude));
    click(&mut rt, "bridge/prod-rows/3f6c1e2a-claude");
    assert!(rt.state.bridge.sessions.prod_rows(&claude));
    assert!(rt.state.bridge.sessions.prod_rows(&codex));
    assert!(rt.find("bridge/session/8b0d4c7e-codex").is_some());
    assert!(rt.find("bridge/status").is_some());
}

#[test]
fn snapshot_carries_targets_tabs_and_env_and_throttles() {
    let mut s = with_agent();
    let def = target(&s, "default");
    super::drain::open_query_tab(&mut s, &def, "SELECT 1;\nSELECT 2");
    assert!(super::publish_now(&mut s, 1.0));
    let snap = s.bridge.snapshot();
    let prod = snap.targets.iter().find(|t| t.name == "prod-eu").unwrap();
    assert_eq!(prod.env, "prod");
    assert!(
        prod.chctl
            .iter()
            .any(|c| c.starts_with("clickhousectl cloud service get"))
    );
    let q = snap.query(None).unwrap();
    assert_eq!(q.target.as_deref(), Some(def.key().as_str()));
    assert_eq!(q.cursor_statement.as_deref(), Some("SELECT 1"));
    assert_eq!(
        snap.project.as_deref(),
        Some(std::path::Path::new(scenes_project()))
    );
    // A change inside the throttle waits; after it, it lands.
    let id = s.shell.tabs.active().unwrap();
    s.query.tab_mut(id).set_text("SELECT 3");
    assert!(!super::publish_now(&mut s, 1.05));
    assert!(super::publish_now(&mut s, 1.2));
    assert_eq!(s.bridge.snapshot().query(None).unwrap().sql, "SELECT 3");
    // Nothing changed: nothing goes out.
    assert!(!super::publish_now(&mut s, 2.0));
}

fn scenes_project() -> &'static str {
    crate::features::env_tags::scenes::PROJECT
}

#[test]
fn context_file_is_written_within_two_seconds_and_deleted_when_off() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = AppState::default();
    scenes::empty(&mut s);
    // A real folder on disk: the scene's fake project folders never touch it.
    s.projects
        .projects
        .set_fs(std::sync::Arc::new(wb_core::projects::RealFs));
    let project = dir.path().to_owned();
    let def = target(&s, "default");
    super::drain::open_query_tab(
        &mut s,
        &def,
        "SELECT * FROM s3('https://bucket.example/x.csv', 'AKIAFIXTUREKEY02', 'fixtureSecretValue02', 'CSV')",
    );
    s.bridge.now = 10.0;
    super::set_context_file(&mut s, &project, true);
    super::publish_now(&mut s, 10.0);
    super::context_files(&mut s, 10.0, None);
    let path = wb_bridge::context_file::path(&project);
    let text = std::fs::read_to_string(&path).expect("written");
    assert!(text.contains("Generated by ClickHouse Workbench"));
    assert!(!text.contains("AKIAFIXTUREKEY02") && !text.contains("fixtureSecretValue02"));
    // A selection change: rewritten within 2 s, not before the debounce.
    let prod = target(&s, "prod-eu");
    s.shell.selection = crate::feature::Selection::Item {
        feature: "bridge",
        id: prod.key(),
    };
    assert!(super::publish_now(&mut s, 11.0));
    super::context_files(&mut s, 11.5, None);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    super::context_files(&mut s, 13.0, None);
    let after = std::fs::read_to_string(&path).unwrap();
    assert!(after.contains("cloud service get"), "{after}");
    super::set_context_file(&mut s, &project, false);
    assert!(!path.exists());
}

/// A scripted transport answering the two reads.
fn scripted() -> Arc<ScriptedTransport> {
    let decode = |body: &str| {
        let mut d = RowDecoder::new(WireFormat::CompactWithNamesAndTypes, 1000);
        let mut evs = d.feed(body.as_bytes());
        evs.extend(d.finish());
        if !evs.iter().any(|e| matches!(e, QueryEvent::Finished(_))) {
            evs.push(QueryEvent::Finished(Finish::default()));
        }
        evs.into_iter()
            .map(|e| (Duration::ZERO, e))
            .collect::<Vec<_>>()
    };
    let tables = "[\"database\",\"name\",\"engine\",\"total_rows\",\"total_bytes\",\"create_table_query\"]\n\
                  [\"String\",\"String\",\"String\",\"Nullable(UInt64)\",\"Nullable(UInt64)\",\"String\"]\n\
                  [\"analytics\",\"events\",\"MergeTree\",\"1200\",\"65536\",\"CREATE TABLE analytics.events (id UInt64) ENGINE = MergeTree ORDER BY id\"]\n\
                  [\"analytics\",\"events_mv\",\"MaterializedView\",null,null,\"CREATE MATERIALIZED VIEW analytics.events_mv\"]\n";
    let cols = "[\"database\",\"table\",\"name\",\"type\"]\n[\"String\",\"String\",\"String\",\"String\"]\n\
                [\"analytics\",\"events\",\"id\",\"UInt64\"]\n[\"analytics\",\"events\",\"ts\",\"DateTime\"]\n";
    Arc::new(ScriptedTransport::new(decode(tables), Caps::HTTP).then(decode(cols)))
}

#[test]
fn provider_reads_tables_and_columns_readonly_and_caches() {
    let s = with_agent();
    let def = target(&s, "default");
    let transport = scripted();
    let t2 = transport.clone();
    let resolver: crate::features::query::state::Resolver = Arc::new(move |_| {
        Ok(Resolved {
            transport: t2.clone(),
            route: Route::Http,
            wakes: false,
        })
    });
    let p = super::AppProvider::default();
    p.update(s.inventory.store.iter().cloned(), resolver);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let schema = rt
        .block_on(p.schema(&def, Some("analytics"), true))
        .unwrap();
    assert_eq!(schema.databases.len(), 1);
    let t = &schema.databases[0].tables;
    assert_eq!(t[0].name, "events");
    assert_eq!(t[0].rows, Some(1200));
    assert_eq!(t[0].columns.len(), 2);
    assert!(t[0].ddl.as_deref().unwrap().starts_with("CREATE TABLE"));
    assert_eq!(t[1].rows, None);
    let reqs = transport.requests();
    assert_eq!(reqs.len(), 2);
    for r in &reqs {
        assert!(r.readonly, "metadata reads are readonly");
        assert_eq!(r.params.get("db").map(String::as_str), Some("analytics"));
        assert!(r.sql.starts_with("SELECT "), "{}", r.sql);
    }
    assert!(p.cached_schema(&def, Some("analytics")).is_some());
    // Nothing fetched for it yet: the tool says so instead of querying.
    let l = rt.block_on(p.lineage(&def, None)).unwrap_err();
    assert_eq!(l.code, ErrorCode::NotFound);
}

#[test]
fn headless_never_starts_a_server() {
    let mut rt = runtime(AppState::default());
    settle(&mut rt);
    assert_eq!(rt.state.bridge.status, Status::Off);
}

/// FU-06: an MCP client's `tools/call`s (JSON-RPC through `wb_bridge::mcp::handle`, as the
/// socket serves them) answered from the app: the last result from WB-026's `ResultEntry`,
/// the lineage summary from WB-035's cached graph, and `show_lineage` opening the Lineage tab.
#[test]
fn mcp_results_and_lineage_tools_answer_from_the_app() {
    use serde_json::{Value, json};
    use wb_bridge::{Shared, mcp};

    use crate::features::lineage;

    let mut s = AppState::default();
    crate::features::results::scenes::types(&mut s);
    let local = lineage::scenes::local();
    lineage::scenes::prime(
        &mut s,
        &local,
        lineage::source::FixtureLineageSource::named("seed-26.9.json").load_now(),
    );
    let key = local.key();
    let sid = SessionId("5b1d0c3e-claude".into());
    let _token = s.bridge.sessions.mint(sid.clone());
    let mut rt = runtime(s);
    let shared = Shared {
        snap: rt.state.bridge.snap_tx.subscribe(),
        provider: rt.state.bridge.provider.clone(),
        actions: rt.state.bridge.actions_tx.clone(),
        sessions: rt.state.bridge.sessions.clone(),
    };
    let tokio = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut next = 0;
    let mut call = |rt: &mut Runtime<AppState>, name: &str, args: Value| -> (bool, Value) {
        next += 1;
        let msg = json!({"jsonrpc": "2.0", "id": next, "method": "tools/call",
            "params": {"name": name, "arguments": args}});
        let (shared, sid) = (clone_shared(&shared), sid.clone());
        let mut fut = Box::pin(async move { mcp::handle(msg, &shared, &sid).await });
        // Action tools wait for the UI thread: frame the app until the answer is in.
        let out = loop {
            let waker = std::task::Waker::noop();
            let mut cx = std::task::Context::from_waker(waker);
            let _guard = tokio.enter();
            if let std::task::Poll::Ready(v) = fut.as_mut().poll(&mut cx) {
                break v.unwrap();
            }
            rt.frame(DT);
        };
        let r = &out["result"];
        (r["isError"] == json!(true), r["structuredContent"].clone())
    };

    let (err, v) = call(
        &mut rt,
        "get_last_result_summary",
        json!({"sample_rows": 1}),
    );
    assert!(!err, "{v}");
    assert!(v["row_count"].as_u64().unwrap() > 0, "{v}");
    assert!(!v["columns"].as_array().unwrap().is_empty(), "{v}");
    assert_eq!(v["rows"].as_array().unwrap().len(), 1, "{v}");

    let (err, v) = call(&mut rt, "get_lineage_summary", json!({"target": key}));
    assert!(!err, "{v}");
    assert_eq!(v["target"], json!(local.key()));
    let views = v["views"].as_array().unwrap();
    assert!(!views.is_empty(), "{v}");
    assert!(
        views
            .iter()
            .all(|m| !m["from"].as_array().unwrap().is_empty()),
        "every MV reads from something: {v}"
    );
    assert!(
        v["counts"]["materialized_view"].as_u64().unwrap() >= 1,
        "{v}"
    );
    let all: u64 = v["counts"]
        .as_object()
        .unwrap()
        .values()
        .filter_map(Value::as_u64)
        .sum();
    let (_, only) = call(
        &mut rt,
        "get_lineage_summary",
        json!({"target": key, "database": "mart"}),
    );
    let some: u64 = only["counts"]
        .as_object()
        .unwrap()
        .values()
        .filter_map(Value::as_u64)
        .sum();
    assert!(some > 0 && some < all, "{some} of {all}");

    // Not fetched for this target: a clear error, never a query.
    let (err, v) = call(
        &mut rt,
        "get_lineage_summary",
        json!({"target": "analytics"}),
    );
    assert!(err, "{v}");
    assert_eq!(v["code"], json!("not_found"), "{v}");

    let tabs = rt.state.shell.tabs.len();
    let (err, v) = call(&mut rt, "show_lineage", json!({"target": key}));
    assert!(!err, "{v}");
    assert_eq!(rt.state.shell.tabs.len(), tabs + 1);
    let active = rt.state.shell.tabs.active().unwrap();
    assert_eq!(v["tab"], json!(active.key()));
    assert_eq!(
        rt.state.lineage.tabs.get(&active).map(|t| t.target.clone()),
        Some(local.clone())
    );
    // Again: the same tab, nothing new to undo.
    let (_, again) = call(&mut rt, "show_lineage", json!({"target": key}));
    assert_eq!(again["tab"], v["tab"]);
    assert_eq!(rt.state.shell.tabs.len(), tabs + 1);
    assert_eq!(rt.state.bridge.undo, None);
}

fn clone_shared(s: &wb_bridge::Shared) -> wb_bridge::Shared {
    wb_bridge::Shared {
        snap: s.snap.clone(),
        provider: s.provider.clone(),
        actions: s.actions.clone(),
        sessions: s.sessions.clone(),
    }
}

#[test]
fn hook_notification_tracks_activity_refreshes_inventory_and_marks_waiting() {
    use std::path::PathBuf;
    use wb_bridge::{HookEvent, HookNotification};
    use wb_core::RefreshKind;

    let mut s = AppState::default();
    let proj = PathBuf::from("/fixture/acme");
    crate::features::projects::fixture(&mut s, "/fixture/acme");

    let local_kind = RefreshKind::LocalProject(proj.clone());
    let global_kind = RefreshKind::LocalGlobal;
    let cloud_kind = RefreshKind::CloudServices {
        org: "org-1".into(),
    };
    s.inventory.orgs.push(wb_chctl::models::cloud_orgs::Org {
        id: "org-1".into(),
        name: "Acme".into(),
        ..Default::default()
    });
    s.inventory.set_active_org("org-1");
    s.inventory.scheduler.watch(local_kind.clone());
    s.inventory.scheduler.watch(global_kind.clone());
    s.inventory.scheduler.watch(cloud_kind.clone());

    // Complete initial refreshes at t = 0.0 so nothing is due at t = 1.0.
    for lane in s.inventory.scheduler.due_lanes(0.0) {
        s.inventory.scheduler.completed_lane(&lane, Ok(()), 0.0);
    }
    assert!(s.inventory.scheduler.due(1.0).is_empty());

    let sid = SessionId("hook-s1".into());

    // 1. PreToolUse sets active tool/command and clears waiting.
    super::on_hook_notification(
        &mut s,
        HookNotification {
            session: sid.clone(),
            label: "Claude Code · acme".into(),
            event: HookEvent::from_claude_hook_json(
                "PreToolUse",
                &serde_json::json!({
                    "tool_name": "Bash",
                    "tool_input": { "command": "clickhousectl local start dev" },
                    "cwd": "/fixture/acme"
                }),
                "claude-code",
            ),
        },
    );
    let act = &s.bridge.hook_activity[&sid];
    assert_eq!(act.active_tool.as_deref(), Some("Bash"));
    assert_eq!(
        act.active_command.as_deref(),
        Some("clickhousectl local start dev")
    );
    assert_eq!(act.waiting_from_hook, None);

    // 2. PostToolUse with local chctl records change marker and forces local+global refresh.
    super::on_hook_notification(
        &mut s,
        HookNotification {
            session: sid.clone(),
            label: "Claude Code · acme".into(),
            event: HookEvent::from_claude_hook_json(
                "PostToolUse",
                &serde_json::json!({
                    "tool_name": "Bash",
                    "tool_input": { "command": "clickhousectl local start dev" },
                    "tool_response": { "exitCode": 0 },
                    "cwd": "/fixture/acme"
                }),
                "claude-code",
            ),
        },
    );
    let act = &s.bridge.hook_activity[&sid];
    assert!(act.active_tool.is_none());
    assert!(act.active_command.is_none());
    assert_eq!(act.recent_chctl_changes.len(), 1);
    assert_eq!(
        act.recent_chctl_changes[0].chctl_args,
        vec!["local", "start", "dev"]
    );
    assert_eq!(act.recent_chctl_changes[0].exit_status, Some(0));

    let due_local = s.inventory.scheduler.due(1.0);
    assert!(due_local.contains(&local_kind), "{due_local:?}");
    assert!(due_local.contains(&global_kind), "{due_local:?}");
    assert!(!due_local.contains(&cloud_kind), "{due_local:?}");
    for k in &due_local {
        s.inventory.scheduler.completed(k, Ok(()), 1.0);
    }

    // 3. PostToolUse with cloud chctl forces active org Cloud refresh.
    super::on_hook_notification(
        &mut s,
        HookNotification {
            session: sid.clone(),
            label: "Claude Code · acme".into(),
            event: HookEvent::from_claude_hook_json(
                "PostToolUse",
                &serde_json::json!({
                    "tool_name": "Bash",
                    "tool_input": { "command": "chctl cloud service scale svc-1 --min-memory 16" },
                    "tool_response": { "exitCode": 0 }
                }),
                "claude-code",
            ),
        },
    );
    assert_eq!(s.bridge.hook_activity[&sid].recent_chctl_changes.len(), 2);
    let due_cloud = s.inventory.scheduler.due(2.0);
    assert!(due_cloud.contains(&cloud_kind), "{due_cloud:?}");

    // 4. Notification and Stop mark exact waiting signals via hooks.
    super::on_hook_notification(
        &mut s,
        HookNotification {
            session: sid.clone(),
            label: "Claude Code · acme".into(),
            event: HookEvent::from_claude_hook_json(
                "Notification",
                &serde_json::json!({ "message": "Permission required" }),
                "claude-code",
            ),
        },
    );
    assert_eq!(
        s.bridge.hook_activity[&sid].waiting_from_hook,
        Some(super::HookWait::Notification)
    );

    super::on_hook_notification(
        &mut s,
        HookNotification {
            session: sid.clone(),
            label: "Claude Code · acme".into(),
            event: HookEvent::from_claude_hook_json(
                "Stop",
                &serde_json::json!({ "message": "Finished promoting schema" }),
                "claude-code",
            ),
        },
    );
    let act = &s.bridge.hook_activity[&sid];
    assert_eq!(act.waiting_from_hook, Some(super::HookWait::Stop));
    assert_eq!(
        act.last_stop_summary.as_deref(),
        Some("Finished promoting schema")
    );
}
