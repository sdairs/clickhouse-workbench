//! `HttpDirect` on `FakeClickHouse` (WB-024-b): request shape, streaming, the row cap, cancel,
//! error mapping and the `readonly=1` fallback, over the hand-written cassettes in
//! `workbench/fixtures/http/handwritten/` and the captured ones beside them.

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design

use std::path::{Path, PathBuf};
use std::time::Duration;

use wb_chctl::Secret;
use wb_query::error::{ConnectHint, Phase, QueryError};
use wb_query::fake::FakeClickHouse;
use wb_query::http::request::PINNED;
use wb_query::http::{HttpDirect, HttpEndpoint, READONLY_CHECK_SQL, ServerInfo, Site};
use wb_query::result::CellRef;
use wb_query::transport::{
    Format, ProgressSource, QueryEvent, QueryRequest, QueryStream, QueryTransport, collect,
};

const SENTINEL: &str = "wb-sentinel-secret";

fn cassette(dir: &str, case: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/http")
        .join(dir)
        .join(format!("{case}.json"))
}

async fn fake(case: &str) -> FakeClickHouse {
    FakeClickHouse::start(&cassette("handwritten", case)).await
}

fn local(f: &FakeClickHouse) -> HttpDirect {
    HttpDirect::new(HttpEndpoint::local(f.port())).unwrap()
}

/// A 24.10-like server: no `…WithProgress`, so the wire is `…WithNamesAndTypes`.
fn known(h: HttpDirect) -> HttpDirect {
    h.with_server_info(ServerInfo {
        version: "24.10.4.191".into(),
        progress_format: false,
        ..ServerInfo::default()
    })
}

async fn events(mut s: QueryStream) -> Vec<QueryEvent> {
    let mut out = Vec::new();
    while let Some(ev) = s.next().await {
        out.push(ev);
    }
    out
}

fn failure(evs: &[QueryEvent]) -> Option<&QueryError> {
    evs.iter().find_map(|e| match e {
        QueryEvent::Failed(e) => Some(e),
        _ => None,
    })
}

#[tokio::test]
async fn request_shape_on_the_wire() {
    let f = fake("select-one").await;
    let h = HttpDirect::new(HttpEndpoint::local(f.port()).password(Some(Secret::from(SENTINEL))))
        .unwrap();
    let mut q = QueryRequest::user("SELECT 1 AS n");
    q.readonly = true;
    q.database = Some("analytics".into());
    q.params.insert("x".into(), "1".into());
    q.settings.insert("max_threads".into(), "2".into());
    let rs = collect(&h, q.clone()).await.unwrap();
    assert_eq!(rs.len(), 1);
    assert_eq!(rs.cell(0, 0), CellRef::UInt(1));

    let reqs = f.requests();
    assert_eq!(reqs.len(), 2, "probe, then the query");
    // The probe: sessionless, marked, read-only.
    assert!(
        reqs[0]
            .body
            .starts_with("/* chwb:probe */ SELECT version()")
    );
    assert_eq!(reqs[0].param("session_id"), None);
    assert_eq!(reqs[0].param("readonly"), Some("2"));
    // The built-in probe answer is a 26.9 server with in-band progress.
    assert_eq!(h.capabilities().progress, ProgressSource::InBand);

    let r = &reqs[1];
    assert_eq!((r.method.as_str(), r.path.as_str()), ("POST", "/"));
    assert_eq!(r.body.as_bytes(), q.sql.as_bytes(), "SQL byte-identical");
    assert_eq!(r.param("query_id"), Some(q.query_id.as_str()));
    assert_eq!(
        r.param("default_format"),
        Some("JSONCompactEachRowWithProgress")
    );
    assert_eq!(r.param("database"), Some("analytics"));
    assert_eq!(r.param("param_x"), Some("1"));
    assert_eq!(r.param("readonly"), Some("2"));
    assert_eq!(r.param("max_threads"), Some("2"));
    for (k, v) in PINNED {
        assert_eq!(r.param(k), Some(v), "{k}");
    }
    assert_eq!(
        r.param("cancel_http_readonly_queries_on_client_close"),
        Some("1")
    );
    assert_eq!(r.param("wait_end_of_query"), None, "row-returning");
    assert_eq!(r.param("enable_http_compression"), None, "local");
    assert_eq!(r.param("send_progress_in_http_headers"), None);
    // Credentials only in headers: the key reached the fake, never the URL.
    assert_eq!(r.header("x-clickhouse-user"), Some("default"));
    assert!(r.has_key);
    for r in &reqs {
        assert!(!r.query.contains(SENTINEL) && !r.query.contains("password"));
        assert!(!format!("{r:?}").contains(SENTINEL));
    }
    assert!(!format!("{h:?}").contains(SENTINEL));
}

#[tokio::test]
async fn statements_without_rows_wait_for_the_end() {
    let f = fake("select-one").await;
    let h = known(local(&f));
    let _ = h
        .execute(QueryRequest::user(
            "CREATE TABLE t (x UInt8) ENGINE = Memory",
        ))
        .await;
    let r = &f.requests()[0];
    assert_eq!(r.param("wait_end_of_query"), Some("1"));
    let mut q = QueryRequest::user("SELECT 1 AS n");
    q.format = Format::Raw("CSV".into());
    let _ = h.execute(q).await;
    let r = &f.requests()[1];
    assert_eq!(r.param("default_format"), Some("CSV"));
    assert_eq!(
        r.param("output_format_json_quote_denormals"),
        None,
        "raw: server defaults"
    );
}

#[tokio::test]
async fn non_local_endpoints_ask_for_compression() {
    let f = fake("select-one").await;
    let ep = HttpEndpoint::remote(Site::Remote, "127.0.0.1", f.port(), false, "analyst");
    let h = known(HttpDirect::new(ep).unwrap());
    collect(&h, QueryRequest::user("SELECT 1 AS n"))
        .await
        .unwrap();
    let r = &f.requests()[0];
    assert_eq!(r.param("enable_http_compression"), Some("1"));
    assert!(
        r.header("accept-encoding")
            .is_some_and(|v| v.contains("zstd") && v.contains("gzip"))
    );
    assert_eq!(r.header("x-clickhouse-user"), Some("analyst"));
    assert!(!r.has_key);
}

#[tokio::test]
async fn hundred_thousand_rows_stream_before_the_body_ends() {
    let f = fake("generate-100k").await;
    let h = local(&f);
    let q = QueryRequest::user("SELECT number AS n, toString(number) AS s FROM numbers(100000)");
    let id = q.query_id.clone();
    let mut s = h.execute(q).await.unwrap();
    let mut first_rows_while_open = None;
    let mut rows = 0;
    let mut finished = None;
    while let Some(ev) = s.next().await {
        match ev {
            QueryEvent::Rows(c) => {
                first_rows_while_open.get_or_insert(!f.completed(&id));
                rows += c.len();
            }
            QueryEvent::Finished(fin) => finished = Some(fin.rows),
            QueryEvent::Failed(e) => panic!("{e}"),
            _ => {}
        }
    }
    assert_eq!(
        first_rows_while_open,
        Some(true),
        "rows before the body ended"
    );
    assert_eq!((rows, finished), (100_000, Some(100_000)));
    assert!(f.completed(&id));
}

#[tokio::test]
async fn cap_ends_the_stream_and_kills_the_query() {
    let f = fake("generate-100k").await;
    let h = local(&f);
    let mut q =
        QueryRequest::user("SELECT number AS n, toString(number) AS s FROM numbers(100000)");
    q.max_rows = 1000;
    let evs = events(h.execute(q.clone()).await.unwrap()).await;
    let rows: usize = evs
        .iter()
        .map(|e| match e {
            QueryEvent::Rows(c) => c.len(),
            _ => 0,
        })
        .sum();
    assert_eq!(rows, 1000);
    assert!(matches!(evs.last(), Some(QueryEvent::Capped { at: 1000 })));
    let id = q.query_id.clone();
    assert!(
        f.wait_for(Duration::from_secs(5), |r| r
            .iter()
            .any(|r| r.is_kill() && r.param("param_qid") == Some(id.as_str())))
            .await,
        "KILL QUERY reached the fake"
    );
    let kill = f.requests().into_iter().find(|r| r.is_kill()).unwrap();
    assert!(
        kill.body
            .starts_with("/* chwb:cancel */ KILL QUERY WHERE query_id = {qid:String} ASYNC")
    );
    assert_eq!(kill.param("session_id"), None);
    assert_eq!(kill.param("readonly"), None);
    assert!(
        !f.completed(&id),
        "the body was dropped, not read to the end"
    );
    // collect() reports the cap too.
    let mut q = QueryRequest::user("SELECT number FROM numbers(100000)");
    q.max_rows = 10;
    assert!(collect(&h, q).await.unwrap().is_capped());
}

#[tokio::test]
async fn cancel_drops_the_stream_and_sends_kill() {
    let f = fake("cancel-hang").await;
    let h = known(local(&f));
    let q = QueryRequest::user("SELECT number FROM system.numbers WHERE sleepEachRow(1) = 0");
    let mut s = h.execute(q.clone()).await.unwrap();
    assert!(matches!(s.next().await, Some(QueryEvent::Started(_))));
    assert!(matches!(s.next().await, Some(QueryEvent::Schema(_))));
    h.cancel(&q.query_id).await.unwrap();
    let rest = events(s).await;
    assert_eq!(
        failure(&rest),
        Some(&QueryError::Cancelled {
            may_complete: false
        })
    );
    assert!(f.killed().contains(&q.query_id));
}

#[tokio::test]
async fn kill_ends_a_hung_stream_with_cancelled() {
    // A KILL from elsewhere (WB-027's poller, another client): the fake writes 394 and closes.
    let f = fake("cancel-hang").await;
    let h = known(local(&f));
    let q = QueryRequest::user("SELECT number FROM system.numbers WHERE sleepEachRow(1) = 0");
    let s = h.execute(q.clone()).await.unwrap();
    h.kill(&q.query_id).await.unwrap();
    let evs = events(s).await;
    assert_eq!(
        failure(&evs),
        Some(&QueryError::Cancelled {
            may_complete: false
        })
    );
}

#[tokio::test]
async fn auth_failed_is_auth() {
    let f = fake("auth-failed").await;
    let h = local(&f);
    let e = h.execute(QueryRequest::user("SELECT 1")).await.unwrap_err();
    assert!(matches!(e, QueryError::Auth { .. }), "{e:?}");
    // Not cached: the next query probes again.
    let _ = h.execute(QueryRequest::user("SELECT 1")).await;
    let probes = f
        .requests()
        .iter()
        .filter(|r| r.body.starts_with("/* chwb:probe */"))
        .count();
    assert_eq!(probes, 2);
}

#[tokio::test]
async fn refused_port_is_local_not_listening() {
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let h = HttpDirect::new(HttpEndpoint::local(port)).unwrap();
    let e = h.execute(QueryRequest::user("SELECT 1")).await.unwrap_err();
    let QueryError::Connect { hint, message } = e else {
        panic!("connect error: {e:?}");
    };
    assert_eq!(hint, ConnectHint::LocalNotListening);
    assert!(
        !message.contains("127.0.0.1"),
        "no URL in the message: {message}"
    );
}

#[tokio::test]
async fn truncated_chunked_is_truncated() {
    let f = fake("truncated-chunked").await;
    let h = known(local(&f));
    let evs = events(
        h.execute(QueryRequest::user("SELECT number FROM numbers(3)"))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(failure(&evs), Some(&QueryError::Truncated { rows: 2 }));
}

#[tokio::test]
async fn explicit_format_streams_bytes() {
    let f = fake("explicit-format-csv").await;
    let h = local(&f);
    let evs = events(
        h.execute(QueryRequest::user("SELECT 1 AS n, 'a' AS s FORMAT CSV"))
            .await
            .unwrap(),
    )
    .await;
    assert!(
        !evs.iter()
            .any(|e| matches!(e, QueryEvent::Schema(_) | QueryEvent::Rows(_)))
    );
    let bytes: Vec<u8> = evs
        .iter()
        .filter_map(|e| match e {
            QueryEvent::Bytes(b) => Some(b.to_vec()),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(bytes, b"1,\"a\"\n");
    let QueryEvent::Started(h) = &evs[0] else {
        panic!("started first");
    };
    assert_eq!(h.format.as_deref(), Some("CSV"));
    assert!(matches!(evs.last(), Some(QueryEvent::Finished(_))));
}

#[tokio::test]
async fn readonly_profile_retries_once_without_optional_settings() {
    let f = fake("readonly-setting").await;
    let h = local(&f);
    let rs = collect(&h, QueryRequest::user("SELECT 1 AS n"))
        .await
        .unwrap();
    assert_eq!(rs.len(), 1);
    assert!(h.is_minimal());
    let reqs = f.requests();
    // Probe refused (164), the profile check (1), probe retried minimal, then the query minimal
    // from the start.
    assert_eq!(reqs.len(), 4);
    assert!(reqs[1].body.contains(READONLY_CHECK_SQL));
    assert_eq!(reqs[1].param("session_id"), None);
    assert_eq!(
        reqs[0].param("output_format_json_quote_denormals"),
        Some("1")
    );
    for r in &reqs[1..] {
        assert_eq!(r.param("output_format_json_quote_denormals"), None);
        assert_eq!(r.param("readonly"), None);
        assert_eq!(
            r.param("cancel_http_readonly_queries_on_client_close"),
            None
        );
        assert!(r.param("default_format").is_some());
    }

    // A known server: the query itself is refused once, then retried.
    let f = fake("readonly-setting").await;
    let h = known(local(&f));
    collect(&h, QueryRequest::user("SELECT 1 AS n"))
        .await
        .unwrap();
    let reqs = f.requests();
    assert_eq!(reqs.len(), 3);
    assert!(
        reqs[0]
            .param("output_format_json_quote_denormals")
            .is_some()
    );
    assert!(reqs[1].body.contains(READONLY_CHECK_SQL));
    assert!(
        reqs[2]
            .param("output_format_json_quote_denormals")
            .is_none()
    );
}

#[tokio::test]
async fn readonly_2_refusing_a_write_is_not_retried() {
    // D-12: a prod tab's `readonly=2` refuses `DROP TABLE` with 164. The profile check says the
    // user is not read-only, so the 164 stands: the DROP is never re-sent without `readonly`,
    // and the transport keeps `readonly=2` for later requests.
    let f = fake("readonly-write").await;
    let h = known(local(&f));
    let mut q = QueryRequest::user("DROP TABLE t");
    q.readonly = true;
    let Err(QueryError::Server(e)) = h.execute(q).await else {
        panic!("expected a server error");
    };
    assert_eq!(e.code, 164);
    assert!(!h.is_minimal());
    let reqs = f.requests();
    let drops: Vec<_> = reqs.iter().filter(|r| r.body == "DROP TABLE t").collect();
    assert_eq!(drops.len(), 1, "the DROP was re-sent");
    assert_eq!(drops[0].param("readonly"), Some("2"));
    // The only other request is the sessionless, read-only profile check.
    assert_eq!(reqs.len(), 2);
    assert!(reqs[1].body.contains(READONLY_CHECK_SQL));

    let mut q = QueryRequest::user("SELECT 1 AS n");
    q.readonly = true;
    let rs = collect(&h, q).await.unwrap();
    assert_eq!(rs.len(), 1);
    let reqs = f.requests();
    assert_eq!(reqs.len(), 3);
    assert_eq!(reqs[2].param("readonly"), Some("2"));
    assert!(!h.is_minimal());
}

#[tokio::test]
async fn captured_cassettes_replay_through_http_direct() {
    // A 26.9 capture: the request carried session_timezone=UTC, so this one does too.
    let f = FakeClickHouse::start(&cassette("26.9", "midstream-tagged")).await;
    let h = known(local(&f));
    let sql = "SELECT number, toString(number) AS s, throwIf(number = 300, 'boom') AS x FROM system.numbers WHERE sleepEachRow(0.001) = 0 LIMIT 1000 SETTINGS max_block_size = 10, max_threads = 1";
    let mut q = QueryRequest::user(sql);
    q.settings.insert("session_timezone".into(), "UTC".into());
    let evs = events(h.execute(q.clone()).await.unwrap()).await;
    let Some(QueryError::Server(e)) = failure(&evs) else {
        panic!("server error: {evs:?}");
    };
    assert!(matches!(e.during, Phase::AfterRows(n) if n > 0));
    let QueryEvent::Started(headers) = &evs[0] else {
        panic!("started first");
    };
    assert_eq!(
        headers.query_id.as_deref(),
        Some(q.query_id.as_str()),
        "id rewritten"
    );

    // A pre-body syntax error: `execute` fails with the position in the caller's SQL.
    let f = FakeClickHouse::start(&cassette("26.9", "syntax-error")).await;
    let h = known(local(&f));
    let mut q = QueryRequest::user("SELECT 1,\nFROM t AS 2 2");
    q.settings.insert("session_timezone".into(), "UTC".into());
    let Err(QueryError::Server(e)) = h.execute(q).await else {
        panic!("server error");
    };
    assert_eq!((e.code, e.during), (62, Phase::BeforeRows));
    assert_eq!(e.position.map(|p| p.byte), Some(20));
}

#[tokio::test]
async fn captured_26_6_probe_and_session_not_found() {
    // The probe as a 26.6 server answered it (its subquery column is `Nullable(UInt64)`). The
    // capture also set session_timezone=UTC, which HttpDirect's probe does not, so drop it.
    let mut c = wb_query::fake::cassette::load(&cassette("26.6", "probe")).unwrap();
    c[0].request.params.remove("session_timezone");
    let f = FakeClickHouse::with(c).await;
    let h = local(&f);
    let info = h.server_info().await.unwrap();
    assert_eq!(info.version, "26.6.1.93");
    assert!(info.progress_format);
    assert_eq!(h.capabilities().progress, ProgressSource::InBand);
    assert_eq!(f.requests().len(), 1, "probed once");
    h.server_info().await.unwrap();
    assert_eq!(f.requests().len(), 1, "cached");

    // 372 as 26.6 sends it (HTTP 500 with the code header) maps to the code Session renews on.
    let c = wb_query::fake::cassette::load(&cassette("26.6", "session-not-found")).unwrap();
    let resp = &c[0].response;
    let headers = wb_query::transport::ServerHeaders::from_pairs(
        resp.headers.iter().map(|(k, v)| (k.as_str(), v.as_str())),
    );
    let body = String::from_utf8(resp.chunks[0].bytes().unwrap()).unwrap();
    let e = wb_query::http::exception::status_error(resp.status, &headers, &body);
    let QueryError::Server(e) = e else {
        panic!("server error: {e:?}");
    };
    assert_eq!(
        (resp.status, e.code),
        (500, wb_query::http::exception::SESSION_NOT_FOUND)
    );
    assert_eq!(e.name.as_deref(), Some("SESSION_NOT_FOUND"));
}

/// Against a real server you started yourself (never in CI):
/// `WB_LIVE_CLICKHOUSE_PORT=8123 cargo test -p wb-query --test http live_local -- --ignored`.
#[tokio::test]
#[ignore = "needs a local ClickHouse server (WB_LIVE_CLICKHOUSE_PORT)"]
async fn live_local() {
    use wb_query::session::Session;
    let port: u16 = std::env::var("WB_LIVE_CLICKHOUSE_PORT")
        .expect("WB_LIVE_CLICKHOUSE_PORT")
        .parse()
        .unwrap();
    let h = HttpDirect::new(HttpEndpoint::local(port)).unwrap();
    let info = h.server_info().await.unwrap();
    assert!(!info.version.is_empty());
    // Rows, a pinned setting in effect (NaN quoted), the marker accepted.
    let rs = collect(
        &h,
        QueryRequest::internal(
            "SELECT number AS n, nan AS f FROM numbers(3)",
            Default::default(),
        ),
    )
    .await
    .unwrap();
    assert_eq!(rs.len(), 3);
    assert!(matches!(rs.cell(2, 0), CellRef::UInt(2)));
    assert!(matches!(rs.cell(0, 1), CellRef::Float(f) if f.is_nan()));
    // Cap and KILL on a long stream.
    let mut q = QueryRequest::user("SELECT number FROM system.numbers");
    q.max_rows = 5000;
    let evs = events(h.execute(q).await.unwrap()).await;
    assert!(
        matches!(evs.last(), Some(QueryEvent::Capped { at: 5000 })),
        "{:?}",
        evs.last()
    );
    // Syntax error position in a marked query maps to the caller's SQL.
    let q = QueryRequest::internal("SELECT 1 2", Default::default());
    let Err(QueryError::Server(e)) = h.execute(q).await else {
        panic!("syntax error");
    };
    assert_eq!((e.code, e.position.map(|p| p.byte)), (62, Some(9)));
    // Sessions: SET persists; a lost session is renewed with the SET replayed.
    let mut s = Session::new();
    let set = "SET max_threads = 3";
    events(s.run(&h, QueryRequest::user(set)).await.unwrap()).await;
    s.record(&wb_query::split::split(set)[0], set);
    let rs = collect_in(&mut s, &h, "SELECT getSetting('max_threads')").await;
    assert!(
        matches!(rs.cell(0, 0), CellRef::UInt(3)),
        "{:?}",
        rs.cell(0, 0)
    );
    // Cancel a hung query.
    let q =
        QueryRequest::user("SELECT sleepEachRow(1) FROM numbers(30) SETTINGS max_block_size = 1");
    let mut st = h.execute(q.clone()).await.unwrap();
    assert!(matches!(st.next().await, Some(QueryEvent::Started(_))));
    h.cancel(&q.query_id).await.unwrap();
    let rest = events(st).await;
    assert!(
        matches!(failure(&rest), Some(QueryError::Cancelled { .. })),
        "{rest:?}"
    );
    // A non-local endpoint asks for compression; reqwest decodes it while streaming.
    let ep = HttpEndpoint::remote(Site::Remote, "127.0.0.1", port, false, "default");
    let z = HttpDirect::new(ep).unwrap();
    let rs = collect(
        &z,
        QueryRequest::user("SELECT number, toString(number) FROM numbers(20000)"),
    )
    .await
    .unwrap();
    assert_eq!(rs.len(), 20000);
    // A `readonly=1` user (WB_LIVE_READONLY_USER, no password): one 164, then minimal.
    if let Ok(user) = std::env::var("WB_LIVE_READONLY_USER") {
        let mut ep = HttpEndpoint::local(port);
        ep.user = user;
        let ro = HttpDirect::new(ep).unwrap();
        let rs = collect(&ro, QueryRequest::user("SELECT 1 AS n"))
            .await
            .unwrap();
        assert_eq!(rs.len(), 1);
        assert!(ro.is_minimal());
        assert!(ro.server_info().await.unwrap().progress_format);
    }
}

#[cfg(test)]
async fn collect_in(
    s: &mut wb_query::session::Session,
    h: &HttpDirect,
    sql: &str,
) -> wb_query::result::ResultSet {
    let mut st = s.run(h, QueryRequest::user(sql)).await.unwrap();
    let mut rs = wb_query::result::ResultSet::default();
    while let Some(ev) = st.next().await {
        match ev {
            QueryEvent::Schema(sc) => rs = wb_query::result::ResultSet::new(sc),
            QueryEvent::Rows(c) => rs.push(c),
            QueryEvent::Failed(e) => panic!("{e}"),
            _ => {}
        }
    }
    rs
}
