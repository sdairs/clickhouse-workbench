//! `Session` (WB-024-b): one query tab's HTTP session.
//!
//! It records the text of every `SET` and `USE` that succeeded in it (the tab calls
//! [`Session::record`]). ClickHouse locks a session while a query runs (code 373
//! `SESSION_IS_LOCKED`), so only the tab's own statements use it: schema, completion, stats,
//! cancel and probes are sessionless. On code 372 `SESSION_NOT_FOUND` (expired, a server
//! restart, or a Cloud load balancer routing to another replica) [`Session::run`] starts a new
//! id, replays the recorded statements, and re-sends the failed statement once (safe: it never
//! ran); temporary tables are lost, which [`Session::take_notice`] reports.
//!
//! 372 is recognised as the `Err` of `execute` (with `session_check=1` it is a pre-body error,
//! and `HttpDirect::execute` returns those as `Err`). Transports without sessions
//! (`Caps.sessions == false`) get the request unchanged.

use crate::error::QueryError;
use crate::http::exception::SESSION_NOT_FOUND;
use crate::lex::{Tok, tokens};
use crate::split::{Statement, StatementKind};
use crate::transport::{QueryEvent, QueryRequest, QueryStream, QueryTransport, SessionId};

/// What happened to a session that the tab should tell the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionNotice {
    /// The server lost the session; a new one was started and `replayed` statements re-run.
    Renewed {
        replayed: usize,
        temporary_tables_lost: bool,
    },
}

/// A query tab's session. See the module docs.
#[derive(Debug)]
pub struct Session {
    id: SessionId,
    /// `SET` / `USE` texts, in order.
    recorded: Vec<String>,
    /// A `CREATE TEMPORARY TABLE` succeeded in the current id.
    temporary: bool,
    notice: Option<SessionNotice>,
}

impl Default for Session {
    fn default() -> Self {
        Self::new()
    }
}

impl Session {
    pub fn new() -> Self {
        Session {
            id: SessionId::new(),
            recorded: Vec::new(),
            temporary: false,
            notice: None,
        }
    }

    pub fn id(&self) -> &SessionId {
        &self.id
    }

    /// The statements a renewal replays.
    pub fn recorded(&self) -> &[String] {
        &self.recorded
    }

    /// Note a statement that succeeded in this session: `SET` and `USE` are kept for replay, a
    /// `CREATE TEMPORARY TABLE` marks temporary tables as present. Others are ignored.
    pub fn record(&mut self, stmt: &Statement, sql: &str) {
        let Some(text) = sql.get(stmt.range.clone()) else {
            return;
        };
        match stmt.kind {
            StatementKind::Set | StatementKind::Use => self.recorded.push(text.to_owned()),
            StatementKind::Create => {
                let second = tokens(text)
                    .filter(|(t, _)| matches!(t, Tok::Keyword | Tok::Ident))
                    .nth(1);
                if second.is_some_and(|(_, r)| text[r].eq_ignore_ascii_case("TEMPORARY")) {
                    self.temporary = true;
                }
            }
            _ => {}
        }
    }

    /// The last renewal, once.
    pub fn take_notice(&mut self) -> Option<SessionNotice> {
        self.notice.take()
    }

    /// Run `q` in this session (see the module docs for the 372 renewal).
    pub async fn run(
        &mut self,
        t: &dyn QueryTransport,
        mut q: QueryRequest,
    ) -> Result<QueryStream, QueryError> {
        if !t.capabilities().sessions {
            q.session = None;
            return t.execute(q).await;
        }
        q.session = Some(self.id.clone());
        match t.execute(q.clone()).await {
            Err(QueryError::Server(e)) if e.code == SESSION_NOT_FOUND => {
                self.renew(t).await?;
                q.session = Some(self.id.clone());
                t.execute(q).await
            }
            r => r,
        }
    }

    async fn renew(&mut self, t: &dyn QueryTransport) -> Result<(), QueryError> {
        self.id = SessionId::new();
        for sql in &self.recorded {
            let mut q = QueryRequest::user(sql.as_str());
            q.session = Some(self.id.clone());
            let mut s = t.execute(q).await?;
            while let Some(ev) = s.next().await {
                match ev {
                    QueryEvent::Failed(e) => return Err(e),
                    QueryEvent::Finished(_) => break,
                    _ => {}
                }
            }
        }
        self.notice = Some(SessionNotice::Renewed {
            replayed: self.recorded.len(),
            temporary_tables_lost: std::mem::take(&mut self.temporary),
        });
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design
mod tests {
    use super::*;
    use crate::split::split;

    #[test]
    fn records_set_use_and_temporary_tables() {
        let sql = "SET max_threads = 1; USE db; SELECT 1; CREATE TEMPORARY TABLE t (x UInt8); CREATE TABLE u (x UInt8) ENGINE = Memory";
        let mut s = Session::new();
        let stmts = split(sql);
        for st in &stmts[..3] {
            s.record(st, sql);
        }
        assert_eq!(s.recorded(), ["SET max_threads = 1", "USE db"]);
        assert!(!s.temporary);
        s.record(&stmts[4], sql);
        assert!(!s.temporary);
        s.record(&stmts[3], sql);
        assert!(s.temporary);
        assert_ne!(Session::new().id(), s.id());
    }
}
