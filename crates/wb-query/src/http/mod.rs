//! `HttpDirect` (WB-024-b): queries over ClickHouse's HTTP interface, for local servers, remotes
//! and Cloud services the app has a password for.
//!
//! - **Request**: `POST /`, the SQL byte-identical in the body, the user and password only in the
//!   `X-ClickHouse-User` / `X-ClickHouse-Key` headers, parameters from [`request::params`].
//! - **`execute` returns once the response head is in**, so a pre-body error (non-2xx) is the
//!   `Err` of `execute`, never an event: [`crate::session::Session`] branches on it. Errors after
//!   that arrive as `Failed` events. Every error is mapped through [`QueryRequest::unmark`].
//! - **Probe**: the first `execute` runs (sessionless) [`PROBE_SQL`] and caches [`ServerInfo`];
//!   `Caps.progress` is `InBand` (wire `JSONCompactEachRowWithProgress`) when the server has that
//!   format, else `ProcessesPoll` (wire `JSONCompactEachRowWithNamesAndTypes`).
//! - **Format**: the response's `X-ClickHouse-Format` tells the decoder; a format it cannot read
//!   (a statement's own `FORMAT`, or `Format::Raw`) streams as `Bytes`.
//! - **Cap**: past `max_rows` the stream ends `Capped`, the body is dropped and
//!   `KILL QUERY … ASYNC` is sent on a second connection. `max_result_rows` is never used.
//! - **`readonly=1` profiles**: code 164 (`READONLY`) is also what `readonly=2` sends back for a
//!   write or DDL, so a 164 alone never drops a setting. On a 164 to a request with optional
//!   settings, [`READONLY_CHECK_SQL`] is sent with [`request::Plan::minimal`] (sessionless, no
//!   `readonly`, no settings). Only when it returns 1 or more (the user's profile itself is
//!   read-only) is the request retried once minimal, and every later request on this transport
//!   stays minimal; the server then enforces the profile's `readonly` on its own. Otherwise, or
//!   if the check fails, the 164 is returned unchanged and the transport keeps `readonly=2`.
//! - **Cancel**: [`QueryTransport::cancel`] drops the running stream (it ends
//!   `Failed(Cancelled { may_complete: false })`) and sends `KILL QUERY` sessionless, without
//!   `readonly` (`ON CLUSTER default` on Cloud).

pub mod exception;
pub mod request;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use reqwest::header::HeaderValue;
use tokio::sync::{OnceCell, mpsc, oneshot};
use tokio::time::Instant;
use wb_chctl::Secret;

use crate::decode::{RowDecoder, WireFormat};
use crate::error::{QueryError, parse_exception_body, tagged_exception};
use crate::result::{CellRef, ResultSet};
use crate::transport::{
    Caps, Format, ProgressSource, QueryEvent, QueryRequest, QueryStream, QueryTransport,
    ServerHeaders,
};
pub use exception::Site;
use exception::{QUERY_WAS_CANCELLED, READONLY, status_error, transport_error};
use request::Plan;

/// Connect timeout for a running target.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Connect timeout when the first query wakes an idle Cloud service.
pub const WAKE_CONNECT_TIMEOUT: Duration = Duration::from_secs(120);
/// Rows decoded since the last chunk are sent once this much time has passed.
pub const FLUSH_EVERY: Duration = Duration::from_millis(50);
/// The most of a non-2xx body that is read for its exception.
const ERROR_BODY_LIMIT: usize = 1 << 20;
/// The tail of a raw body kept to look for a tagged exception.
const RAW_TAIL: usize = 64 << 10;

/// The first query on a target: version, timezone, user, database and whether the server has
/// `JSONCompactEachRowWithProgress` (≥ 25.1).
pub const PROBE_SQL: &str = "SELECT version(), timezone(), currentUser(), currentDatabase(), \
     (SELECT count() FROM system.formats WHERE name = 'JSONCompactEachRowWithProgress')";

/// Sent (minimal, sessionless, no `readonly`) after a code 164 to learn whether the user's own
/// profile is read-only: `1` for a `readonly=1` profile, `0` for a normal user.
pub const READONLY_CHECK_SQL: &str = "SELECT getSetting('readonly')";

/// Where and as whom `HttpDirect` connects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpEndpoint {
    /// `http://127.0.0.1:<port>` or `https://<host>:<port>`.
    pub url: String,
    pub user: String,
    pub password: Option<Secret>,
    pub site: Site,
    pub connect_timeout: Duration,
    /// A PEM CA bundle trusted in addition to the system roots (remotes).
    pub ca_file: Option<PathBuf>,
}

impl HttpEndpoint {
    /// A local server: `http://127.0.0.1:<port>`, user `default`, no password.
    pub fn local(port: u16) -> Self {
        HttpEndpoint {
            url: format!("http://127.0.0.1:{port}"),
            user: "default".into(),
            password: None,
            site: Site::Local,
            connect_timeout: CONNECT_TIMEOUT,
            ca_file: None,
        }
    }

    /// A TLS or plain endpoint on another host (`Site::Cloud` or `Site::Remote`).
    pub fn remote(site: Site, host: &str, port: u16, tls: bool, user: &str) -> Self {
        let scheme = if tls { "https" } else { "http" };
        HttpEndpoint {
            url: format!("{scheme}://{host}:{port}"),
            user: user.into(),
            password: None,
            site,
            connect_timeout: CONNECT_TIMEOUT,
            ca_file: None,
        }
    }

    pub fn password(mut self, p: Option<Secret>) -> Self {
        self.password = p;
        self
    }

    pub fn connect_timeout(mut self, t: Duration) -> Self {
        self.connect_timeout = t;
        self
    }

    pub fn ca_file(mut self, f: Option<PathBuf>) -> Self {
        self.ca_file = f;
        self
    }
}

/// What the probe found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerInfo {
    pub version: String,
    pub timezone: String,
    pub user: String,
    pub database: String,
    /// The server has `JSONCompactEachRowWithProgress`.
    pub progress_format: bool,
}

impl ServerInfo {
    pub fn caps(&self) -> Caps {
        Caps {
            progress: if self.progress_format {
                ProgressSource::InBand
            } else {
                ProgressSource::ProcessesPoll
            },
            ..Caps::HTTP
        }
    }

    /// The row format to ask for.
    pub fn wire(&self) -> WireFormat {
        if self.progress_format {
            WireFormat::CompactWithProgress
        } else {
            WireFormat::CompactWithNamesAndTypes
        }
    }
}

type Running = Mutex<HashMap<String, oneshot::Sender<()>>>;

struct Inner {
    ep: HttpEndpoint,
    client: reqwest::Client,
    info: OnceCell<ServerInfo>,
    /// The user's profile is confirmed read-only ([`READONLY_CHECK_SQL`] returned ≥ 1 after a
    /// 164): no optional settings from now on.
    minimal: AtomicBool,
    /// Sessions the server has (a request in them succeeded): they get `session_check=1`.
    sessions: Mutex<HashSet<String>>,
    running: Running,
}

/// A [`QueryTransport`] over ClickHouse's HTTP interface. Cheap to clone (shared state).
#[derive(Clone)]
pub struct HttpDirect {
    inner: Arc<Inner>,
}

impl fmt::Debug for HttpDirect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpDirect")
            .field("endpoint", &self.inner.ep)
            .field("info", &self.inner.info.get())
            .finish_non_exhaustive()
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl HttpDirect {
    pub fn new(ep: HttpEndpoint) -> Result<Self, QueryError> {
        let connect = |message: String| QueryError::Connect {
            message,
            hint: crate::error::ConnectHint::None,
        };
        let mut b = reqwest::Client::builder()
            .connect_timeout(ep.connect_timeout)
            .tcp_nodelay(true);
        if ep.site == Site::Local {
            b = b.no_proxy().no_gzip().no_zstd();
        }
        if let Some(path) = &ep.ca_file {
            let pem = std::fs::read(path)
                .map_err(|e| connect(format!("cannot read the CA certificate: {e}")))?;
            for cert in reqwest::Certificate::from_pem_bundle(&pem)
                .map_err(|e| connect(format!("invalid CA certificate: {e}")))?
            {
                b = b.add_root_certificate(cert);
            }
        }
        let client = b.build().map_err(|e| connect(e.to_string()))?;
        Ok(HttpDirect {
            inner: Arc::new(Inner {
                ep,
                client,
                info: OnceCell::new(),
                minimal: AtomicBool::new(false),
                sessions: Mutex::default(),
                running: Mutex::default(),
            }),
        })
    }

    /// Skip the probe: the server is known (tests, or an info cached elsewhere).
    pub fn with_server_info(self, info: ServerInfo) -> Self {
        let _ = self.inner.info.set(info);
        self
    }

    /// Whether both handles share one transport (one probe, one fallback flag).
    pub fn same(&self, other: &HttpDirect) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    pub fn endpoint(&self) -> &HttpEndpoint {
        &self.inner.ep
    }

    /// Whether a confirmed `readonly=1` profile made this transport drop its optional settings.
    pub fn is_minimal(&self) -> bool {
        self.inner.minimal.load(Ordering::Relaxed)
    }

    /// The probed server, probing on first use. A server error in the probe (a user who cannot
    /// read `system.formats`) caches an empty info (`ProcessesPoll`); auth and connection errors
    /// are returned and the next call probes again.
    pub async fn server_info(&self) -> Result<ServerInfo, QueryError> {
        self.inner
            .info
            .get_or_try_init(|| self.probe())
            .await
            .cloned()
    }

    async fn probe(&self) -> Result<ServerInfo, QueryError> {
        let q = QueryRequest::internal(PROBE_SQL, BTreeMap::new()).tag("probe");
        let rs = match self.run(q, WireFormat::CompactWithNamesAndTypes).await {
            Ok(s) => drain(s).await,
            Err(e) => Err(e),
        };
        let rs = match rs {
            Ok(rs) => rs,
            Err(QueryError::Server(_)) => return Ok(ServerInfo::default()),
            Err(e) => return Err(e),
        };
        let text = |c| match rs.cell(0, c) {
            CellRef::Text(s) => s.to_owned(),
            _ => String::new(),
        };
        if rs.is_empty() || rs.schema().columns.len() < 5 {
            return Ok(ServerInfo::default());
        }
        Ok(ServerInfo {
            version: text(0),
            timezone: text(1),
            user: text(2),
            database: text(3),
            progress_format: matches!(rs.cell(0, 4), CellRef::UInt(n) if n > 0),
        })
    }

    /// `KILL QUERY … ASYNC` for `query_id`, sessionless and without `readonly`.
    pub async fn kill(&self, query_id: &str) -> Result<(), QueryError> {
        let on_cluster = if self.inner.ep.site == Site::Cloud {
            "ON CLUSTER default "
        } else {
            ""
        };
        let sql = format!("KILL QUERY {on_cluster}WHERE query_id = {{qid:String}} ASYNC");
        let params = BTreeMap::from([("qid".to_owned(), query_id.to_owned())]);
        let mut q = QueryRequest::internal(sql, params).tag("cancel");
        q.readonly = false;
        let s = self.run(q, WireFormat::CompactWithNamesAndTypes).await?;
        drain(s).await.map(|_| ())
    }

    /// [`kill`](Self::kill) as a boxed future, for the cap path (spawned from inside `run`,
    /// which a plain `async fn` could not name without a cycle).
    fn kill_detached(self, query_id: String) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(async move {
            let _ = self.kill(&query_id).await;
        })
    }

    fn plan(&self, wire: WireFormat, q: &QueryRequest) -> Plan {
        Plan {
            wire,
            compress: self.inner.ep.site != Site::Local,
            session_known: q
                .session
                .as_ref()
                .is_some_and(|s| lock(&self.inner.sessions).contains(&s.0)),
            minimal: self.is_minimal(),
        }
    }

    fn send(&self, q: &QueryRequest, plan: &Plan) -> Result<reqwest::RequestBuilder, QueryError> {
        let ep = &self.inner.ep;
        let mut url = reqwest::Url::parse(&ep.url).map_err(|e| QueryError::Connect {
            message: format!("invalid endpoint URL: {e}"),
            hint: crate::error::ConnectHint::None,
        })?;
        url.query_pairs_mut().extend_pairs(request::params(q, plan));
        let mut rb = self
            .inner
            .client
            .post(url)
            .header("X-ClickHouse-User", ep.user.as_str())
            .body(q.wire_sql().into_owned());
        if let Some(p) = &ep.password {
            let mut v = HeaderValue::from_str(p.expose()).map_err(|_| QueryError::Auth {
                message: "the password has characters an HTTP header cannot carry".into(),
            })?;
            v.set_sensitive(true);
            rb = rb.header("X-ClickHouse-Key", v);
        }
        Ok(rb)
    }

    /// Send `q` (no probe) and return its stream once the response head is in.
    async fn run(&self, q: QueryRequest, wire: WireFormat) -> Result<QueryStream, QueryError> {
        let (cancel_tx, mut cancel_rx) = oneshot::channel();
        lock(&self.inner.running).insert(q.query_id.clone(), cancel_tx);
        let result = self.head(&q, wire, &mut cancel_rx).await;
        let resp = match result {
            Ok(r) => r,
            Err(e) => {
                lock(&self.inner.running).remove(&q.query_id);
                return Err(q.unmark(e));
            }
        };
        if let Some(s) = &q.session {
            lock(&self.inner.sessions).insert(s.0.clone());
        }
        let headers = ServerHeaders::from_pairs(
            resp.headers()
                .iter()
                .filter_map(|(k, v)| Some((k.as_str(), v.to_str().ok()?))),
        );
        let (tx, stream) = QueryStream::channel(q.query_id.clone(), 64);
        let this = self.clone();
        tokio::spawn(async move {
            let id = q.query_id.clone();
            Pump::new(this.clone(), q, wire, headers, tx)
                .run(resp, cancel_rx)
                .await;
            lock(&this.inner.running).remove(&id);
        });
        Ok(stream)
    }

    /// The 2xx response for `q`. On code 164 it is retried once without optional settings, but
    /// only once [`Self::profile_is_readonly`] confirms the profile is read-only; a 164 that
    /// `readonly=2` gave a write is returned as is, and the statement is never re-sent.
    async fn head(
        &self,
        q: &QueryRequest,
        wire: WireFormat,
        cancel: &mut oneshot::Receiver<()>,
    ) -> Result<reqwest::Response, QueryError> {
        loop {
            let plan = self.plan(wire, q);
            let rb = self.send(q, &plan)?;
            let resp = tokio::select! {
                biased;
                _ = &mut *cancel => return Err(QueryError::Cancelled { may_complete: false }),
                r = rb.send() => r.map_err(|e| transport_error(&e, self.inner.ep.site))?,
            };
            let status = resp.status();
            if status.is_success() {
                return Ok(resp);
            }
            let headers = ServerHeaders::from_pairs(
                resp.headers()
                    .iter()
                    .filter_map(|(k, v)| Some((k.as_str(), v.to_str().ok()?))),
            );
            let body = read_limited(resp).await;
            let e = status_error(status.as_u16(), &headers, &body);
            if exception::code(&e) == Some(READONLY)
                && request::has_optional(q, &plan)
                && self.profile_is_readonly(wire, cancel).await?
            {
                self.inner.minimal.store(true, Ordering::Relaxed);
                continue;
            }
            return Err(e);
        }
    }

    /// Whether the user's own profile is read-only: [`READONLY_CHECK_SQL`], sent minimal and
    /// sessionless, returns 1 or more. Any failure of the check counts as "no" (the 164 then
    /// stands); only a cancel is an error.
    async fn profile_is_readonly(
        &self,
        wire: WireFormat,
        cancel: &mut oneshot::Receiver<()>,
    ) -> Result<bool, QueryError> {
        let mut q =
            QueryRequest::internal(READONLY_CHECK_SQL, BTreeMap::new()).tag("readonly-check");
        q.readonly = false;
        q.format = Format::Raw("TabSeparated".into());
        let plan = Plan {
            wire,
            compress: false,
            session_known: false,
            minimal: true,
        };
        let Ok(rb) = self.send(&q, &plan) else {
            return Ok(false);
        };
        let resp = tokio::select! {
            biased;
            _ = &mut *cancel => return Err(QueryError::Cancelled { may_complete: false }),
            r = rb.send() => r,
        };
        let Ok(resp) = resp else {
            return Ok(false);
        };
        if !resp.status().is_success() {
            return Ok(false);
        }
        let body = read_limited(resp).await;
        Ok(body.trim().parse::<u64>().is_ok_and(|n| n >= 1))
    }
}

async fn read_limited(mut resp: reqwest::Response) -> String {
    let mut body = Vec::new();
    while body.len() < ERROR_BODY_LIMIT {
        match resp.chunk().await {
            Ok(Some(c)) => body.extend_from_slice(&c),
            _ => break,
        }
    }
    String::from_utf8_lossy(&body).into_owned()
}

/// Run a stream to its end; the error if it failed.
async fn drain(mut s: QueryStream) -> Result<ResultSet, QueryError> {
    let mut rs = ResultSet::default();
    while let Some(ev) = s.next().await {
        match ev {
            QueryEvent::Schema(sc) => rs = ResultSet::new(sc),
            QueryEvent::Rows(c) => rs.push(c),
            QueryEvent::Failed(e) => return Err(e),
            QueryEvent::Finished(_) | QueryEvent::Capped { .. } => break,
            _ => {}
        }
    }
    Ok(rs)
}

#[async_trait]
impl QueryTransport for HttpDirect {
    async fn execute(&self, q: QueryRequest) -> Result<QueryStream, QueryError> {
        let info = self.server_info().await.map_err(|e| q.unmark(e))?;
        self.run(q, info.wire()).await
    }

    async fn cancel(&self, query_id: &str) -> Result<(), QueryError> {
        if let Some(tx) = lock(&self.inner.running).remove(query_id) {
            let _ = tx.send(());
        }
        self.kill(query_id).await
    }

    fn capabilities(&self) -> Caps {
        self.inner
            .info
            .get()
            .map_or_else(|| ServerInfo::default().caps(), ServerInfo::caps)
    }
}

/// Moves one response body into a [`QueryStream`].
struct Pump {
    http: HttpDirect,
    q: QueryRequest,
    tx: mpsc::Sender<QueryEvent>,
    headers: ServerHeaders,
    /// Decoding rows; `None` streams `Bytes`.
    dec: Option<RowDecoder>,
    /// The end of a raw body, to find a tagged exception in.
    tail: Vec<u8>,
    last_chunk: Instant,
}

impl Pump {
    fn new(
        http: HttpDirect,
        q: QueryRequest,
        wire: WireFormat,
        headers: ServerHeaders,
        tx: mpsc::Sender<QueryEvent>,
    ) -> Self {
        let wire = match (&q.format, headers.format.as_deref()) {
            (Format::Raw(_), _) => None,
            (Format::Rows, None) => Some(wire),
            (Format::Rows, Some(f)) => WireFormat::from_name(f),
        };
        let dec = wire.map(|w| {
            RowDecoder::new(w, q.max_rows).with_exception_tag(headers.exception_tag.clone())
        });
        Pump {
            http,
            q,
            tx,
            headers,
            dec,
            tail: Vec::new(),
            last_chunk: Instant::now(),
        }
    }

    async fn run(mut self, mut resp: reqwest::Response, mut cancel: oneshot::Receiver<()>) {
        let started = QueryEvent::Started(self.headers.clone());
        if self.tx.send(started).await.is_err() {
            return;
        }
        loop {
            let chunk = tokio::select! {
                biased;
                _ = &mut cancel => {
                    drop(resp);
                    let e = QueryError::Cancelled { may_complete: false };
                    let _ = self.tx.send(QueryEvent::Failed(e)).await;
                    return;
                }
                _ = self.tx.closed() => return,
                c = resp.chunk() => c,
            };
            let (events, done) = match chunk {
                Ok(Some(bytes)) => (self.feed(bytes), false),
                Ok(None) => (self.finish(false), true),
                Err(_) => (self.finish(true), true),
            };
            if self.send_all(events).await || done {
                return;
            }
        }
    }

    fn feed(&mut self, bytes: Bytes) -> Vec<QueryEvent> {
        let Some(dec) = self.dec.as_mut() else {
            self.tail.extend_from_slice(&bytes);
            if self.tail.len() > RAW_TAIL {
                self.tail.drain(..self.tail.len() - RAW_TAIL);
            }
            return vec![QueryEvent::Bytes(bytes)];
        };
        let mut events = dec.feed(&bytes);
        if self.last_chunk.elapsed() >= FLUSH_EVERY {
            events.extend(dec.flush());
        }
        events
    }

    /// The body ended (`aborted`: with an error, e.g. EOF inside a chunk).
    fn finish(&mut self, aborted: bool) -> Vec<QueryEvent> {
        let summary = (!self.q.kind.returns_rows())
            .then(|| self.headers.summary.clone())
            .flatten();
        let Some(dec) = self.dec.take() else {
            let tail = String::from_utf8_lossy(&self.tail);
            let tag = self.headers.exception_tag.as_deref();
            if tag.is_some()
                && tagged_exception(&tail, tag).is_some()
                && let Some(e) = parse_exception_body(&tail, tag)
            {
                return vec![QueryEvent::Failed(QueryError::Server(e))];
            }
            if aborted {
                return vec![QueryEvent::Failed(QueryError::Truncated { rows: 0 })];
            }
            return vec![QueryEvent::Finished(crate::transport::Finish {
                summary,
                ..Default::default()
            })];
        };
        let rows = dec.rows();
        dec.finish()
            .into_iter()
            .map(|ev| match ev {
                QueryEvent::Finished(_) if aborted => {
                    QueryEvent::Failed(QueryError::Truncated { rows })
                }
                QueryEvent::Failed(QueryError::Server(_)) => ev,
                QueryEvent::Failed(_) if aborted => {
                    QueryEvent::Failed(QueryError::Truncated { rows })
                }
                QueryEvent::Finished(f) => QueryEvent::Finished(crate::transport::Finish {
                    summary: summary.clone().or(f.summary),
                    ..f
                }),
                ev => ev,
            })
            .collect()
    }

    /// Send `events`; `true` once the stream is over (consumer gone, `Capped` or `Failed`).
    async fn send_all(&mut self, events: Vec<QueryEvent>) -> bool {
        for ev in events {
            let ev = match ev {
                QueryEvent::Failed(QueryError::Server(s)) if s.code == QUERY_WAS_CANCELLED => {
                    QueryEvent::Failed(QueryError::Cancelled {
                        may_complete: false,
                    })
                }
                QueryEvent::Failed(e) => QueryEvent::Failed(self.q.unmark(e)),
                QueryEvent::Rows(c) => {
                    self.last_chunk = Instant::now();
                    QueryEvent::Rows(c)
                }
                ev => ev,
            };
            let capped = matches!(ev, QueryEvent::Capped { .. });
            let terminal = capped || matches!(ev, QueryEvent::Failed(_));
            let gone = self.tx.send(ev).await.is_err();
            if capped {
                tokio::spawn(self.http.clone().kill_detached(self.q.query_id.clone()));
            }
            if gone || terminal {
                return true;
            }
        }
        false
    }
}
