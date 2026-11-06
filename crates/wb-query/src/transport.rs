//! The transport seam: [`QueryTransport`], what a query asks for ([`QueryRequest`]), what it
//! streams back ([`QueryEvent`]), and [`collect`].
//!
//! Implementations: `HttpDirect` (WB-024-b), `ChctlQueryApi` (WB-024-c) and, for tests,
//! [`crate::scripted::ScriptedTransport`] (feature `fake`).

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::mpsc;

use crate::error::QueryError;
use crate::progress::{Progress, parse_progress};
use crate::result::{Chunk, ResultSet, Schema};
use crate::split::{StatementKind, split};

/// Rows a request keeps by default before it is capped.
pub const DEFAULT_MAX_ROWS: usize = 100_000;

/// Runs queries against one target.
#[async_trait]
pub trait QueryTransport: Send + Sync {
    async fn execute(&self, q: QueryRequest) -> Result<QueryStream, QueryError>;
    async fn cancel(&self, query_id: &str) -> Result<(), QueryError>;
    fn capabilities(&self) -> Caps;
}

/// An HTTP session id (`session_id`), owned by a query tab.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SessionId(pub String);

impl SessionId {
    /// A fresh random id.
    pub fn new() -> Self {
        SessionId(uuid::Uuid::new_v4().to_string())
    }
}

impl Default for SessionId {
    fn default() -> Self {
        Self::new()
    }
}

/// What the caller wants back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Format {
    /// Decoded rows (`JSONCompactEachRowWithNamesAndTypes` or `…WithProgress`, by `Caps`).
    Rows,
    /// The server's bytes in this format, unparsed (exports).
    Raw(String),
}

/// One statement to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryRequest {
    pub sql: String,
    pub database: Option<String>,
    pub query_id: String,
    pub settings: BTreeMap<String, String>,
    pub format: Format,
    pub max_rows: usize,
    pub readonly: bool,
    pub kind: StatementKind,
    pub session: Option<SessionId>,
    /// `{name:Type}` parameter values, sent as `param_<name>`.
    pub params: BTreeMap<String, String>,
    /// `Some(kind)`: an app query, sent with a leading `/* chwb:<kind> */ `.
    /// `None`: user SQL, sent byte-identical.
    pub tag: Option<&'static str>,
}

fn kind_of(sql: &str) -> StatementKind {
    split(sql).first().map_or(StatementKind::Other, |s| s.kind)
}

impl QueryRequest {
    /// User SQL from the editor: no marker, `kind` from `split`, a fresh `query_id`.
    pub fn user(sql: impl Into<String>) -> Self {
        let sql = sql.into();
        QueryRequest {
            kind: kind_of(&sql),
            sql,
            database: None,
            query_id: uuid::Uuid::new_v4().to_string(),
            settings: BTreeMap::new(),
            format: Format::Rows,
            max_rows: DEFAULT_MAX_ROWS,
            readonly: false,
            session: None,
            params: BTreeMap::new(),
            tag: None,
        }
    }

    /// The app's own metadata reads (catalog, stats, explain, polls): sessionless, `readonly`,
    /// `max_rows` 100 000, `kind` from `split`, fresh `query_id`, `tag` = "internal".
    pub fn internal(sql: impl Into<String>, params: BTreeMap<String, String>) -> Self {
        QueryRequest {
            readonly: true,
            params,
            tag: Some("internal"),
            ..Self::user(sql)
        }
    }

    /// Mark this as an app query of `kind` (`schema`, `connections`, `compare`, …).
    pub fn tag(mut self, kind: &'static str) -> Self {
        self.tag = Some(kind);
        self
    }

    /// The marker this request's SQL is sent with (empty for user SQL).
    pub fn marker(&self) -> String {
        self.tag
            .map(|t| format!("/* chwb:{t} */ "))
            .unwrap_or_default()
    }

    /// The SQL exactly as a transport sends it.
    pub fn wire_sql(&self) -> Cow<'_, str> {
        match self.tag {
            None => Cow::Borrowed(&self.sql),
            Some(_) => Cow::Owned(self.marker() + &self.sql),
        }
    }

    /// Map an error from the server back to the caller's SQL (positions shifted past the marker).
    /// Transports call this on every error before it reaches the caller.
    pub fn unmark(&self, e: QueryError) -> QueryError {
        match e {
            QueryError::Server(s) => QueryError::Server(s.unshift(self.marker().len())),
            e => e,
        }
    }
}

/// Where live progress comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgressSource {
    /// `{"progress":…}` rows in `JSONCompactEachRowWithProgress`.
    InBand,
    /// Polling `system.processes` by `query_id`.
    ProcessesPoll,
    /// Nothing but a clock.
    ElapsedOnly,
}

/// How a running query is stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelKind {
    /// `KILL QUERY WHERE query_id = …` on a second connection.
    KillQuery,
    /// Kill the subprocess; the statement may still complete.
    KillProcess,
}

/// What a transport can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caps {
    pub progress: ProgressSource,
    pub cancel: CancelKind,
    pub multi_statement: bool,
    pub settings: bool,
    pub sessions: bool,
    pub params: bool,
    pub binary_formats: bool,
}

impl Caps {
    /// What `HttpDirect` offers on a server with in-band progress.
    pub const HTTP: Caps = Caps {
        progress: ProgressSource::InBand,
        cancel: CancelKind::KillQuery,
        multi_statement: false,
        settings: true,
        sessions: true,
        params: true,
        binary_formats: true,
    };
    /// What `ChctlQueryApi` offers.
    pub const QUERY_API: Caps = Caps {
        progress: ProgressSource::ElapsedOnly,
        cancel: CancelKind::KillProcess,
        multi_statement: false,
        settings: false,
        sessions: false,
        params: false,
        binary_formats: false,
    };
}

/// Response headers the app keeps.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ServerHeaders {
    pub query_id: Option<String>,
    pub format: Option<String>,
    pub timezone: Option<String>,
    /// `X-ClickHouse-Server-Display-Name`: a hostname. Never logged or snapshotted (its `Debug`
    /// is redacted).
    pub display_name: Option<String>,
    pub summary: Option<Progress>,
    pub exception_code: Option<i32>,
    pub exception_tag: Option<String>,
}

impl ServerHeaders {
    /// Read the headers the app keeps from `(name, value)` pairs (names case-insensitive).
    pub fn from_pairs<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        let mut h = ServerHeaders::default();
        for (k, v) in pairs {
            match k.to_ascii_lowercase().as_str() {
                "x-clickhouse-query-id" => h.query_id = Some(v.to_string()),
                "x-clickhouse-format" => h.format = Some(v.to_string()),
                "x-clickhouse-timezone" => h.timezone = Some(v.to_string()),
                "x-clickhouse-server-display-name" => h.display_name = Some(v.to_string()),
                "x-clickhouse-summary" => h.summary = parse_progress(v),
                "x-clickhouse-exception-code" => h.exception_code = v.trim().parse().ok(),
                "x-clickhouse-exception-tag" => h.exception_tag = Some(v.to_string()),
                _ => {}
            }
        }
        h
    }
}

impl fmt::Debug for ServerHeaders {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerHeaders")
            .field("query_id", &self.query_id)
            .field("format", &self.format)
            .field("timezone", &self.timezone)
            .field("display_name", &self.display_name.as_ref().map(|_| "•••"))
            .field("summary", &self.summary)
            .field("exception_code", &self.exception_code)
            .field("exception_tag", &self.exception_tag)
            .finish()
    }
}

/// How a query ended.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Finish {
    /// Rows decoded.
    pub rows: usize,
    /// The `WITH TOTALS` row, when the format carries it.
    pub totals: Option<Arc<Chunk>>,
    /// The final `X-ClickHouse-Summary` (filled by the transport when it has one).
    pub summary: Option<Progress>,
}

/// What a running query streams.
#[derive(Debug, PartialEq)]
pub enum QueryEvent {
    Started(ServerHeaders),
    Schema(Arc<Schema>),
    Rows(Arc<Chunk>),
    /// A `Format::Raw` body, or a statement whose own `FORMAT` the decoder cannot read.
    Bytes(bytes::Bytes),
    Progress(Progress),
    /// `max_rows` were kept and more existed; the stream ends here.
    Capped {
        at: usize,
    },
    Finished(Finish),
    Failed(QueryError),
}

/// The events of one running query.
#[derive(Debug)]
pub struct QueryStream {
    pub query_id: String,
    rx: mpsc::Receiver<QueryEvent>,
}

impl QueryStream {
    pub fn new(query_id: String, rx: mpsc::Receiver<QueryEvent>) -> Self {
        QueryStream { query_id, rx }
    }

    /// A stream and the sender a transport feeds it through.
    pub fn channel(query_id: String, capacity: usize) -> (mpsc::Sender<QueryEvent>, Self) {
        let (tx, rx) = mpsc::channel(capacity.max(1));
        (tx, QueryStream::new(query_id, rx))
    }

    /// The next event; `None` once the transport is done.
    pub async fn next(&mut self) -> Option<QueryEvent> {
        self.rx.recv().await
    }
}

/// Run a request to completion and collect its rows; past `max_rows`, `ResultSet::is_capped()`
/// is true. A `Failed` event is returned as the error (rows before it are dropped).
pub async fn collect(t: &dyn QueryTransport, q: QueryRequest) -> Result<ResultSet, QueryError> {
    let mut stream = t.execute(q).await?;
    let mut rs = ResultSet::default();
    while let Some(ev) = stream.next().await {
        match ev {
            QueryEvent::Schema(s) => rs = ResultSet::new(s),
            QueryEvent::Rows(c) => rs.push(c),
            QueryEvent::Capped { .. } => {
                rs.set_capped(true);
                break;
            }
            QueryEvent::Failed(e) => return Err(e),
            QueryEvent::Finished(_) => break,
            QueryEvent::Started(_) | QueryEvent::Bytes(_) | QueryEvent::Progress(_) => {}
        }
    }
    Ok(rs)
}

/// A resolved target's route (declared here for WB-025; `ConnectionResolver` is WB-024-b).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Http,
    QueryApi,
}

/// A target resolved to a transport.
#[derive(Clone)]
pub struct Resolved {
    pub transport: Arc<dyn QueryTransport>,
    pub route: Route,
    /// The first query wakes an idle Cloud service (longer connect timeout).
    pub wakes: bool,
}

impl fmt::Debug for Resolved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Resolved")
            .field("route", &self.route)
            .field("wakes", &self.wakes)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design
mod tests {
    use super::*;
    use crate::error::parse_exception;

    #[test]
    fn markers() {
        let q = QueryRequest::internal("SELECT 1", BTreeMap::new());
        assert!(q.wire_sql().starts_with("/* chwb:internal */ "));
        assert!(q.readonly && q.session.is_none() && q.max_rows == 100_000);
        assert_eq!(q.kind, StatementKind::Select);
        let q = q.tag("schema");
        assert_eq!(q.wire_sql(), "/* chwb:schema */ SELECT 1");
        let sql = "  select 1;\n-- é\n";
        let u = QueryRequest::user(sql);
        assert_eq!(u.wire_sql().as_bytes(), sql.as_bytes());
        assert!(matches!(u.wire_sql(), Cow::Borrowed(_)));
        assert_ne!(u.query_id, QueryRequest::user(sql).query_id);
    }

    #[test]
    fn unmark_maps_positions_back() {
        // The caller wrote `SELECT 1 2`; the server saw it after the 20-byte marker and pointed
        // at the `2` (byte 29, 1-based position 30).
        let q = QueryRequest::internal("SELECT 1 2", BTreeMap::new());
        assert_eq!(q.marker().len(), 20);
        assert_eq!(&q.wire_sql()[29..30], "2");
        let e = parse_exception(
            "Code: 62. DB::Exception: Syntax error: failed at position 30 (2) (line 1, col 30): 2. (SYNTAX_ERROR) (version 26.9.1.1312 (official build))",
        )
        .unwrap();
        let QueryError::Server(e) = q.unmark(QueryError::Server(e)) else {
            panic!("server error");
        };
        let p = e.position.unwrap();
        assert_eq!(&q.sql[p.byte..p.byte + 1], "2");
        assert_eq!((p.line, p.col), (Some(1), Some(10)));
        let u = QueryRequest::user("SELECT 1 2");
        assert_eq!(u.unmark(QueryError::Timeout), QueryError::Timeout);
    }

    #[test]
    fn headers_redact_display_name() {
        let h = ServerHeaders::from_pairs([
            ("X-ClickHouse-Server-Display-Name", "wb-sentinel-host"),
            ("x-clickhouse-exception-code", "62"),
            ("X-ClickHouse-Summary", r#"{"read_rows":"3"}"#),
        ]);
        assert_eq!(h.exception_code, Some(62));
        assert_eq!(h.summary.as_ref().map(|s| s.read_rows), Some(3));
        assert!(!format!("{h:?}").contains("wb-sentinel-host"));
    }
}
