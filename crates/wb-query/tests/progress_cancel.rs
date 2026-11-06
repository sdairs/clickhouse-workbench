//! WB-027 on `FakeClickHouse`: in-band progress folded into `RunStats`, `ProgressPoller` on a
//! server without it, and `cancel_http`'s three outcomes, over the hand-written cassettes in
//! `workbench/fixtures/http/handwritten/`.

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use wb_query::cancel::{CancelOutcome, KillMode, cancel_http, kill_and_confirm};
use wb_query::error::QueryError;
use wb_query::fake::{Cassette, FakeClickHouse, cassette};
use wb_query::http::{HttpDirect, HttpEndpoint, ServerInfo};
use wb_query::progress::{POLL_EVERY, ProgressPoller, RunStats, StatsSource};
use wb_query::transport::{
    Caps, ProgressSource, QueryEvent, QueryRequest, QueryStream, QueryTransport,
};

fn file(case: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/http/handwritten")
        .join(format!("{case}.json"))
}

fn load(case: &str) -> Vec<Cassette> {
    cassette::load(&file(case)).unwrap()
}

/// A 24.10-like server: no in-band progress, so the run polls `system.processes`.
fn old_server(f: &FakeClickHouse) -> HttpDirect {
    HttpDirect::new(HttpEndpoint::local(f.port()))
        .unwrap()
        .with_server_info(ServerInfo {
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

#[tokio::test]
async fn in_band_progress_arrives_before_the_rows_and_sets_the_final_elapsed() {
    let f = FakeClickHouse::with(load("withprogress-slow")).await;
    let h = HttpDirect::new(HttpEndpoint::local(f.port())).unwrap();
    let q = QueryRequest::user("SELECT sum(number) AS s FROM numbers_mt(750000000)");
    let evs = events(h.execute(q).await.unwrap()).await;
    assert_eq!(h.capabilities().progress, ProgressSource::InBand);

    let first_rows = evs
        .iter()
        .position(|e| matches!(e, QueryEvent::Rows(_)))
        .expect("a data row");
    let progress: Vec<_> = evs
        .iter()
        .enumerate()
        .filter_map(|(i, e)| match e {
            QueryEvent::Progress(p) => Some((i, p.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(progress.len(), 4, "{evs:?}");
    assert!(progress.iter().all(|(i, _)| *i < first_rows));

    let mut stats = RunStats::default();
    for (_, p) in &progress {
        stats.apply(p, StatsSource::InBand);
    }
    stats.finished = true;
    let last = &progress[3].1;
    assert_eq!(
        stats.server_elapsed,
        Some(Duration::from_nanos(last.elapsed_ns))
    );
    assert_eq!(stats.elapsed(), Duration::from_millis(4200));
    assert_eq!(stats.read_rows, 310_378_496);
    assert_eq!(stats.percent().map(f32::round), Some(41.0));

    // Progress never comes from headers: not asked for, not sent.
    for r in f.requests() {
        assert_eq!(r.param("send_progress_in_http_headers"), None, "{r:?}");
    }
    for c in load("withprogress-slow") {
        assert!(
            c.response
                .headers
                .iter()
                .all(|(k, _)| !k.eq_ignore_ascii_case("X-ClickHouse-Progress"))
        );
    }
}

/// Records when each `system.processes` poll went out.
struct Timed {
    inner: HttpDirect,
    polls: Mutex<Vec<(Instant, String)>>,
}

#[async_trait]
impl QueryTransport for Timed {
    async fn execute(&self, q: QueryRequest) -> Result<QueryStream, QueryError> {
        if q.sql.contains("system.processes") {
            let qid = q.params.get("qid").cloned().unwrap_or_default();
            self.polls.lock().unwrap().push((Instant::now(), qid));
        }
        self.inner.execute(q).await
    }
    async fn cancel(&self, query_id: &str) -> Result<(), QueryError> {
        self.inner.cancel(query_id).await
    }
    fn capabilities(&self) -> Caps {
        self.inner.capabilities()
    }
}

#[tokio::test]
async fn the_poller_asks_for_the_runs_query_id_at_most_every_500_ms_and_stops_with_the_stream() {
    let mut cs = load("slow-stream");
    cs.extend(load("processes-poll"));
    let f = FakeClickHouse::with(cs).await;
    let t = Arc::new(Timed {
        inner: old_server(&f),
        polls: Mutex::default(),
    });
    assert_eq!(t.capabilities().progress, ProgressSource::ProcessesPoll);
    let q = QueryRequest::user("SELECT number AS n, sleepEachRow(0.4) FROM numbers(5)");
    let id = q.query_id.clone();
    let started = Instant::now();
    let stream = t.execute(q).await.unwrap();
    let (task, mut rx) = ProgressPoller::spawn(t.clone(), id.clone(), false, POLL_EVERY);
    let evs = events(stream).await;
    task.abort();
    assert!(
        matches!(evs.last(), Some(QueryEvent::Finished(_))),
        "{evs:?}"
    );
    let ran = started.elapsed();

    let mut got = Vec::new();
    while let Ok(p) = rx.try_recv() {
        got.push(p);
    }
    assert!(!got.is_empty(), "no progress from the poll");
    let p = &got[0];
    assert_eq!((p.read_rows, p.read_bytes), (1_200_000, 9_600_000));
    assert_eq!(p.elapsed_ns, 1_204_000_000);
    assert_eq!(p.memory_usage, 8_388_608);

    let polls = t.polls.lock().unwrap().clone();
    assert!(polls.iter().all(|(_, qid)| *qid == id), "{polls:?}");
    let gaps: Vec<_> = polls.windows(2).map(|w| w[1].0 - w[0].0).collect();
    assert!(
        gaps.iter().all(|g| *g >= Duration::from_millis(495)),
        "{gaps:?}"
    );
    assert!(polls[0].0 - started >= Duration::from_millis(295));
    let most = 2 + (ran.as_millis() as usize).saturating_sub(300) / 500;
    assert!(polls.len() <= most, "{} polls in {ran:?}", polls.len());
    // The stream is over and the task aborted: no more polls.
    let n = polls.len();
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(t.polls.lock().unwrap().len(), n);
    // The fake saw each poll with the run's query id as `param_qid`.
    let seen = f
        .requests()
        .into_iter()
        .filter(|r| r.body.contains("system.processes"))
        .filter(|r| r.param("param_qid") == Some(id.as_str()) && r.param("session_id").is_none())
        .count();
    assert_eq!(seen, n);
}

#[tokio::test]
async fn a_failing_poll_ends_the_poller_quietly() {
    // No processes cassette: the fake answers 500 (code 0), as a server without the privilege.
    let f = FakeClickHouse::with(load("slow-stream")).await;
    let t: Arc<dyn QueryTransport> = Arc::new(old_server(&f));
    let (task, mut rx) = ProgressPoller::spawn(t, "q-1".into(), false, POLL_EVERY);
    assert!(rx.recv().await.is_none(), "closed, no progress");
    assert!(task.await.is_ok());
}

/// A hung query on `h`, its stream dropped by the caller (as the app does before the kill).
async fn hung(h: &HttpDirect) -> String {
    let q = QueryRequest::user("SELECT number, sleepEachRow(1) FROM numbers(100)");
    let id = q.query_id.clone();
    let mut s = h.execute(q).await.unwrap();
    assert!(matches!(s.next().await, Some(QueryEvent::Started(_))));
    drop(s);
    id
}

#[tokio::test]
async fn cancel_kills_sessionless_and_confirms_once_the_query_is_gone() {
    let mut cs = load("cancel-hang");
    cs.extend(load("kill-query"));
    let mut poll = load("processes-poll");
    poll[0].times = Some(2);
    cs.extend(poll);
    cs.extend(load("processes-empty"));
    let f = FakeClickHouse::with(cs).await;
    let h = old_server(&f);
    let id = hung(&h).await;
    let out = cancel_http(&h, &id, false, Duration::from_secs(5)).await;
    assert_eq!(out, CancelOutcome::Cancelled);

    let reqs = f.requests();
    let kill = reqs.iter().find(|r| r.is_kill()).expect("a KILL QUERY");
    assert!(
        kill.body
            .ends_with("KILL QUERY WHERE query_id = {qid:String} ASYNC"),
        "{}",
        kill.body
    );
    assert_eq!(kill.param("param_qid"), Some(id.as_str()));
    assert_eq!(kill.param("session_id"), None);
    assert_eq!(kill.param("readonly"), None);
    assert!(f.killed().contains(&id));
    // Two polls still saw it, the third did not.
    let polls = reqs
        .iter()
        .filter(|r| r.body.contains("system.processes"))
        .count();
    assert_eq!(polls, 3);
}

#[tokio::test]
async fn a_stream_that_finished_first_keeps_its_results() {
    let mut cs = load("select-one");
    cs.extend(load("kill-query-none"));
    let f = FakeClickHouse::with(cs).await;
    let h = old_server(&f);
    let q = QueryRequest::user("SELECT 1 AS n");
    let id = q.query_id.clone();
    let evs = events(h.execute(q).await.unwrap()).await;
    assert!(matches!(evs.last(), Some(QueryEvent::Finished(_))));
    let out = cancel_http(&h, &id, false, Duration::from_secs(5)).await;
    assert_eq!(out, CancelOutcome::FinishedFirst);
    assert!(
        f.requests()
            .iter()
            .all(|r| !r.body.contains("system.processes")),
        "nothing to wait for"
    );
}

#[tokio::test]
async fn a_query_still_listed_after_the_wait_is_still_running() {
    let mut cs = load("cancel-hang");
    cs.extend(load("kill-query"));
    cs.extend(load("processes-poll"));
    let f = FakeClickHouse::with(cs).await;
    let h = old_server(&f);
    let id = hung(&h).await;
    let started = Instant::now();
    let out = cancel_http(&h, &id, false, Duration::from_millis(600)).await;
    assert_eq!(out, CancelOutcome::StillRunning);
    assert!(started.elapsed() >= Duration::from_millis(450));
    let polls = f
        .requests()
        .iter()
        .filter(|r| r.body.contains("system.processes"))
        .count();
    assert!(
        (2..=4).contains(&polls),
        "{polls} polls at 250 ms over 600 ms"
    );
    // The explicit retry is SYNC, on the cluster for Cloud.
    let out = kill_and_confirm(&h, &id, true, KillMode::Sync, Duration::ZERO).await;
    assert_eq!(out, CancelOutcome::StillRunning);
    let last_kill = f
        .requests()
        .into_iter()
        .rev()
        .find(|r| r.is_kill())
        .unwrap();
    assert!(
        last_kill
            .body
            .ends_with("KILL QUERY ON CLUSTER default WHERE query_id = {qid:String} SYNC")
    );
    let last_poll = f
        .requests()
        .into_iter()
        .rev()
        .find(|r| r.body.contains("processes"))
        .unwrap();
    assert!(
        last_poll
            .body
            .contains("clusterAllReplicas(default, system.processes)")
    );
}

#[tokio::test]
async fn a_refused_kill_is_an_error_with_its_code() {
    let mut cs = load("cancel-hang");
    cs.extend(load("kill-query-denied"));
    let f = FakeClickHouse::with(cs).await;
    let h = old_server(&f);
    let id = hung(&h).await;
    match cancel_http(&h, &id, false, Duration::from_secs(1)).await {
        CancelOutcome::Failed(QueryError::Server(e)) => {
            assert_eq!((e.code, e.name.as_deref()), (497, Some("ACCESS_DENIED")))
        }
        other => panic!("{other:?}"),
    }
}
