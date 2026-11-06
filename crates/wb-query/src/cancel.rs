//! Cancel on `HttpDirect` (WB-027): `KILL QUERY … ASYNC` on a fresh sessionless connection, then
//! `system.processes` polled until the query is gone or the wait runs out.
//!
//! The caller drops the query's response stream first: the request carried
//! `cancel_http_readonly_queries_on_client_close=1`, so a SELECT already stops server-side; the
//! kill covers writes and queries that outlive the connection. `ChctlQueryApi` has no kill: its
//! cancel is dropping the `LineStream` (WB-004 kills the child), which the caller reports as
//! [`CancelOutcome::Abandoned`].
//!
//! `KILL QUERY` defaults to `ASYNC`; `SYNC` waits for the query to stop and can hang on queries
//! slow to cancel, so it is only an explicit retry ([`KillMode::Sync`]).

use std::collections::BTreeMap;
use std::time::Duration;

use tokio::time::Instant;

use crate::error::QueryError;
use crate::progress::processes_request;
use crate::transport::{QueryRequest, QueryTransport, collect};

/// How often `system.processes` is checked after the kill.
pub const CANCEL_POLL_EVERY: Duration = Duration::from_millis(250);
/// How long a cancel waits for the query to leave `system.processes`.
pub const CANCEL_WAIT: Duration = Duration::from_secs(5);

/// How a cancel ended.
#[derive(Debug, PartialEq)]
pub enum CancelOutcome {
    /// The query is gone from `system.processes`.
    Cancelled,
    /// `KILL QUERY` found nothing: the query had already finished (its results stand).
    FinishedFirst,
    /// The kill was accepted but the query was still listed when the wait ran out (or the
    /// check itself failed): offer a retry and `KILL … SYNC`.
    StillRunning,
    /// The app stopped waiting but could not stop the statement (the Query API).
    Abandoned,
    /// The kill was refused (e.g. 497 `ACCESS_DENIED`).
    Failed(QueryError),
}

/// `KILL QUERY … ASYNC` (the default) or `… SYNC` (an explicit retry).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KillMode {
    Async,
    Sync,
}

/// `KILL QUERY [ON CLUSTER default] WHERE query_id = {qid:String} ASYNC|SYNC`.
pub fn kill_sql(cluster: bool, mode: KillMode) -> String {
    let on = if cluster { "ON CLUSTER default " } else { "" };
    let mode = match mode {
        KillMode::Async => "ASYNC",
        KillMode::Sync => "SYNC",
    };
    format!("KILL QUERY {on}WHERE query_id = {{qid:String}} {mode}")
}

/// The kill request: internal (sessionless), tagged `cancel`, and without `readonly`, since a
/// read-only user may still kill their own queries.
pub fn kill_request(query_id: &str, cluster: bool, mode: KillMode) -> QueryRequest {
    let params = BTreeMap::from([("qid".to_owned(), query_id.to_owned())]);
    let mut q = QueryRequest::internal(kill_sql(cluster, mode), params).tag("cancel");
    q.readonly = false;
    q
}

/// Kill `query_id` with `KILL … ASYNC` and wait up to `wait` for it to leave
/// `system.processes`. `cluster` for Cloud targets (`ON CLUSTER default`, every replica).
pub async fn cancel_http(
    t: &dyn QueryTransport,
    query_id: &str,
    cluster: bool,
    wait: Duration,
) -> CancelOutcome {
    kill_and_confirm(t, query_id, cluster, KillMode::Async, wait).await
}

/// [`cancel_http`] with an explicit [`KillMode`] (the Retry and `KILL … SYNC` actions).
pub async fn kill_and_confirm(
    t: &dyn QueryTransport,
    query_id: &str,
    cluster: bool,
    mode: KillMode,
    wait: Duration,
) -> CancelOutcome {
    let killed = match collect(t, kill_request(query_id, cluster, mode)).await {
        Ok(rs) => rs.len(),
        Err(e) => return CancelOutcome::Failed(e),
    };
    if killed == 0 {
        return CancelOutcome::FinishedFirst;
    }
    let until = Instant::now() + wait;
    loop {
        match collect(t, processes_request(query_id, cluster)).await {
            Ok(rs) if rs.is_empty() => return CancelOutcome::Cancelled,
            Ok(_) => {}
            // The kill went through, but nothing can confirm it.
            Err(_) => return CancelOutcome::StillRunning,
        }
        if Instant::now() + CANCEL_POLL_EVERY > until {
            return CancelOutcome::StillRunning;
        }
        tokio::time::sleep(CANCEL_POLL_EVERY).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kill_statements() {
        assert_eq!(
            kill_sql(false, KillMode::Async),
            "KILL QUERY WHERE query_id = {qid:String} ASYNC"
        );
        assert_eq!(
            kill_sql(true, KillMode::Sync),
            "KILL QUERY ON CLUSTER default WHERE query_id = {qid:String} SYNC"
        );
        let q = kill_request("q-1", false, KillMode::Async);
        assert!(!q.readonly && q.session.is_none());
        assert!(q.wire_sql().starts_with("/* chwb:cancel */ KILL QUERY"));
    }
}
