//! `ChctlQueryApi` (WB-024-c) on WB-005's `FakeChctl` and, for the real subprocess wiring, on
//! WB-004's `ChctlRunner` with `wb-chctl/tests/bin/stub-chctl`. Nothing here runs real chctl.

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use wb_chctl::fake::Scenario;
use wb_chctl::{
    Chctl, ChctlError, ChctlRunner, FakeChctl, Invocation, LineStream, Located, MIN_VERSION,
    Outcome, Output, RunnerConfig, VecSink,
};
use wb_query::chctl::{ChctlQueryApi, NO_AUTO_ENABLE, QUERY_TIMEOUT, refused_auto_enable};
use wb_query::decode::{RowDecoder, WireFormat};
use wb_query::error::{Phase, QueryError, ResolveError};
use wb_query::result::ResultSet;
use wb_query::transport::{Format, QueryEvent, QueryRequest, QueryStream, QueryTransport, collect};

const ORG: &str = "00000000-0000-4000-8000-000000000001";
const SERVICE: &str = "00000000-0000-4000-8000-000000000002";
const CLOUD_CWD: &str = "/home/user/.clickhouse/workbench/home";

/// `workbench/fixtures/`, from this crate (not `wb_chctl::fake::fixtures_dir`, which is fixed
/// when wb-chctl is compiled and can point at another worktree in a shared target dir).
fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

/// Every rule matches the exact argv `ChctlQueryApi` builds (the `--no-auto-enable` one) and,
/// except the last, only with cwd = the cloud cwd. SQL on stdin is not visible to the fake, so
/// the rule is picked by flag.
const SCENARIO: &str = r#"
name = "query-api"
chctl_version = "0.5.0"

[[rule]]
argv = ["cloud", "service", "query", "00000000-0000-4000-8000-000000000002", "--org-id", "00000000-0000-4000-8000-000000000001", "--queries-file", "-", "--no-auto-enable", "--format", "JSONCompactEachRowWithNamesAndTypes", "**"]
cwd = "*/.clickhouse/workbench/home"
when = "auth"
exit = 4
stderr = "chctl/cloud-service-query-auth.stderr"

[[rule]]
argv = ["cloud", "service", "query", "00000000-0000-4000-8000-000000000002", "--org-id", "00000000-0000-4000-8000-000000000001", "--queries-file", "-", "--no-auto-enable", "--format", "JSONCompactEachRowWithNamesAndTypes", "**"]
cwd = "*/.clickhouse/workbench/home"
when = "syntax"
exit = 1
stderr = "chctl/cloud-service-query-syntax-error.stderr"

[[rule]]
argv = ["cloud", "service", "query", "00000000-0000-4000-8000-000000000002", "--org-id", "00000000-0000-4000-8000-000000000001", "--queries-file", "-", "--no-auto-enable", "--format", "JSONCompactEachRowWithNamesAndTypes", "**"]
cwd = "*/.clickhouse/workbench/home"
when = "refused"
exit = 1
stderr = "chctl/cloud-service-query-refused.stderr"

[[rule]]
argv = ["cloud", "service", "query", "00000000-0000-4000-8000-000000000002", "--org-id", "00000000-0000-4000-8000-000000000001", "--queries-file", "-", "--no-auto-enable", "--format", "JSONCompactEachRowWithNamesAndTypes", "**"]
cwd = "*/.clickhouse/workbench/home"
when = "hang"
hang = true

[[rule]]
argv = ["cloud", "service", "query", "00000000-0000-4000-8000-000000000002", "--org-id", "00000000-0000-4000-8000-000000000001", "--queries-file", "-", "--no-auto-enable", "--format", "JSONCompactEachRowWithNamesAndTypes", "**"]
cwd = "*/.clickhouse/workbench/home"
stdout = "chctl/cloud-service-query-select-types.stdout"

# Only the confirmed "Enable Query API" re-run drops the flag.
[[rule]]
argv = ["cloud", "service", "query", "00000000-0000-4000-8000-000000000002", "--org-id", "00000000-0000-4000-8000-000000000001", "--queries-file", "-", "--format", "JSONCompactEachRowWithNamesAndTypes"]
cwd = "*/.clickhouse/workbench/home"
stdout_inline = '''
["n"]
["UInt8"]
[1]
'''
"#;

/// A `Chctl` that keeps every invocation (with its stdin) and answers with a `FakeChctl`.
struct Recording {
    fake: FakeChctl,
    invs: Mutex<Vec<Invocation>>,
}

#[async_trait::async_trait]
impl Chctl for Recording {
    async fn run(&self, inv: Invocation) -> Result<Output, ChctlError> {
        self.invs.lock().unwrap().push(inv.clone());
        self.fake.run(inv).await
    }
    async fn stream_lines(&self, inv: Invocation) -> Result<LineStream, ChctlError> {
        self.invs.lock().unwrap().push(inv.clone());
        self.fake.stream_lines(inv).await
    }
    fn version(&self) -> &semver::Version {
        self.fake.version()
    }
}

impl Recording {
    fn last(&self) -> Invocation {
        self.invs.lock().unwrap().last().cloned().unwrap()
    }
}

fn setup(flag: Option<&str>) -> (Arc<Recording>, Arc<VecSink>, ChctlQueryApi) {
    let sink = VecSink::new();
    let scenario = Scenario::parse(SCENARIO, &fixtures_dir()).unwrap();
    let fake = FakeChctl::new(scenario, sink.clone());
    if let Some(f) = flag {
        fake.set_flag(f);
    }
    let rec = Arc::new(Recording {
        fake,
        invs: Mutex::default(),
    });
    let api = ChctlQueryApi::new(rec.clone(), ORG, SERVICE).cwd(Some(PathBuf::from(CLOUD_CWD)));
    (rec, sink, api)
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| (*x).to_owned()).collect()
}

/// The HTTP fixture the stdout fixture was cut from, decoded as `HttpDirect` would.
fn http_result_set() -> ResultSet {
    let doc: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fixtures_dir().join("http/26.9/select-types.json")).unwrap(),
    )
    .unwrap();
    let body: String = doc["response"]["chunks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["body"].as_str().unwrap())
        .collect();
    let mut dec = RowDecoder::new(WireFormat::CompactWithNamesAndTypes, 100_000);
    let mut events = dec.feed(body.as_bytes());
    events.extend(dec.finish());
    let mut rs = ResultSet::default();
    for ev in events {
        match ev {
            QueryEvent::Schema(s) => rs = ResultSet::new(s),
            QueryEvent::Rows(c) => rs.push(c),
            QueryEvent::Finished(_) => {}
            other => panic!("unexpected {other:?}"),
        }
    }
    rs
}

async fn drain(mut stream: QueryStream) -> Vec<QueryEvent> {
    let mut out = Vec::new();
    while let Some(ev) = stream.next().await {
        out.push(ev);
    }
    out
}

fn last_error(events: &[QueryEvent]) -> &QueryError {
    match events.last() {
        Some(QueryEvent::Failed(e)) => e,
        other => panic!("expected Failed, got {other:?}"),
    }
}

/// Waits (up to 2 s) until the sink's latest record for the one command has finished.
async fn finished_outcome(sink: &VecSink) -> Outcome {
    for _ in 0..200 {
        if let Some(r) = sink.latest().last()
            && r.outcome.is_finished()
        {
            return r.outcome.clone();
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("command never finished: {:?}", sink.latest());
}

#[tokio::test]
async fn argv_is_exact_and_sql_is_only_on_stdin() {
    let (rec, _sink, api) = setup(None);
    let sql = "SELECT 'wb-sentinel-secret' AS s";
    let mut q = QueryRequest::user(sql);
    q.database = Some("analytics".into());
    collect(&api, q).await.unwrap();
    let inv = rec.last();
    assert_eq!(
        inv.args,
        s(&[
            "cloud",
            "service",
            "query",
            SERVICE,
            "--org-id",
            ORG,
            "--queries-file",
            "-",
            NO_AUTO_ENABLE,
            "--format",
            "JSONCompactEachRowWithNamesAndTypes",
            "--database",
            "analytics",
        ])
    );
    assert_eq!(inv.stdin_secret.as_ref().unwrap().expose(), sql);
    assert!(inv.args.iter().all(|a| !a.contains("wb-sentinel")));
    assert!(!format!("{inv:?} {}", inv.display()).contains("wb-sentinel"));
    assert_eq!(inv.cwd.as_deref(), Some(Path::new(CLOUD_CWD)));
    assert_eq!(inv.effective_timeout(), QUERY_TIMEOUT);
    assert!(
        !inv.mutating,
        "a query with --no-auto-enable writes nothing to Cloud"
    );
    assert!(rec.fake.unmatched().is_empty());
    assert_eq!(api.capabilities(), wb_query::transport::Caps::QUERY_API);
}

#[tokio::test]
async fn runs_in_cloud_cwd_and_internal_stdin_is_marked() {
    let (rec, _sink, api) = setup(None);
    let q = QueryRequest::internal("SELECT 1", Default::default()).tag("schema");
    collect(&api, q).await.unwrap();
    let inv = rec.last();
    assert!(
        inv.stdin_secret
            .as_ref()
            .unwrap()
            .expose()
            .starts_with("/* chwb:schema */ ")
    );
    // The rules only match with this cwd, so an answer proves it reached the fake.
    assert_eq!(
        rec.fake.calls().last().unwrap().cwd.as_deref(),
        Some(Path::new(CLOUD_CWD))
    );
    assert!(rec.fake.unmatched().is_empty());

    collect(&api, QueryRequest::internal("SELECT 1", Default::default()))
        .await
        .unwrap();
    assert!(
        rec.last()
            .stdin_secret
            .unwrap()
            .expose()
            .starts_with("/* chwb:internal */ ")
    );
    // Without a cwd no rule matches: the fake answers exit 2 (usage), which surfaces as Chctl.
    let bare = ChctlQueryApi::new(rec.clone(), ORG, SERVICE);
    let err = collect(&bare, QueryRequest::user("SELECT 1"))
        .await
        .unwrap_err();
    assert!(
        matches!(err, QueryError::Chctl(ChctlError::Usage { .. })),
        "{err:?}"
    );
}

#[tokio::test]
async fn stdout_decodes_to_the_same_result_set_as_http() {
    let (_rec, _sink, api) = setup(None);
    let rs = collect(&api, QueryRequest::user("SELECT …")).await.unwrap();
    let http = http_result_set();
    assert_eq!(rs.schema(), http.schema());
    assert_eq!(rs.len(), http.len());
    assert!(!rs.is_empty() && !rs.is_capped());
    for row in 0..rs.len() {
        for col in 0..rs.schema().columns.len() {
            // Debug text, so NaN equals NaN.
            assert_eq!(
                format!("{:?}", rs.cell(row, col)),
                format!("{:?}", http.cell(row, col)),
                "row {row} col {col}"
            );
        }
    }
}

#[tokio::test]
async fn event_order_and_row_cap() {
    let (_rec, _sink, api) = setup(None);
    let events = drain(api.execute(QueryRequest::user("SELECT …")).await.unwrap()).await;
    assert!(matches!(events[0], QueryEvent::Started(ref h) if h.query_id.is_none()));
    assert!(matches!(events[1], QueryEvent::Schema(_)));
    assert!(matches!(events.last(), Some(QueryEvent::Finished(f)) if f.rows == 1));

    let mut q = QueryRequest::user("SELECT …");
    q.max_rows = 0;
    let events = drain(api.execute(q).await.unwrap()).await;
    assert!(
        matches!(events.last(), Some(QueryEvent::Capped { at: 0 })),
        "{events:?}"
    );
    assert!(!events.iter().any(|e| matches!(e, QueryEvent::Finished(_))));
}

#[tokio::test]
async fn exit_four_is_auth() {
    let (_rec, _sink, api) = setup(Some("auth"));
    let err = collect(&api, QueryRequest::user("SELECT 1"))
        .await
        .unwrap_err();
    let QueryError::Auth { message } = err else {
        panic!("{err:?}");
    };
    assert!(!message.is_empty());
}

#[tokio::test]
async fn exit_one_with_a_clickhouse_code_is_a_server_error_mapped_to_the_callers_sql() {
    let (_rec, _sink, api) = setup(Some("syntax"));
    // The stderr fixture points at the `2` of `/* chwb:internal */ SELECT 1 2` (position 30).
    let q = QueryRequest::internal("SELECT 1 2", Default::default());
    let err = collect(&api, q.clone()).await.unwrap_err();
    let QueryError::Server(e) = err else {
        panic!("{err:?}");
    };
    assert_eq!((e.code, e.name.as_deref()), (62, Some("SYNTAX_ERROR")));
    assert_eq!(e.during, Phase::BeforeRows);
    let p = e.position.unwrap();
    assert_eq!(&q.sql[p.byte..=p.byte], "2");
}

#[tokio::test]
async fn refused_binding_offers_enable_and_the_rerun_drops_the_flag() {
    let (rec, _sink, api) = setup(Some("refused"));
    let err = collect(&api, QueryRequest::user("SELECT 1"))
        .await
        .unwrap_err();
    assert!(
        matches!(err, QueryError::Chctl(ChctlError::Runtime { .. })),
        "{err:?}"
    );
    assert!(refused_auto_enable(&err));

    let enable = ChctlQueryApi::new(rec.clone(), ORG, SERVICE)
        .cwd(Some(PathBuf::from(CLOUD_CWD)))
        .allow_auto_enable();
    let rs = collect(&enable, QueryRequest::user("SELECT 1"))
        .await
        .unwrap();
    assert_eq!(rs.len(), 1);
    let inv = rec.last();
    assert!(!inv.args.iter().any(|a| a == NO_AUTO_ENABLE));
    assert!(inv.mutating, "binding the key is a Cloud write");
    assert!(rec.fake.unmatched().is_empty());
}

#[tokio::test]
async fn cancel_kills_the_child_and_may_complete() {
    let (_rec, sink, api) = setup(Some("hang"));
    let q = QueryRequest::user("SELECT sleep(3)");
    let id = q.query_id.clone();
    let mut stream = api.execute(q).await.unwrap();
    assert!(matches!(stream.next().await, Some(QueryEvent::Started(_))));
    api.cancel(&id).await.unwrap();
    let events = drain(stream).await;
    assert_eq!(
        last_error(&events),
        &QueryError::Cancelled { may_complete: true }
    );
    // The invocation was dropped, so the fake's tracker records `Cancelled`.
    assert_eq!(finished_outcome(&sink).await, Outcome::Cancelled);
    // Cancelling again (or an unknown id) is harmless.
    api.cancel(&id).await.unwrap();
    api.cancel("nope").await.unwrap();
}

#[tokio::test]
async fn dropping_the_stream_kills_the_child() {
    let (_rec, sink, api) = setup(Some("hang"));
    let stream = api.execute(QueryRequest::user("SELECT 1")).await.unwrap();
    drop(stream);
    assert_eq!(finished_outcome(&sink).await, Outcome::Cancelled);
}

#[tokio::test]
async fn raw_format_passes_lines_through_as_bytes() {
    let (rec, _sink, api) = setup(None);
    let mut q = QueryRequest::user("SELECT 1");
    q.format = Format::Raw("JSONCompactEachRowWithNamesAndTypes".into());
    let events = drain(api.execute(q).await.unwrap()).await;
    let bytes: Vec<u8> = events
        .iter()
        .filter_map(|e| match e {
            QueryEvent::Bytes(b) => Some(b.to_vec()),
            _ => None,
        })
        .flatten()
        .collect();
    let expected =
        std::fs::read(fixtures_dir().join("chctl/cloud-service-query-select-types.stdout"))
            .unwrap();
    assert_eq!(bytes, expected);
    assert!(!events.iter().any(|e| matches!(e, QueryEvent::Schema(_))));
    assert!(matches!(events.last(), Some(QueryEvent::Finished(_))));
    assert!(rec.fake.unmatched().is_empty());
}

#[test]
fn for_target_only_takes_cloud_services() {
    use wb_core::TargetId;
    let (rec, _sink, _api) = setup(None);
    let svc = TargetId::CloudService {
        org: ORG.into(),
        id: SERVICE.into(),
    };
    assert!(ChctlQueryApi::for_target(rec.clone(), &svc).is_ok());
    let pg = TargetId::CloudPostgres {
        org: ORG.into(),
        id: SERVICE.into(),
    };
    assert_eq!(
        ChctlQueryApi::for_target(rec, &pg).err(),
        Some(ResolveError::Unsupported)
    );
}

// The real subprocess wiring, with WB-004's stub standing in for clickhousectl.

fn stub_runner(env: Vec<(String, String)>) -> Arc<ChctlRunner> {
    let located = Located {
        bin: Path::new(env!("CARGO_MANIFEST_DIR")).join("../wb-chctl/tests/bin/stub-chctl"),
        version: MIN_VERSION,
    };
    let cfg = RunnerConfig {
        base_env: env,
        ..RunnerConfig::default()
    };
    Arc::new(ChctlRunner::new(located, cfg, VecSink::new()))
}

fn pid_alive(pid: &str) -> bool {
    std::process::Command::new("kill")
        .args(["-0", pid.trim()])
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[tokio::test(flavor = "multi_thread")]
async fn stub_receives_sql_on_stdin_and_streams_rows() {
    let dir = tempfile::tempdir().unwrap();
    let stdin = dir.path().join("stdin");
    let args = dir.path().join("args");
    let stdout = fixtures_dir().join("chctl/cloud-service-query-select-types.stdout");
    let env = |k: &str, p: &Path| (k.to_owned(), p.to_string_lossy().into_owned());
    let runner = stub_runner(vec![
        env("STUB_STDIN_DUMP", &stdin),
        env("STUB_ARGS_DUMP", &args),
        env("STUB_STDOUT_FILE", &stdout),
    ]);
    let api = ChctlQueryApi::new(runner, ORG, SERVICE).cwd(Some(dir.path().to_owned()));
    let q = QueryRequest::internal("SELECT 1", Default::default());
    let rs = collect(&api, q).await.unwrap();
    assert_eq!(rs.len(), http_result_set().len());
    assert_eq!(
        std::fs::read_to_string(&stdin).unwrap(),
        "/* chwb:internal */ SELECT 1"
    );
    let argv: Vec<String> = std::fs::read_to_string(&args)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(argv, api.invocation(&QueryRequest::user("x")).args);
}

#[tokio::test(flavor = "multi_thread")]
async fn stub_cancel_and_cap_kill_the_process() {
    let dir = tempfile::tempdir().unwrap();
    let stdout = fixtures_dir().join("chctl/cloud-service-query-select-types.stdout");
    for capped in [false, true] {
        let pidfile = dir.path().join(format!("pid-{capped}"));
        let env = |k: &str, v: &str| (k.to_owned(), v.to_owned());
        let runner = stub_runner(vec![
            env("STUB_PIDFILE", &pidfile.to_string_lossy()),
            env("STUB_STDOUT_FILE", &stdout.to_string_lossy()),
            env("STUB_SLEEP", "30"),
        ]);
        let api = ChctlQueryApi::new(runner, ORG, SERVICE);
        let mut q = QueryRequest::user("SELECT 1");
        if capped {
            q.max_rows = 0;
        }
        let id = q.query_id.clone();
        let mut stream = api.execute(q).await.unwrap();
        let mut pid = String::new();
        for _ in 0..200 {
            pid = std::fs::read_to_string(&pidfile).unwrap_or_default();
            if !pid.trim().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!pid.trim().is_empty(), "the stub never started");
        let events = if capped {
            drain(stream).await
        } else {
            assert!(matches!(stream.next().await, Some(QueryEvent::Started(_))));
            assert!(pid_alive(&pid), "the stub sleeps until it is killed");
            api.cancel(&id).await.unwrap();
            drain(stream).await
        };
        match events.last() {
            Some(QueryEvent::Capped { at: 0 }) if capped => {}
            Some(QueryEvent::Failed(QueryError::Cancelled { may_complete: true })) if !capped => {}
            other => panic!("capped={capped}: {other:?}"),
        }
        let mut dead = false;
        for _ in 0..200 {
            if !pid_alive(&pid) {
                dead = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(dead, "capped={capped}: the child outlived its query");
    }
}
