//! `ChctlQueryApi` (WB-024-c): queries over the Cloud Query API through
//! `clickhousectl cloud service query`, for Cloud services the app has no password for.
//!
//! Each statement is one subprocess (WB-004's `Chctl::stream_lines`):
//!
//! ```text
//! clickhousectl cloud service query <service-id> --org-id <org> --queries-file - --no-auto-enable
//!     --format JSONCompactEachRowWithNamesAndTypes [--database <db>]
//! ```
//!
//! The SQL goes on stdin as a [`Secret`] (argv shows in `ps` and in the command log; SQL can hold
//! secrets). stdout lines feed the same [`RowDecoder`] as `HttpDirect`, so results are identical.
//!
//! Until CHG-07 `--json` cannot be combined with `--format`, so errors arrive as text and are
//! mapped by exit status alone: 4 → [`QueryError::Auth`], 3 or a killed child →
//! `Cancelled { may_complete: true }`, timeout → `Timeout`, 1 → a ClickHouse [`ServerError`]
//! when the stdout tail or the last stderr line holds `Code: <n>.`, else [`QueryError::Chctl`].
//! No settings, sessions, params or `query_id` reach the server ([`Caps::QUERY_API`]); the
//! `/* chwb:<kind> */` marker is the only sign a query is the app's.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;
use wb_chctl::{Chctl, ChctlError, Invocation, LineStream, Secret, StreamEvent};
use wb_core::TargetId;

use crate::decode::{RowDecoder, WireFormat};
use crate::error::{Phase, QueryError, ResolveError, ServerError, parse_exception};
use crate::split::split;
use crate::transport::{
    Caps, Finish, Format, QueryEvent, QueryRequest, QueryStream, QueryTransport, ServerHeaders,
};

/// How long one statement may run. The gateway itself gives up after about 30 s.
pub const QUERY_TIMEOUT: Duration = Duration::from_secs(120);
/// Rows decoded since the last chunk are sent once this much time has passed.
pub const FLUSH_EVERY: Duration = Duration::from_millis(50);
/// The row format asked for (whether the gateway passes `…WithProgress` through is unchecked).
pub const WIRE: WireFormat = WireFormat::CompactWithNamesAndTypes;
/// The flag that stops chctl binding the API key to the service's Query API endpoint.
pub const NO_AUTO_ENABLE: &str = "--no-auto-enable";

type Running = Arc<Mutex<HashMap<String, oneshot::Sender<()>>>>;

/// A [`QueryTransport`] over `clickhousectl cloud service query`, for one Cloud service.
pub struct ChctlQueryApi {
    chctl: Arc<dyn Chctl>,
    org: String,
    service: String,
    cwd: Option<PathBuf>,
    auto_enable: bool,
    running: Running,
}

impl ChctlQueryApi {
    pub fn new(chctl: Arc<dyn Chctl>, org: impl Into<String>, service: impl Into<String>) -> Self {
        ChctlQueryApi {
            chctl,
            org: org.into(),
            service: service.into(),
            cwd: None,
            auto_enable: false,
            running: Arc::default(),
        }
    }

    /// The transport for a `TargetId::CloudService`; any other target is `Unsupported`.
    pub fn for_target(chctl: Arc<dyn Chctl>, t: &TargetId) -> Result<Self, ResolveError> {
        match t {
            TargetId::CloudService { org, id } => Ok(Self::new(chctl, org, id)),
            _ => Err(ResolveError::Unsupported),
        }
    }

    /// Where chctl runs: WB-016's `cloud_cwd()` (API-key credentials and `.env` are read from
    /// cwd). `None` inherits the app's cwd.
    pub fn cwd(mut self, dir: Option<PathBuf>) -> Self {
        self.cwd = dir;
        self
    }

    /// Drop `--no-auto-enable`, letting chctl bind the API key to the service's Query API
    /// endpoint (a Cloud write). Only for the one re-run the user confirmed after
    /// [`refused_auto_enable`] (WB-025's "Enable Query API" action).
    pub fn allow_auto_enable(mut self) -> Self {
        self.auto_enable = true;
        self
    }

    /// The invocation `execute` runs for `q`: the SQL only on stdin, never in argv.
    pub fn invocation(&self, q: &QueryRequest) -> Invocation {
        let format = match &q.format {
            Format::Rows => WIRE.name(),
            Format::Raw(f) => f.as_str(),
        };
        let mut args = vec![
            "cloud",
            "service",
            "query",
            &self.service,
            "--org-id",
            &self.org,
            "--queries-file",
            "-",
        ];
        if !self.auto_enable {
            args.push(NO_AUTO_ENABLE);
        }
        args.extend(["--format", format]);
        if let Some(db) = &q.database {
            args.extend(["--database", db]);
        }
        let target = TargetId::CloudService {
            org: self.org.clone(),
            id: self.service.clone(),
        };
        let label = match q.tag {
            Some(kind) => format!("App query ({kind}) via the Query API"),
            None => "Run query via the Query API".to_owned(),
        };
        let mut inv = Invocation::new(args)
            .stdin_secret(Secret::new(q.wire_sql().into_owned()))
            .timeout(QUERY_TIMEOUT)
            .label(label)
            .target(target.key());
        if let Some(dir) = &self.cwd {
            inv = inv.cwd(dir);
        }
        if self.auto_enable {
            inv = inv.mutating();
        }
        inv
    }
}

/// Whether `args` is a ClickHouse Cloud Query API command (`cloud service|clickhouse|ch query …`),
/// accepting clickhousectl 0.6+'s canonical `clickhouse` / `ch` group spellings alongside the
/// legacy `service` alias.
pub fn is_cloud_query_command<S: AsRef<str>>(args: &[S]) -> bool {
    let [first, group, verb, ..] = args else {
        return false;
    };
    first.as_ref() == "cloud"
        && wb_chctl::invocation::is_cloud_clickhouse_group(group.as_ref())
        && verb.as_ref() == "query"
}

/// Whether `e` is chctl refusing to bind the API key because of `--no-auto-enable`, so the UI
/// can offer "Enable Query API for this service". Until CHG-07 there is no error code for it,
/// so this looks for the flag's name in chctl's message: the one text check in this crate.
pub fn refused_auto_enable(e: &QueryError) -> bool {
    match e {
        QueryError::Chctl(ChctlError::Runtime { message, .. }) => message.contains(NO_AUTO_ENABLE),
        _ => false,
    }
}

#[async_trait]
impl QueryTransport for ChctlQueryApi {
    async fn execute(&self, q: QueryRequest) -> Result<QueryStream, QueryError> {
        let inv = self.invocation(&q);
        let lines = match self.chctl.stream_lines(inv).await {
            Ok(l) => l,
            Err(e) => return Err(q.unmark(map_error(e, None, 0))),
        };
        let (cancel_tx, cancel_rx) = oneshot::channel();
        let query_id = q.query_id.clone();
        self.lock().insert(query_id.clone(), cancel_tx);
        let (tx, stream) = QueryStream::channel(query_id.clone(), 64);
        let running = self.running.clone();
        tokio::spawn(async move {
            Pump::new(q, tx).run(lines, cancel_rx).await;
            running
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&query_id);
        });
        Ok(stream)
    }

    /// Kills the child (the Query API may still complete the statement).
    async fn cancel(&self, query_id: &str) -> Result<(), QueryError> {
        if let Some(tx) = self.lock().remove(query_id) {
            let _ = tx.send(());
        }
        Ok(())
    }

    fn capabilities(&self) -> Caps {
        Caps::QUERY_API
    }
}

impl ChctlQueryApi {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, oneshot::Sender<()>>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Moves one invocation's stdout into a [`QueryStream`]. Returning drops the `LineStream`,
/// which kills the child if it is still running.
struct Pump {
    q: QueryRequest,
    tx: mpsc::Sender<QueryEvent>,
    /// The output is passed through as `Bytes` (`Format::Raw`, or a statement with
    /// its own `FORMAT` other than the wire format).
    raw: bool,
    dec: Option<RowDecoder>,
    last_chunk: Instant,
}

/// Whether the pump should stop.
enum Flow {
    Go,
    Stop,
}

impl Pump {
    fn new(q: QueryRequest, tx: mpsc::Sender<QueryEvent>) -> Self {
        let own_format = split(&q.sql).first().and_then(|s| s.format.clone());
        let raw = matches!(q.format, Format::Raw(_))
            || own_format.is_some_and(|f| !f.eq_ignore_ascii_case(WIRE.name()));
        let dec = RowDecoder::new(WIRE, q.max_rows);
        Pump {
            q,
            tx,
            raw,
            dec: Some(dec),
            last_chunk: Instant::now(),
        }
    }

    async fn run(mut self, mut lines: LineStream, mut cancel: oneshot::Receiver<()>) {
        let format = match &self.q.format {
            Format::Rows if !self.raw => Some(WIRE.name().to_owned()),
            _ => None,
        };
        let started = ServerHeaders {
            format,
            ..ServerHeaders::default()
        };
        if self.tx.send(QueryEvent::Started(started)).await.is_err() {
            return;
        }
        loop {
            let event = tokio::select! {
                biased;
                _ = &mut cancel => {
                    drop(lines);
                    let e = QueryError::Cancelled { may_complete: true };
                    let _ = self.tx.send(QueryEvent::Failed(e)).await;
                    return;
                }
                _ = self.tx.closed() => return,
                ev = lines.next() => ev,
            };
            let flow = match event {
                Some(StreamEvent::Line(line)) => self.line(line).await,
                Some(StreamEvent::Exit(result)) => {
                    self.exit(*result).await;
                    Flow::Stop
                }
                // The producer vanished without an exit: treat it as killed.
                None => {
                    self.exit(Err(ChctlError::Cancelled)).await;
                    Flow::Stop
                }
            };
            if let Flow::Stop = flow {
                return;
            }
        }
    }

    async fn line(&mut self, line: String) -> Flow {
        let mut bytes = line.into_bytes();
        bytes.push(b'\n');
        if self.raw {
            return self
                .send_all(vec![QueryEvent::Bytes(bytes::Bytes::from(bytes))])
                .await;
        }
        let Some(dec) = self.dec.as_mut() else {
            return Flow::Stop;
        };
        let mut events = dec.feed(&bytes);
        if self.last_chunk.elapsed() >= FLUSH_EVERY {
            events.extend(dec.flush());
        }
        self.send_all(events).await
    }

    /// Sends `events`, unmarking errors; stops after `Capped` or `Failed` (the decoder accepts
    /// nothing more, and returning kills the child).
    async fn send_all(&mut self, events: Vec<QueryEvent>) -> Flow {
        for ev in events {
            let terminal = matches!(ev, QueryEvent::Capped { .. } | QueryEvent::Failed(_));
            let ev = match ev {
                QueryEvent::Failed(e) => QueryEvent::Failed(self.q.unmark(e)),
                QueryEvent::Rows(c) => {
                    self.last_chunk = Instant::now();
                    QueryEvent::Rows(c)
                }
                ev => ev,
            };
            if self.tx.send(ev).await.is_err() || terminal {
                return Flow::Stop;
            }
        }
        Flow::Go
    }

    async fn exit(&mut self, result: Result<wb_chctl::CommandRecord, ChctlError>) {
        let dec = self.dec.take();
        let events = match (result, dec) {
            (Ok(_), Some(dec)) if !self.raw => dec.finish(),
            (Ok(_), _) => vec![QueryEvent::Finished(Finish::default())],
            (Err(e), dec) => {
                let rows = dec.as_ref().map_or(0, RowDecoder::rows);
                let mut out = Vec::new();
                let mut from_stdout = None;
                if let Some(dec) = dec.filter(|_| !self.raw) {
                    for ev in dec.finish() {
                        match ev {
                            QueryEvent::Failed(QueryError::Server(s)) => from_stdout = Some(s),
                            QueryEvent::Failed(_) | QueryEvent::Finished(_) => {}
                            ev => out.push(ev),
                        }
                    }
                }
                out.push(QueryEvent::Failed(map_error(e, from_stdout, rows)));
                out
            }
        };
        let _ = self.send_all(events).await;
    }
}

/// The exit-status mapping (module docs). `from_stdout` is an exception the decoder found in
/// the stdout tail; `rows` were decoded before the failure.
pub fn map_error(e: ChctlError, from_stdout: Option<ServerError>, rows: usize) -> QueryError {
    match e {
        ChctlError::AuthRequired { message, .. } => QueryError::Auth { message },
        ChctlError::Cancelled | ChctlError::Crashed { status: None, .. } => {
            QueryError::Cancelled { may_complete: true }
        }
        ChctlError::Timeout => QueryError::Timeout,
        ChctlError::Runtime { ref message, .. } => {
            let during = if rows == 0 {
                Phase::BeforeRows
            } else {
                Phase::AfterRows(rows)
            };
            match from_stdout.or_else(|| parse_exception(message)) {
                Some(s) => QueryError::Server(ServerError { during, ..s }),
                None => QueryError::Chctl(e),
            }
        }
        e => QueryError::Chctl(e),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design
mod tests {
    use super::*;

    fn runtime(message: &str) -> ChctlError {
        ChctlError::Runtime {
            code: "unparsed".into(),
            message: message.into(),
            details: None,
            raw: serde_json::Value::Null,
        }
    }

    #[test]
    fn exit_mapping() {
        let auth = ChctlError::AuthRequired {
            code: "auth_required".into(),
            message: "not logged in".into(),
        };
        assert_eq!(
            map_error(auth, None, 0),
            QueryError::Auth {
                message: "not logged in".into()
            }
        );
        let killed = ChctlError::Crashed {
            status: None,
            stderr_tail: String::new(),
        };
        for e in [ChctlError::Cancelled, killed] {
            assert_eq!(
                map_error(e, None, 0),
                QueryError::Cancelled { may_complete: true }
            );
        }
        assert_eq!(map_error(ChctlError::Timeout, None, 0), QueryError::Timeout);
        let plain = map_error(runtime("Error: no such service"), None, 0);
        assert!(matches!(
            plain,
            QueryError::Chctl(ChctlError::Runtime { .. })
        ));
        assert!(!refused_auto_enable(&plain));
        let QueryError::Server(s) = map_error(
            runtime(
                "Error: Query API returned HTTP 404: Code: 60. DB::Exception: Unknown table expression identifier 't'. (UNKNOWN_TABLE) (version 25.8.1.1)",
            ),
            None,
            3,
        ) else {
            panic!("server error");
        };
        assert_eq!((s.code, s.name.as_deref()), (60, Some("UNKNOWN_TABLE")));
        assert_eq!(s.during, Phase::AfterRows(3));
        let crashed = ChctlError::Crashed {
            status: Some(139),
            stderr_tail: String::new(),
        };
        assert!(matches!(
            map_error(crashed, None, 0),
            QueryError::Chctl(ChctlError::Crashed { .. })
        ));
    }

    #[test]
    fn refusal_is_recognised() {
        let e = QueryError::Chctl(runtime(
            "Error: the authenticated API key cannot use the Query API endpoint for service s, and --no-auto-enable prevents binding it to the endpoint",
        ));
        assert!(refused_auto_enable(&e));
        assert!(!refused_auto_enable(&QueryError::Timeout));
    }

    #[test]
    fn cloud_query_command_recognizes_all_clickhouse_group_spellings() {
        for group in ["service", "clickhouse", "ch"] {
            assert!(
                is_cloud_query_command(&["cloud", group, "query", "svc-1"]),
                "{group}"
            );
            assert!(
                is_cloud_query_command(&["cloud", group, "query"]),
                "{group}"
            );
        }

        for non_match in [
            &["cloud", "service", "list"][..],
            &["cloud", "clickhouse", "get"],
            &["cloud", "ch", "list"],
            &["cloud", "postgres", "query"],
            &["local", "clickhouse", "query"],
            &["cloud", "clickhouse"],
            &["cloud"],
            &[],
        ] {
            assert!(!is_cloud_query_command(non_match), "{non_match:?}");
        }
    }
}
