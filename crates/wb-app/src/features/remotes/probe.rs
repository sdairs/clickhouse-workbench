//! The health probe and the dialog's Test connection: `SELECT version(), uptime()` over
//! WB-024-b's `HttpDirect` (sessionless, read-only, `/* chwb:remotes */`), 5 s timeout.
//!
//! - The transport is built from the registry entry (or the unsaved form) by [`Connector`], with
//!   the CA bundle and the keychain password, so a private CA works for the probe. (WB-024's
//!   `ConnectionResolver` reads only inventory endpoints, which carry no CA path.)
//! - Failure classes come from `QueryError`'s variant, never its text ([`classify`]).
//! - Work runs on the app's worker runtime; results come back through `State::tx` and land in
//!   the feature's `poll`. Keychain reads happen on the blocking pool.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use uuid::Uuid;
use wb_core::Visibility;
use wb_core::remotes::{
    PROBE_SQL, PROBE_TIMEOUT, ProbeFailure, RemoteTarget, uptime_text, url_host,
};
use wb_core::secrets::{CachedSecrets, Secret, SecretKind};
use wb_query::error::{ConnectHint, QueryError};
use wb_query::http::{HttpDirect, HttpEndpoint, Site};
use wb_query::result::CellRef;
use wb_query::transport::{QueryRequest, QueryTransport, collect};

use super::{Msg, State};
use crate::state::AppState;

/// The probe's `chwb` marker kind.
pub const TAG: &str = "remotes";

/// Where and as whom to probe: a registry entry or the dialog's unsaved form.
#[derive(Clone, Debug)]
pub struct ProbeSpec {
    pub host: String,
    pub port: u16,
    pub tls: bool,
    pub ca_path: Option<PathBuf>,
    pub user: String,
    pub password: Option<Secret>,
    pub database: Option<String>,
}

impl ProbeSpec {
    /// `r`'s endpoint; the password is filled in later (off the UI thread).
    pub fn of(r: &RemoteTarget) -> ProbeSpec {
        ProbeSpec {
            host: r.host.clone(),
            port: r.http_port,
            tls: r.tls,
            ca_path: r.ca_path.clone(),
            user: r.user.clone(),
            password: None,
            database: r.database.clone(),
        }
    }
}

/// Builds the transport for a probe. The app's is [`http_connector`]; tests swap in fakes.
pub type Connector =
    Arc<dyn Fn(&ProbeSpec) -> Result<Arc<dyn QueryTransport>, QueryError> + Send + Sync>;

/// `HttpDirect` at `http(s)://host:port`, the CA bundle trusted besides the system roots, a 5 s
/// connect timeout.
pub fn http_connector() -> Connector {
    Arc::new(|spec: &ProbeSpec| {
        let ep = HttpEndpoint::remote(
            Site::Remote,
            &url_host(&spec.host),
            spec.port,
            spec.tls,
            &spec.user,
        )
        .password(spec.password.clone())
        .ca_file(spec.ca_path.clone())
        .connect_timeout(PROBE_TIMEOUT);
        let t: Arc<dyn QueryTransport> = Arc::new(HttpDirect::new(ep)?);
        Ok(t)
    })
}

/// What a good probe found.
#[derive(Clone, Debug, PartialEq)]
pub struct ProbeOk {
    pub version: String,
    pub uptime: Duration,
    pub ms: u64,
}

/// Runs the probe query on `spec` with the 5 s timeout.
pub async fn run(connector: Connector, spec: ProbeSpec) -> Result<ProbeOk, QueryError> {
    let started = Instant::now();
    let t = connector(&spec)?;
    let mut q = QueryRequest::internal(PROBE_SQL, Default::default()).tag(TAG);
    q.database = spec.database.clone();
    let rs = tokio::time::timeout(PROBE_TIMEOUT, collect(t.as_ref(), q))
        .await
        .map_err(|_| QueryError::Timeout)??;
    let version = match rs.cell(0, 0) {
        CellRef::Text(v) => v.to_owned(),
        _ => String::new(),
    };
    let secs = match rs.cell(0, 1) {
        CellRef::UInt(n) => n,
        CellRef::Int(n) => u64::try_from(n).unwrap_or(0),
        _ => 0,
    };
    Ok(ProbeOk {
        version,
        uptime: Duration::from_secs(secs),
        ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    })
}

/// The failure class of `e` (by variant, never by text) and its message.
pub fn classify(e: &QueryError) -> (ProbeFailure, String) {
    let class = match e {
        QueryError::Connect {
            hint: ConnectHint::TlsUntrusted,
            ..
        } => ProbeFailure::Tls,
        QueryError::Connect { .. } => ProbeFailure::Connect,
        QueryError::Timeout => ProbeFailure::Timeout,
        QueryError::Auth { .. } => ProbeFailure::Auth,
        QueryError::Server(s) if s.code == wb_core::remotes::AUTH_FAILED_CODE => ProbeFailure::Auth,
        QueryError::Server(s) => ProbeFailure::Server { code: s.code },
        _ => ProbeFailure::Other,
    };
    (class, message(e))
}

fn message(e: &QueryError) -> String {
    match e {
        QueryError::Server(s) => s.message.clone(),
        QueryError::Auth { message } | QueryError::Connect { message, .. } => message.clone(),
        QueryError::Timeout => format!("no answer within {} s", PROBE_TIMEOUT.as_secs()),
        other => other.to_string(),
    }
}

/// The dialog's result line for a Test connection.
pub fn result_line(r: &Result<ProbeOk, QueryError>) -> String {
    match r {
        Ok(ok) => format!(
            "Connected · ClickHouse {} · up {} · {} ms",
            ok.version,
            uptime_text(ok.uptime),
            ok.ms
        ),
        Err(e) => failure_line(e),
    }
}

/// What a failure says, by class: TLS adds the CA hint.
pub fn failure_line(e: &QueryError) -> String {
    let (class, msg) = classify(e);
    match class {
        ProbeFailure::Tls => format!("TLS handshake failed: {msg}. Is the CA certificate right?"),
        ProbeFailure::Connect => format!("Could not connect: {msg}"),
        ProbeFailure::Timeout => format!("Timed out: {msg}"),
        ProbeFailure::Auth => format!("Authentication failed: {msg}"),
        ProbeFailure::Server { code } => format!("{code}: {msg}"),
        ProbeFailure::Other => format!("Probe failed: {msg}"),
    }
}

/// Reads `id`'s saved password on the blocking pool (`None` without one or on a store error).
async fn password(secrets: Arc<CachedSecrets>, id: Uuid) -> Option<Secret> {
    let tid = wb_core::TargetId::Remote { id };
    secrets
        .get_async(tid, SecretKind::Password)
        .await
        .ok()
        .flatten()
}

/// Starts every due probe (at most four in flight). Nothing starts without a worker runtime
/// (headless runs and scenes), so nothing is marked in flight there either.
pub fn start_due(s: &mut AppState) -> bool {
    let Some(handle) = super::probe_exec(s) else {
        return false;
    };
    let now = super::now(s);
    let due = s.remotes.probes.due(now);
    if due.is_empty() {
        return false;
    }
    let secrets = super::secrets(s);
    let wake = crate::services::wake(&s.services);
    for id in due {
        let Some(r) = s.remotes.registry.by_id(id) else {
            continue;
        };
        let mut spec = ProbeSpec::of(r);
        let has_password = r.secret_ref.is_some();
        let (connector, tx, secrets, wake) = (
            s.remotes.connector.clone(),
            s.remotes.tx.clone(),
            secrets.clone(),
            wake.clone(),
        );
        handle.spawn(async move {
            if has_password {
                spec.password = password(secrets, id).await;
            }
            let result = run(connector, spec).await;
            let _ = tx.send(Msg::Probe { id, result });
            wake();
        });
    }
    true
}

/// Starts the dialog's Test connection on `spec`; `saved` reads the saved password of that
/// remote first (an edit with the password field left blank).
pub fn start_test(s: &mut AppState, run_id: u64, mut spec: ProbeSpec, saved: Option<Uuid>) -> bool {
    let Some(handle) = super::probe_exec(s) else {
        return false;
    };
    let secrets = super::secrets(s);
    let (connector, tx) = (s.remotes.connector.clone(), s.remotes.tx.clone());
    let wake = crate::services::wake(&s.services);
    handle.spawn(async move {
        if let Some(id) = saved {
            spec.password = password(secrets, id).await;
        }
        let result = run(connector, spec).await;
        let _ = tx.send(Msg::Test { run_id, result });
        wake();
    });
    true
}

/// Lands one probe result. True when what the app shows changed.
pub fn land(st: &mut State, id: Uuid, result: Result<ProbeOk, QueryError>, at: SystemTime) -> bool {
    let r = match &result {
        Ok(ok) => Ok((ok.version.clone(), ok.uptime)),
        Err(e) => Err(classify(e)),
    };
    st.probes.completed(id, r, at)
}

/// Follows the window: hidden pauses probing, focus probes every remote.
pub fn follow_visibility(st: &mut State, v: Visibility) -> bool {
    let was = st.probes.visibility();
    if was == v {
        return false;
    }
    st.probes.set_visibility(v);
    if v == Visibility::Focused {
        st.probes.focused();
    }
    true
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use wb_query::error::{Phase, ServerError};

    use super::*;

    fn server(code: i32) -> QueryError {
        QueryError::Server(ServerError {
            code,
            name: None,
            message: "nope".into(),
            position: None,
            during: Phase::BeforeRows,
            raw: String::new(),
        })
    }

    #[test]
    fn classes_come_from_the_variant() {
        let tls = QueryError::Connect {
            message: "invalid peer certificate: UnknownIssuer".into(),
            hint: ConnectHint::TlsUntrusted,
        };
        assert_eq!(classify(&tls).0, ProbeFailure::Tls);
        assert!(failure_line(&tls).contains("Is the CA certificate right?"));
        // A message that mentions TLS without the hint is just a connection failure.
        let plain = QueryError::Connect {
            message: "tls certificate error".into(),
            hint: ConnectHint::None,
        };
        assert_eq!(classify(&plain).0, ProbeFailure::Connect);
        assert_eq!(classify(&QueryError::Timeout).0, ProbeFailure::Timeout);
        assert_eq!(
            classify(&QueryError::Auth {
                message: "x".into()
            })
            .0,
            ProbeFailure::Auth
        );
        assert_eq!(classify(&server(516)).0, ProbeFailure::Auth);
        assert!(failure_line(&server(516)).starts_with("Authentication failed"));
        assert_eq!(classify(&server(81)).0, ProbeFailure::Server { code: 81 });
        assert_eq!(failure_line(&server(81)), "81: nope");
    }

    #[test]
    fn the_connected_line() {
        let ok = Ok(ProbeOk {
            version: "24.12.3.47".into(),
            uptime: Duration::from_secs(273_000),
            ms: 12,
        });
        assert_eq!(
            result_line(&ok),
            "Connected · ClickHouse 24.12.3.47 · up 3 d 3 h · 12 ms"
        );
    }
}
