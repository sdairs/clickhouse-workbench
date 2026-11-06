//! The fixture snapshot, a fake provider, and the policy-table tests driven through
//! `tools::call` (WB-044 acceptance: prod rows, redaction, idle targets, rate limit, the 64 KiB
//! cap).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};
use wb_core::TargetId;

use crate::snapshot::*;
use crate::{
    ActionReply, ActionRequest, BridgeAction, ContextProvider, ErrorCode, SessionId, SessionTokens,
    Shared, ToolError,
};

/// Secret values planted in the fixture; nothing the bridge returns may contain them.
pub const FIXTURE_SECRETS: &[&str] = &["AKIAFIXTUREKEY01", "fixtureSecretValue01"];

pub fn local(name: &str) -> TargetId {
    TargetId::LocalClickHouse {
        project: PathBuf::from("/fixture/acme"),
        name: name.into(),
    }
}

pub fn cloud(id: &str) -> TargetId {
    TargetId::CloudService {
        org: "org-fixture".into(),
        id: id.into(),
    }
}

fn target(id: &TargetId, name: &str, location: &str, env: &str, status: &str) -> TargetSummary {
    let chctl = match id {
        TargetId::LocalClickHouse { name, .. } => vec![
            format!("clickhousectl local client {name}  # in /fixture/acme"),
            "clickhousectl local clickhouse list --json  # in /fixture/acme".into(),
        ],
        TargetId::CloudService { org, id } => vec![format!(
            "clickhousectl cloud service get {id} --org-id {org} --json"
        )],
        _ => Vec::new(),
    };
    TargetSummary {
        id: id.key(),
        name: name.into(),
        engine: "clickhouse".into(),
        location: location.into(),
        env: env.into(),
        status: status.into(),
        version: Some("25.8.1".into()),
        endpoints: vec![EndpointSummary {
            host: if location == "local" {
                "localhost".into()
            } else {
                format!("{name}.cloud.example")
            },
            port: if location == "local" { 8123 } else { 8443 },
            protocol: if location == "local" { "http" } else { "https" }.into(),
            tls: location != "local",
        }],
        chctl,
        facts: TargetFacts::default(),
    }
}

/// Local `default` (dev, running) and `dev` (stopped); Cloud `prod-eu` (prod, running) and
/// `staging-eu` (staging, idle). Tab 1 queries `default` with planted S3 keys; tab 2 queries
/// `prod-eu`; both have results with rows.
pub fn fixture() -> ContextSnapshot {
    let def = target(&local("default"), "default", "local", "dev", "running");
    let mut prod = target(&cloud("svc-prod"), "prod-eu", "cloud", "prod", "running");
    prod.facts = TargetFacts {
        replicas: Some(3),
        memory_gb: Some((24.0, 48.0)),
        idle_scaling: Some(false),
        ..TargetFacts::default()
    };
    let targets = vec![
        def.clone(),
        target(&local("dev"), "dev", "local", "", "stopped"),
        prod.clone(),
        target(
            &cloud("svc-staging"),
            "staging-eu",
            "cloud",
            "staging",
            "idle",
        ),
    ];
    let s3 = "SELECT * FROM s3('https://bucket.example/x.csv', 'AKIAFIXTUREKEY01', 'fixtureSecretValue01', 'CSV');\nSELECT 1";
    ContextSnapshot {
        app_version: "0.0.1".into(),
        project: Some(PathBuf::from("/fixture/acme")),
        active_target: Some(def.clone()),
        selection: Selection::Target {
            target: prod.id.clone(),
        },
        tabs: vec![
            TabSummary {
                id: "1".into(),
                kind: "query".into(),
                title: "Query 1".into(),
            },
            TabSummary {
                id: "2".into(),
                kind: "query".into(),
                title: "Query 2".into(),
            },
        ],
        active_tab: Some("1".into()),
        open_queries: vec![
            OpenQuery {
                tab: "1".into(),
                title: "Query 1".into(),
                target: Some(def.id.clone()),
                target_name: Some("default".into()),
                database: Some("default".into()),
                sql: s3.into(),
                caret: 3,
                selection: None,
                cursor_statement: Some(s3.lines().next().unwrap_or_default().into()),
                dirty: true,
                file: None,
            },
            OpenQuery {
                tab: "2".into(),
                title: "Query 2".into(),
                target: Some(prod.id.clone()),
                target_name: Some("prod-eu".into()),
                database: None,
                sql: "SELECT user_email FROM customers".into(),
                caret: 0,
                selection: Some((0, 6)),
                cursor_statement: None,
                dirty: false,
                file: Some(PathBuf::from("/fixture/acme/queries/customers.sql")),
            },
        ],
        last_results: vec![
            ResultSummary {
                tab: "1".into(),
                target: Some(def.id.clone()),
                sql: "SELECT 1".into(),
                columns: vec![ColumnSummary {
                    name: "1".into(),
                    ty: "UInt8".into(),
                }],
                row_count: 1,
                elapsed_ms: 4,
                rows: vec![vec!["devrowcell".into()]],
                ..ResultSummary::default()
            },
            ResultSummary {
                tab: "2".into(),
                target: Some(prod.id.clone()),
                sql: "SELECT user_email FROM customers".into(),
                columns: vec![ColumnSummary {
                    name: "user_email".into(),
                    ty: "String".into(),
                }],
                row_count: 2,
                elapsed_ms: 12,
                read_rows: Some(2),
                read_bytes: Some(64),
                rows: vec![
                    vec!["prodrow1@customer.example".into()],
                    vec!["prodrow2@customer.example".into()],
                ],
                ..ResultSummary::default()
            },
        ],
        targets,
        recent_activity: Vec::new(),
        activity_available: false,
        generated_at: std::time::SystemTime::UNIX_EPOCH,
    }
}

/// Counts calls; `tables` sets how many tables its one database has.
#[derive(Default)]
pub struct FakeProvider {
    pub calls: AtomicUsize,
    pub tables: usize,
}

#[async_trait]
impl ContextProvider for FakeProvider {
    async fn schema(
        &self,
        t: &TargetId,
        db: Option<&str>,
        ddl: bool,
    ) -> Result<SchemaSummary, ToolError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let n = self.tables.max(2);
        let tables = (0..n)
            .map(|i| TableSummary {
                name: format!("events_{i:05}"),
                engine: "MergeTree".into(),
                rows: Some(1000),
                bytes: Some(65536),
                columns: vec![
                    ColumnSummary {
                        name: "id".into(),
                        ty: "UInt64".into(),
                    },
                    ColumnSummary {
                        name: "payload".into(),
                        ty: "String".into(),
                    },
                ],
                ddl: ddl.then(|| {
                    format!("CREATE TABLE default.events_{i:05} (id UInt64) ENGINE = S3('https://bucket.example/e', 'AKIAFIXTUREKEY01', 'fixtureSecretValue01', 'CSV')")
                }),
            })
            .collect();
        Ok(SchemaSummary {
            target: t.key(),
            databases: vec![DatabaseSummary {
                name: db.unwrap_or("default").into(),
                tables,
            }],
            ..SchemaSummary::default()
        })
    }

    async fn lineage(&self, t: &TargetId, _db: Option<&str>) -> Result<LineageSummary, ToolError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(LineageSummary {
            target: t.key(),
            counts: [("table".to_owned(), 2u64), ("mv".to_owned(), 1)].into(),
            sources: vec!["default.events_raw".into()],
            views: vec![LineageView {
                name: "default.events_mv".into(),
                from: vec!["default.events_raw".into()],
                to: vec!["default.events".into()],
            }],
            targets: vec!["default.events".into()],
            truncated: false,
        })
    }
}

pub struct Harness {
    pub shared: Shared,
    pub provider: Arc<FakeProvider>,
    pub session: SessionId,
    pub snap_tx: watch::Sender<Arc<ContextSnapshot>>,
    pub actions: Arc<std::sync::Mutex<Vec<BridgeAction>>>,
}

/// A bridge over `fixture()` whose UI thread answers every action with tab `t<n>`.
pub fn harness(tables: usize) -> Harness {
    let (snap_tx, snap) = watch::channel(Arc::new(fixture()));
    let provider = Arc::new(FakeProvider {
        tables,
        ..FakeProvider::default()
    });
    let (atx, mut arx) = mpsc::channel::<ActionRequest>(16);
    let actions = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = actions.clone();
    tokio::spawn(async move {
        while let Some(req) = arx.recv().await {
            let mut g = seen.lock().unwrap();
            g.push(req.action);
            let tab = format!("t{}", g.len());
            let _ = req.reply.send(Ok(ActionReply { tab: Some(tab) }));
        }
    });
    let sessions = SessionTokens::new();
    let session = SessionId("session-1".into());
    sessions.mint(session.clone());
    sessions.set_label(&session, "claude · acme");
    Harness {
        shared: Shared {
            snap,
            provider: provider.clone(),
            actions: atx,
            sessions,
        },
        provider,
        session,
        snap_tx,
        actions,
    }
}

impl Harness {
    pub async fn call(&self, name: &str, args: Value) -> Value {
        super::call(name, args, &self.shared, &self.session)
            .await
            .unwrap_or_else(|| panic!("no tool {name}"))
    }
}

fn code(r: &Value) -> Option<String> {
    (r["isError"] == json!(true))
        .then(|| r["structuredContent"]["code"].as_str().unwrap().to_owned())
}

fn assert_no_secrets(r: &Value) {
    let text = r.to_string();
    for s in FIXTURE_SECRETS {
        assert!(!text.contains(s), "{s} leaked: {text}");
    }
}

#[tokio::test]
async fn every_tool_answers_with_structured_and_text_content() {
    let h = harness(0);
    let calls = [
        ("get_context", json!({})),
        ("get_selected_target", json!({})),
        ("list_targets", json!({"location": "cloud"})),
        ("get_schema", json!({"target": "default"})),
        ("get_open_query", json!({})),
        ("get_last_result_summary", json!({"sample_rows": 1})),
        ("get_lineage_summary", json!({"target": "default"})),
        (
            "open_query_tab",
            json!({"target": "default", "sql": "SELECT 1"}),
        ),
        ("focus_target", json!({"target": "prod-eu"})),
        ("show_lineage", json!({"target": "default"})),
        (
            "show_diff",
            json!({"left": {"text": "a"}, "right": {"text": "b"}}),
        ),
    ];
    for (name, args) in calls {
        let r = h.call(name, args).await;
        assert_eq!(r["isError"], json!(false), "{name}: {r}");
        let text: Value = serde_json::from_str(r["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(text, r["structuredContent"], "{name}");
        assert!(r["structuredContent"].is_object(), "{name}");
        assert_no_secrets(&r);
    }
    // Activity is not built yet.
    let r = h.call("get_recent_activity", json!({})).await;
    assert_eq!(code(&r).as_deref(), Some("not_available"));
    let s = h.shared.sessions.list();
    assert_eq!(s[0].calls, 12);
}

#[tokio::test]
async fn prod_rows_are_denied_until_the_session_shares_them() {
    let h = harness(0);
    let args = json!({"tab": "2", "sample_rows": 10});
    let r = h.call("get_last_result_summary", args.clone()).await;
    assert_eq!(code(&r).as_deref(), Some("denied"));
    assert!(!r.to_string().contains("prodrow1"));
    // The summary itself is allowed.
    let r = h.call("get_last_result_summary", json!({"tab": "2"})).await;
    assert_eq!(r["structuredContent"]["row_count"], json!(2));
    assert!(r["structuredContent"].get("rows").is_none());
    assert!(!r.to_string().contains("prodrow1"));
    h.shared.sessions.set_prod_rows(&h.session, true);
    let r = h.call("get_last_result_summary", args).await;
    assert_eq!(
        r["structuredContent"]["rows"][0][0],
        json!("prodrow1@customer.example")
    );
}

#[tokio::test]
async fn sql_and_ddl_come_back_redacted() {
    let h = harness(0);
    let r = h.call("get_open_query", json!({})).await;
    let sql = r["structuredContent"]["sql"].as_str().unwrap();
    assert!(
        sql.contains("<redacted>") && sql.contains("https://bucket.example/x.csv"),
        "{sql}"
    );
    assert_no_secrets(&r);
    let r = h
        .call(
            "get_schema",
            json!({"target": "default", "include_ddl": true}),
        )
        .await;
    assert!(r.to_string().contains("CREATE TABLE"));
    assert_no_secrets(&r);
}

#[tokio::test]
async fn idle_cloud_target_is_target_idle_without_a_provider_call() {
    let h = harness(0);
    for tool in ["get_schema", "get_lineage_summary"] {
        let r = h.call(tool, json!({"target": "staging-eu"})).await;
        assert_eq!(code(&r).as_deref(), Some("target_idle"), "{tool}");
    }
    let r = h.call("get_schema", json!({"target": "dev"})).await;
    assert_eq!(code(&r).as_deref(), Some("target_unreachable"));
    assert_eq!(h.provider.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn eleventh_action_in_ten_seconds_is_rate_limited() {
    let h = harness(0);
    for i in 0..10 {
        let r = h.call("focus_target", json!({"target": "default"})).await;
        assert_eq!(r["isError"], json!(false), "call {i}: {r}");
    }
    let r = h.call("focus_target", json!({"target": "default"})).await;
    assert_eq!(code(&r).as_deref(), Some("rate_limited"));
    // Reads are not limited.
    let r = h.call("get_context", json!({})).await;
    assert_eq!(r["isError"], json!(false));
    assert_eq!(h.actions.lock().unwrap().len(), 10);
}

#[tokio::test]
async fn five_thousand_tables_truncate_under_64_kib() {
    let h = harness(5000);
    let r = h.call("get_schema", json!({"target": "default"})).await;
    let v = &r["structuredContent"];
    assert_eq!(v["truncated"], json!(true));
    assert!(serde_json::to_vec(v).unwrap().len() <= crate::policy::MAX_RESPONSE);
    let n = v["databases"][0]["tables"].as_array().unwrap().len();
    assert!(n <= crate::policy::MAX_TABLES, "{n}");
}

#[tokio::test]
async fn a_200k_char_query_truncates_under_64_kib() {
    let h = harness(0);
    let sql = format!("SELECT {}", "x".repeat(200_000 - 7));
    h.snap_tx.send_modify(|s| {
        let q = &mut Arc::make_mut(s).open_queries[0];
        q.sql = sql.clone();
        q.cursor_statement = Some(sql.clone());
    });
    let r = h.call("get_open_query", json!({})).await;
    assert_eq!(r["isError"], json!(false));
    let v = &r["structuredContent"];
    assert!(serde_json::to_vec(v).unwrap().len() <= crate::policy::MAX_RESPONSE);
    assert_eq!(v["truncated"], json!(true));
}

#[tokio::test]
async fn arguments_are_checked_against_the_schemas() {
    let h = harness(0);
    let cases = [
        ("get_schema", json!({})),
        ("get_schema", json!({"target": "default", "bogus": 1})),
        ("get_last_result_summary", json!({"sample_rows": 51})),
        ("list_targets", json!({"location": "moon"})),
        (
            "get_schema",
            json!({"target": "default", "include_ddl": "yes"}),
        ),
        (
            "show_diff",
            json!({"left": {"text": "a", "target": "x"}, "right": {"text": "b"}}),
        ),
    ];
    for (name, args) in cases {
        let r = h.call(name, args.clone()).await;
        assert_eq!(
            code(&r).as_deref(),
            Some("invalid_argument"),
            "{name} {args}"
        );
    }
    let r = h.call("get_schema", json!({"target": "nope"})).await;
    assert_eq!(code(&r).as_deref(), Some("not_found"));
}

#[tokio::test]
async fn names_resolve_to_keys_and_say_so() {
    let h = harness(0);
    let r = h
        .call(
            "open_query_tab",
            json!({"target": "prod-eu", "sql": "SELECT 1", "title": "Check"}),
        )
        .await;
    assert_eq!(
        r["structuredContent"]["resolved"],
        json!(cloud("svc-prod").key())
    );
    assert_eq!(r["structuredContent"]["tab"], json!("t1"));
    let a = h.actions.lock().unwrap();
    assert_eq!(
        a[0],
        BridgeAction::OpenQueryTab {
            target: cloud("svc-prod"),
            sql: "SELECT 1".into(),
            title: Some("Check".into())
        }
    );
}

#[tokio::test]
async fn context_is_small_and_names_the_session() {
    let h = harness(0);
    let r = h.call("get_context", json!({})).await;
    let v = &r["structuredContent"];
    assert!(serde_json::to_vec(v).unwrap().len() <= crate::policy::MAX_CONTEXT);
    assert_eq!(v["session"]["label"], json!("claude · acme"));
    assert_eq!(v["selection"]["kind"], json!("target"));
    let r = h.call("get_selected_target", json!({})).await;
    assert_eq!(r["structuredContent"]["target"]["name"], json!("prod-eu"));
    assert_eq!(
        r["structuredContent"]["target"]["facts"]["replicas"],
        json!(3)
    );
    let _ = ErrorCode::NotFound;
    h.snap_tx
        .send_modify(|s| Arc::make_mut(s).selection = Selection::None);
    let r = h.call("get_selected_target", json!({})).await;
    assert_eq!(r["structuredContent"]["target"]["name"], json!("default"));
}
