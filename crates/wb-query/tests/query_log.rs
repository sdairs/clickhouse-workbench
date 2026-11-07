//! Stats (WB-031): `system.query_log` rows decoded from cassettes captured on scratch local 24.10
//! and 26.9 servers, the flush policy end to end on `FakeClickHouse` (a local lookup flushes
//! first, a Cloud one never does and reads every replica), and the poll schedule in virtual time.

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wb_query::decode::{RowDecoder, WireFormat};
use wb_query::fake::{Cassette, FakeClickHouse, cassette};
use wb_query::http::{HttpDirect, HttpEndpoint};
use wb_query::query_log::{
    FlushPolicy, POLL_SCHEDULE, decode_row, event_descriptions, is_missing_table, log_queries,
    lookup, lookup_by_text, order_events,
};
use wb_query::result::ResultSet;
use wb_query::scripted::ScriptedTransport;
use wb_query::transport::{Caps, Finish, QueryEvent};

fn dir(version: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../fixtures/http/{version}"))
}

fn load(version: &str, case: &str) -> Cassette {
    cassette::load(&dir(version).join(format!("{case}.json")))
        .unwrap()
        .remove(0)
}

fn rows(version: &str, case: &str) -> ResultSet {
    let c = load(version, case);
    let body: Vec<u8> = c
        .response
        .chunks
        .iter()
        .flat_map(|ch| ch.bytes().unwrap())
        .collect();
    let mut d = RowDecoder::new(WireFormat::CompactWithNamesAndTypes, 100_000);
    let mut evs = d.feed(&body);
    evs.extend(d.finish());
    let mut rs = ResultSet::default();
    for ev in evs {
        match ev {
            QueryEvent::Schema(s) => rs = ResultSet::new(s),
            QueryEvent::Rows(c) => rs.push(c),
            _ => {}
        }
    }
    rs
}

/// The `started` the captured lookups were sent with.
fn started(case: &str) -> SystemTime {
    let c = load("26.9", case);
    let secs: u64 = c.request.params["param_started"].parse().unwrap();
    UNIX_EPOCH + Duration::from_secs(secs)
}

#[test]
fn rows_decode_on_both_versions() {
    for v in ["26.9", "24.10"] {
        let r = decode_row(&rows(v, "query-log-finish")).unwrap();
        assert!(r.finished(), "{v}");
        assert_eq!(
            (r.read_rows, r.result_rows, r.result_bytes),
            (0, 1, 136),
            "{v}"
        );
        assert!(r.memory > 1_000_000, "{v}");
        assert_eq!(r.exception_code, 0);
        assert_eq!(r.query_kind, "Select");
        assert_eq!(r.tables, ["default.t"]);
        assert!(r.functions.contains(&"lessOrEquals".to_owned()));
        assert!(r.peak_threads.is_some_and(|n| n > 0), "{v}");
        let ev: std::collections::HashMap<_, _> = r.profile_events.iter().cloned().collect();
        assert_eq!(
            ev.get("SelectedMarksTotal"),
            Some(&37),
            "{v}: quoted UInt64s too"
        );
        assert!(r.settings.iter().any(|(k, _)| k == "session_timezone"));
    }
    let x = decode_row(&rows("26.9", "query-log-exception")).unwrap();
    assert_eq!(x.kind, "ExceptionWhileProcessing");
    assert_eq!(x.exception_code, 395);
    assert!(x.exception.contains("FUNCTION_THROW_IF_VALUE_IS_NON_ZERO"));
    assert!(decode_row(&rows("26.9", "query-log-empty")).is_none());
}

#[test]
fn pinned_events_first_on_the_captured_row() {
    let r = decode_row(&rows("26.9", "query-log-finish")).unwrap();
    let names: Vec<String> = order_events(&r.profile_events)
        .into_iter()
        .map(|e| e.0)
        .collect();
    assert_eq!(
        &names[..7],
        [
            "SelectedParts",
            "ReadCompressedBytes",
            "MarkCacheHits",
            "RealTimeMicroseconds",
            "UserTimeMicroseconds",
            "SystemTimeMicroseconds",
            "NetworkSendBytes",
        ]
    );
}

fn all_26_9() -> Vec<Cassette> {
    [
        "query-log-flush",
        "query-log-peak-threads",
        "query-log-finish",
        "query-log-exception",
        "query-log-by-text",
        "query-log-log-queries",
        "query-log-events",
    ]
    .iter()
    .map(|c| load("26.9", c))
    .collect()
}

#[tokio::test]
async fn a_local_lookup_flushes_then_selects() {
    let fake = FakeClickHouse::with(all_26_9()).await;
    let t = HttpDirect::new(HttpEndpoint::local(fake.port())).unwrap();
    let waits = Arc::new(Mutex::new(Vec::new()));
    let w = waits.clone();
    let row = lookup(
        &t,
        "00000000-0000-4000-8000-000000000001",
        started("query-log-finish"),
        false,
        FlushPolicy::FlushFirst,
        move |d| w.lock().unwrap().push(d),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(row.finished());
    assert!(waits.lock().unwrap().is_empty(), "a flush needs no wait");
    let sent: Vec<String> = fake
        .requests()
        .into_iter()
        .filter(|r| r.body.contains("chwb:stats"))
        .map(|r| r.body)
        .collect();
    let flush = sent.iter().position(|b| b.ends_with("SYSTEM FLUSH LOGS"));
    let select = sent
        .iter()
        .position(|b| b.contains("FROM system.query_log"));
    assert!(flush.is_some() && flush < select, "{sent:?}");
    let flush_req = fake
        .requests()
        .into_iter()
        .find(|r| r.body.ends_with("SYSTEM FLUSH LOGS"))
        .unwrap();
    assert_eq!(
        flush_req.param("readonly"),
        None,
        "the flush writes the log tables"
    );
    assert_eq!(flush_req.param("wait_end_of_query"), Some("1"));
}

#[tokio::test]
async fn a_cloud_lookup_never_flushes_and_reads_every_replica() {
    let mut cluster = load("26.9", "query-log-finish");
    cluster.request.sql = None;
    cluster.request.sql_regex =
        Some(r"FROM clusterAllReplicas\(default, system\.query_log\) WHERE".into());
    let mut cs = all_26_9();
    cs.push(cluster);
    let fake = FakeClickHouse::with(cs).await;
    let t = HttpDirect::new(HttpEndpoint::local(fake.port())).unwrap();
    let waits = Arc::new(Mutex::new(Vec::new()));
    let w = waits.clone();
    let row = lookup(
        &t,
        "00000000-0000-4000-8000-000000000001",
        started("query-log-finish"),
        true,
        FlushPolicy::PollOnly,
        move |d| w.lock().unwrap().push(d),
    )
    .await
    .unwrap();
    assert!(row.is_some());
    assert_eq!(*waits.lock().unwrap(), [Duration::from_secs(1)]);
    let bodies: Vec<String> = fake.requests().into_iter().map(|r| r.body).collect();
    assert!(!bodies.iter().any(|b| b.contains("FLUSH")), "{bodies:?}");
    assert!(
        bodies
            .iter()
            .any(|b| b.contains("clusterAllReplicas(default, system.query_log)"))
    );
}

fn empty_result() -> Vec<(Duration, QueryEvent)> {
    vec![(Duration::ZERO, QueryEvent::Finished(Finish::default()))]
}

#[tokio::test(start_paused = true)]
async fn polls_on_the_1_2_4_8_schedule_in_virtual_time() {
    // The peak probe, then four empty lookups.
    let t = ScriptedTransport::new(empty_result(), Caps::HTTP)
        .then(empty_result())
        .then(empty_result())
        .then(empty_result())
        .then(empty_result());
    let t0 = tokio::time::Instant::now();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s = seen.clone();
    let row = lookup(
        &t,
        "q",
        SystemTime::now(),
        true,
        FlushPolicy::PollOnly,
        move |d| s.lock().unwrap().push((d, t0.elapsed())),
    )
    .await
    .unwrap();
    assert!(row.is_none());
    let secs = |n| Duration::from_secs(n);
    assert_eq!(
        *seen.lock().unwrap(),
        [
            (secs(1), secs(0)),
            (secs(2), secs(1)),
            (secs(4), secs(3)),
            (secs(8), secs(7)),
        ]
    );
    assert_eq!(t0.elapsed(), POLL_SCHEDULE.iter().sum::<Duration>());
    let reqs = t.requests();
    assert_eq!(reqs.len(), 5);
    assert!(reqs.iter().all(|r| !r.sql.contains("FLUSH")));
    assert!(
        reqs[1..]
            .iter()
            .all(|r| r.sql.contains("clusterAllReplicas"))
    );
}

#[tokio::test]
async fn find_by_text_probe_and_events() {
    let fake = FakeClickHouse::with(all_26_9()).await;
    let t = HttpDirect::new(HttpEndpoint::local(fake.port())).unwrap();
    let c = load("26.9", "query-log-by-text");
    let at = |k: &str| UNIX_EPOCH + Duration::from_secs(c.request.params[k].parse().unwrap());
    let row = lookup_by_text(
        &t,
        &c.request.params["param_sql"],
        at("param_from"),
        at("param_to"),
        false,
    )
    .await
    .unwrap()
    .unwrap();
    assert!(row.finished() && row.tables == ["default.t"]);
    assert!(log_queries(&t).await.unwrap());
    let ev = event_descriptions(&t).await.unwrap();
    assert!(
        ev.iter()
            .any(|(n, d)| n == "SelectedParts" && !d.is_empty())
    );
    let r = fake
        .requests()
        .into_iter()
        .find(|r| r.body.contains("system.events"))
        .unwrap();
    assert_eq!(r.param("system_events_show_zero_values"), Some("1"));
}

#[tokio::test]
async fn a_server_without_query_log_is_told_apart() {
    let fake = FakeClickHouse::start(&dir("handwritten").join("query-log-missing.json")).await;
    let t = HttpDirect::new(HttpEndpoint::local(fake.port())).unwrap();
    let e = lookup(
        &t,
        "q",
        SystemTime::now(),
        false,
        FlushPolicy::FlushFirst,
        |_| {},
    )
    .await
    .unwrap_err();
    assert!(is_missing_table(&e), "{e:?}");
}
