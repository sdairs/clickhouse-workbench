//! `Session` on `HttpDirect` and `FakeClickHouse` (WB-024-b): renewal after
//! `SESSION_NOT_FOUND`, no retry on `SESSION_IS_LOCKED`, and transports without sessions.

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design

use std::path::Path;
use std::time::Duration;

use wb_query::error::QueryError;
use wb_query::fake::FakeClickHouse;
use wb_query::http::{HttpDirect, HttpEndpoint, ServerInfo};
use wb_query::scripted::ScriptedTransport;
use wb_query::session::{Session, SessionNotice};
use wb_query::split::split;
use wb_query::transport::{Caps, Finish, QueryEvent, QueryRequest, QueryStream, QueryTransport};

async fn fake(case: &str) -> FakeClickHouse {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/http/handwritten")
        .join(format!("{case}.json"));
    FakeClickHouse::start(&p).await
}

fn http(f: &FakeClickHouse) -> HttpDirect {
    HttpDirect::new(HttpEndpoint::local(f.port()))
        .unwrap()
        .with_server_info(ServerInfo::default())
}

async fn drain(mut s: QueryStream) -> Vec<QueryEvent> {
    let mut out = Vec::new();
    while let Some(ev) = s.next().await {
        out.push(ev);
    }
    out
}

#[tokio::test]
async fn session_not_found_replays_sets_then_resends_once() {
    let f = fake("session-not-found").await;
    let h = http(&f);
    let mut s = Session::new();
    let old = s.id().0.clone();

    let set = "SET max_threads = 1";
    let evs = drain(s.run(&h, QueryRequest::user(set)).await.unwrap()).await;
    assert!(matches!(evs.last(), Some(QueryEvent::Finished(_))));
    s.record(&split(set)[0], set);

    let evs = drain(
        s.run(&h, QueryRequest::user("SELECT 1 AS n"))
            .await
            .unwrap(),
    )
    .await;
    assert!(
        evs.iter()
            .any(|e| matches!(e, QueryEvent::Rows(c) if c.len() == 1)),
        "{evs:?}"
    );
    let new = s.id().0.clone();
    assert_ne!(old, new);
    assert_eq!(
        s.take_notice(),
        Some(SessionNotice::Renewed {
            replayed: 1,
            temporary_tables_lost: false
        })
    );
    assert_eq!(s.take_notice(), None);

    let reqs = f.requests();
    let seen: Vec<(&str, Option<&str>, Option<&str>)> = reqs
        .iter()
        .map(|r| {
            (
                r.body.as_str(),
                r.param("session_id"),
                r.param("session_check"),
            )
        })
        .collect();
    assert_eq!(
        seen,
        [
            (set, Some(old.as_str()), None),
            ("SELECT 1 AS n", Some(old.as_str()), Some("1")),
            (set, Some(new.as_str()), None),
            ("SELECT 1 AS n", Some(new.as_str()), Some("1")),
        ]
    );
    for r in &reqs {
        assert_eq!(r.param("session_timeout"), Some("600"));
    }
    // The SET waits for the end (no rows), the SELECT does not.
    assert_eq!(reqs[0].param("wait_end_of_query"), Some("1"));
    assert_eq!(reqs[1].param("wait_end_of_query"), None);
}

#[tokio::test]
async fn session_locked_is_a_server_error_without_retry() {
    let f = fake("session-locked").await;
    let h = http(&f);
    let mut s = Session::new();
    let e = s
        .run(&h, QueryRequest::user("SELECT 1 AS n"))
        .await
        .unwrap_err();
    let QueryError::Server(e) = e else {
        panic!("server error: {e:?}");
    };
    assert_eq!(
        (e.code, e.name.as_deref()),
        (373, Some("SESSION_IS_LOCKED"))
    );
    assert_eq!(f.requests().len(), 1, "no retry");
    assert_eq!(s.take_notice(), None);
}

#[tokio::test]
async fn sessionless_transports_get_no_session() {
    let t = ScriptedTransport::new(
        vec![(Duration::ZERO, QueryEvent::Finished(Finish::default()))],
        Caps::QUERY_API,
    );
    let mut s = Session::new();
    let _ = s.run(&t, QueryRequest::user("SELECT 1")).await.unwrap();
    assert_eq!(t.requests()[0].session, None);
    let t = ScriptedTransport::new(vec![], Caps::HTTP);
    let _ = s.run(&t, QueryRequest::user("SELECT 1")).await.unwrap();
    assert_eq!(t.requests()[0].session.as_ref(), Some(s.id()));
    assert!(t.capabilities().sessions);
}
