//! `FakeClickHouse` (feature `fake`, WB-024-b): a local HTTP server on `127.0.0.1:0` that
//! replays [`cassette`]s, so nothing downstream needs a real server.
//!
//! It records every request (parameters, headers without `X-ClickHouse-Key`, body) for
//! assertions. A `KILL QUERY` request (by `param_qid` or a quoted `query_id = '…'`) marks that
//! query killed, which ends a `hang` response with a `QUERY_WAS_CANCELLED` exception. Requests no
//! cassette matches get two built-in answers: the `HttpDirect` probe (a 26.9 server with
//! `JSONCompactEachRowWithProgress`) and `KILL QUERY`; anything else is an HTTP 500 naming the
//! miss, so a test fails loudly.

pub mod cassette;

use std::collections::{BTreeMap, HashSet};
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::BodyExt as _;
use hyper::body::{Frame, Incoming};
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use regex::Regex;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

pub use cassette::Cassette;
use cassette::{End, generate};

/// A request as the fake received it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedRequest {
    pub method: String,
    pub path: String,
    /// The raw query string (everything after `?`), to check nothing secret is in the URL.
    pub query: String,
    pub params: BTreeMap<String, String>,
    /// Lower-cased names; `x-clickhouse-key` is never recorded.
    pub headers: Vec<(String, String)>,
    pub body: String,
    /// The request carried an `X-ClickHouse-Key` header.
    pub has_key: bool,
}

impl RecordedRequest {
    pub fn param(&self, k: &str) -> Option<&str> {
        self.params.get(k).map(String::as_str)
    }

    pub fn header(&self, k: &str) -> Option<&str> {
        let k = k.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(n, _)| *n == k)
            .map(|(_, v)| v.as_str())
    }

    /// Whether this is a `KILL QUERY` request.
    pub fn is_kill(&self) -> bool {
        kill_re().is_match(&self.body)
    }
}

struct Loaded {
    c: Cassette,
    re: Option<Regex>,
    used: usize,
}

struct State {
    cassettes: Mutex<Vec<Loaded>>,
    requests: Mutex<Vec<RecordedRequest>>,
    killed: watch::Sender<HashSet<String>>,
    /// Query ids whose response body was written to the end.
    completed: Mutex<HashSet<String>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The replay server. Dropping it stops accepting connections.
pub struct FakeClickHouse {
    addr: SocketAddr,
    state: Arc<State>,
    task: JoinHandle<()>,
}

impl Drop for FakeClickHouse {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeClickHouse {
    /// Serve the cassettes in a file or directory. Panics on an unreadable cassette (a broken
    /// fixture is a test bug).
    pub async fn start(cassettes: &Path) -> Self {
        let c = cassette::load(cassettes).unwrap_or_else(|e| panic!("cassettes: {e}"));
        Self::with(c).await
    }

    /// Serve these cassettes.
    pub async fn with(cassettes: Vec<Cassette>) -> Self {
        let loaded = cassettes
            .into_iter()
            .map(|c| {
                let re = c.request.sql_regex.as_deref().map(|r| {
                    Regex::new(r).unwrap_or_else(|e| panic!("cassette {}: sql_regex: {e}", c.case))
                });
                Loaded { c, re, used: 0 }
            })
            .collect();
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap_or_else(|e| panic!("bind: {e}"));
        let addr = listener
            .local_addr()
            .unwrap_or_else(|e| panic!("local_addr: {e}"));
        let state = Arc::new(State {
            cassettes: Mutex::new(loaded),
            requests: Mutex::default(),
            killed: watch::Sender::new(HashSet::new()),
            completed: Mutex::default(),
        });
        let s = state.clone();
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let s = s.clone();
                tokio::spawn(async move {
                    let svc = hyper::service::service_fn(move |req| handle(s.clone(), req));
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), svc)
                        .await;
                });
            }
        });
        FakeClickHouse { addr, state, task }
    }

    /// `http://127.0.0.1:<port>`.
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// Every request so far, in arrival order.
    pub fn requests(&self) -> Vec<RecordedRequest> {
        lock(&self.state.requests).clone()
    }

    /// Whether the response to `query_id` was written to its end (`clean` ends only).
    pub fn completed(&self, query_id: &str) -> bool {
        lock(&self.state.completed).contains(query_id)
    }

    /// Query ids a `KILL QUERY` named.
    pub fn killed(&self) -> HashSet<String> {
        self.state.killed.borrow().clone()
    }

    /// Wait until `f` holds for the recorded requests (polling), up to `timeout`.
    pub async fn wait_for(
        &self,
        timeout: Duration,
        f: impl Fn(&[RecordedRequest]) -> bool,
    ) -> bool {
        let until = tokio::time::Instant::now() + timeout;
        loop {
            if f(&self.requests()) {
                return true;
            }
            if tokio::time::Instant::now() >= until {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

fn kill_re() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\bKILL\s+QUERY\b").unwrap_or_else(|e| panic!("kill regex: {e}"))
    })
}

fn kill_target(r: &RecordedRequest) -> Option<String> {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    if let Some(id) = r.param("param_qid") {
        return Some(id.to_owned());
    }
    let re = RE.get_or_init(|| {
        Regex::new(r"(?i)query_id\s*=\s*'([^']*)'").unwrap_or_else(|e| panic!("id regex: {e}"))
    });
    re.captures(&r.body).map(|c| c[1].to_owned())
}

type Chan = mpsc::Sender<Result<Bytes, std::io::Error>>;

/// A response body fed from a channel; an `Err` item aborts the connection mid-chunk.
pub struct ChanBody(mpsc::Receiver<Result<Bytes, std::io::Error>>);

impl hyper::body::Body for ChanBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, std::io::Error>>> {
        self.0.poll_recv(cx).map(|o| o.map(|r| r.map(Frame::data)))
    }
}

async fn record(req: Request<Incoming>) -> RecordedRequest {
    let method = req.method().to_string();
    let path = req.uri().path().to_owned();
    let query = req.uri().query().unwrap_or_default().to_owned();
    let params = reqwest::Url::parse(&format!("http://fake/?{query}"))
        .map(|u| u.query_pairs().into_owned().collect())
        .unwrap_or_default();
    let mut has_key = false;
    let headers = req
        .headers()
        .iter()
        .filter_map(|(k, v)| {
            if k.as_str() == "x-clickhouse-key" {
                has_key = true;
                return None;
            }
            Some((k.as_str().to_owned(), v.to_str().unwrap_or("").to_owned()))
        })
        .collect();
    let body = req
        .into_body()
        .collect()
        .await
        .map(|b| String::from_utf8_lossy(&b.to_bytes()).into_owned())
        .unwrap_or_default();
    RecordedRequest {
        method,
        path,
        query,
        params,
        headers,
        body,
        has_key,
    }
}

fn matches(l: &Loaded, r: &RecordedRequest) -> bool {
    let q = &l.c.request;
    if l.c.times.is_some_and(|t| l.used >= t) {
        return false;
    }
    let sql_ok = match (&q.sql, &l.re) {
        (Some(s), _) => *s == r.body,
        (None, Some(re)) => re.is_match(&r.body),
        (None, None) => true,
    };
    sql_ok
        && q.params
            .iter()
            .filter(|(k, _)| *k != "query_id")
            .all(|(k, v)| r.param(k) == Some(v.as_str()))
        && q.absent.iter().all(|k| r.param(k).is_none())
}

const PROBE_BODY: &str = "[\"version()\",\"timezone()\",\"currentUser()\",\"currentDatabase()\",\"_subquery\"]\n\
     [\"String\",\"String\",\"String\",\"String\",\"UInt64\"]\n\
     [\"26.9.1.1312\",\"UTC\",\"default\",\"default\",\"1\"]\n";

fn builtin(r: &RecordedRequest) -> cassette::CassetteResponse {
    let text =
        |status: u16, headers: Vec<(String, String)>, body: String| cassette::CassetteResponse {
            status,
            headers,
            chunks: vec![cassette::ChunkSpec {
                body: Some(body),
                ..Default::default()
            }],
            generate: None,
            end: End::Clean,
        };
    let fmt = || {
        vec![(
            "X-ClickHouse-Format".to_owned(),
            "JSONCompactEachRowWithNamesAndTypes".to_owned(),
        )]
    };
    if r.body.starts_with("/* chwb:probe */ ") {
        return text(200, fmt(), PROBE_BODY.to_owned());
    }
    if r.is_kill() {
        let id = kill_target(r).unwrap_or_default();
        let body = format!(
            "[\"kill_status\",\"query_id\"]\n[\"String\",\"String\"]\n[\"waiting\",{}]\n",
            serde_json::Value::String(id)
        );
        return text(200, fmt(), body);
    }
    let msg = "Code: 0. DB::Exception: FakeClickHouse: no cassette matches this request. \
               (FAKE_NO_CASSETTE) (version fake)\n";
    text(
        500,
        vec![("X-ClickHouse-Exception-Code".into(), "0".into())],
        msg.into(),
    )
}

async fn handle(
    state: Arc<State>,
    req: Request<Incoming>,
) -> Result<Response<ChanBody>, Infallible> {
    let r = record(req).await;
    let query_id = r.param("query_id").map(str::to_owned);
    if r.is_kill()
        && let Some(id) = kill_target(&r)
    {
        state.killed.send_modify(|k| {
            k.insert(id);
        });
    }
    let resp = {
        let mut cs = lock(&state.cassettes);
        match cs.iter_mut().find(|l| matches(l, &r)) {
            Some(l) => {
                l.used += 1;
                l.c.response.clone()
            }
            None => builtin(&r),
        }
    };
    let format = r
        .param("default_format")
        .unwrap_or("JSONCompactEachRowWithNamesAndTypes")
        .to_owned();
    lock(&state.requests).push(r);
    let mut b = Response::builder().status(resp.status);
    let mut has_format = false;
    for (k, v) in &resp.headers {
        let v = match (k.eq_ignore_ascii_case("x-clickhouse-query-id"), &query_id) {
            (true, Some(id)) => id.clone(),
            _ => v.clone(),
        };
        has_format |= k.eq_ignore_ascii_case("x-clickhouse-format");
        b = b.header(k.as_str(), v);
    }
    if resp.generate.is_some() && !has_format {
        b = b.header("X-ClickHouse-Format", format.as_str());
    }
    let (tx, rx) = mpsc::channel(16);
    tokio::spawn(write_body(state, resp, format, query_id, tx));
    Ok(b.body(ChanBody(rx))
        .unwrap_or_else(|_| Response::new(ChanBody(mpsc::channel(1).1))))
}

async fn write_body(
    state: Arc<State>,
    resp: cassette::CassetteResponse,
    format: String,
    query_id: Option<String>,
    tx: Chan,
) {
    let mut chunks: Vec<(u64, Vec<u8>)> = Vec::new();
    for c in &resp.chunks {
        chunks.push((c.delay_ms, c.bytes().unwrap_or_default()));
    }
    if let Some(g) = &resp.generate {
        chunks.extend(
            generate(g, &format)
                .into_iter()
                .map(|c| (g.delay_ms, c.into_bytes())),
        );
    }
    for (delay, bytes) in chunks {
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        if tx.send(Ok(Bytes::from(bytes))).await.is_err() {
            return;
        }
    }
    match resp.end {
        End::Clean => {
            lock(&state.completed).insert(query_id.unwrap_or_default());
        }
        End::Abort => {
            let _ = tx.send(Err(std::io::Error::other("aborted"))).await;
        }
        End::Hang => {
            let mut killed = state.killed.subscribe();
            let id = query_id.unwrap_or_default();
            let gone = tokio::select! {
                _ = tx.closed() => true,
                _ = killed.wait_for(|k| k.contains(&id)) => false,
            };
            if !gone {
                let text = "Code: 394. DB::Exception: Query was cancelled. \
                            (QUERY_WAS_CANCELLED) (version fake)\n";
                let _ = tx.send(Ok(Bytes::from_static(text.as_bytes()))).await;
            }
        }
    }
}
