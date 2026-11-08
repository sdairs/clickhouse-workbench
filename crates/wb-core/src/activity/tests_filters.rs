//! WB-046's filter and time-helper tests (split from `tests.rs`).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use uuid::Uuid;

use super::tests::{ORG, PROD, S1, command, ctx, ddl, journal, local, prod, store_with, t};
use super::*;

#[test]
fn filters_combine_actor_target_kind_and_text() {
    let r = command(
        &format!("cloud service start {PROD} --org-id {ORG} --json"),
        "2026-11-06T11:58:00Z",
    );
    let mut agent = ddl(
        prod(),
        "CREATE TABLE analytics.events_hourly (x UInt8)",
        "2026-11-06T12:00:00Z",
    );
    agent.row.http_user_agent = "clickhousectl/0.5.0 (agent=claude-code)".into();
    let other = ddl(local(), "DROP TABLE tmp.x", "2026-11-06T12:01:00Z");
    let mut failed = ddl(
        local(),
        "ALTER TABLE a DROP COLUMN nope",
        "2026-11-06T12:02:00Z",
    );
    failed.row.kind = "ExceptionWhileProcessing".into();
    failed.row.exception_code = Some(10);
    let s = store_with(
        vec![
            SourceRecord::Command(r),
            SourceRecord::Ddl(agent),
            SourceRecord::Ddl(other),
            SourceRecord::Ddl(failed),
        ],
        ctx(),
    );
    let n = |f: &ActivityFilter| s.query(f).len();
    assert_eq!(
        n(&ActivityFilter::default()),
        3,
        "failed DDL is hidden by default"
    );
    let all = ActivityFilter {
        include_failed: true,
        ..ActivityFilter::default()
    };
    assert_eq!(n(&all), 4);
    let mut f = all.clone();
    f.actors.insert(ActorClass::Agent);
    assert_eq!(n(&f), 1);
    f.target = Some(local());
    assert_eq!(n(&f), 0, "actor ∧ target");
    let mut f = all.clone();
    f.target = Some(prod());
    assert_eq!(n(&f), 2);
    f.kinds.insert(ActivityKind::Ddl);
    assert_eq!(n(&f), 1, "target ∧ kind");
    f.text = "EVENTS_HOURLY".into();
    assert_eq!(n(&f), 1);
    f.text = "nothing like it".into();
    assert_eq!(n(&f), 0, "∧ text");
    let mut f = all;
    f.sessions.insert(Uuid::parse_str(S1).unwrap());
    assert_eq!(n(&f), 1, "the session chip");
}

/// FU-17 item 4: "Include failed" hides and shows failures from every source, not only DDL.
#[test]
fn include_failed_applies_to_every_source() {
    let mut cmd = command("local clickhouse start dev --json", "2026-11-06T11:00:00Z");
    cmd.outcome = wb_chctl::Outcome::Failed {
        exit: 1,
        code: Some("port_in_use".into()),
    };
    let mut j = journal(
        "human",
        "local clickhouse stop",
        "2026-11-06T11:10:00Z",
        true,
    );
    j.outcome = Some("error".into());
    j.error_code = Some("server_not_running".into());
    let mut failed_ddl = ddl(local(), "DROP TABLE a.b", "2026-11-06T11:20:00Z");
    failed_ddl.row.kind = "ExceptionWhileProcessing".into();
    failed_ddl.row.exception_code = Some(60);
    let ok = command("local clickhouse stop test --json", "2026-11-06T11:30:00Z");
    let s = store_with(
        vec![
            SourceRecord::Command(cmd),
            SourceRecord::Journal(j),
            SourceRecord::Ddl(failed_ddl),
            SourceRecord::Command(ok),
        ],
        ctx(),
    );
    let hidden = s.query(&ActivityFilter::default());
    assert_eq!(hidden.len(), 1, "unchecked: only the success");
    assert!(hidden.iter().all(|e| !e.outcome.failed()));
    let shown = s.query(&ActivityFilter {
        include_failed: true,
        ..ActivityFilter::default()
    });
    assert_eq!(shown.len(), 4, "checked: every source's failures");
    let summaries: Vec<&str> = shown.iter().map(|e| e.summary.as_str()).collect();
    assert!(
        summaries.contains(&"couldn't start dev: port in use"),
        "{summaries:?}"
    );
    assert!(
        summaries.contains(&"couldn't drop a.b: Code 60"),
        "{summaries:?}"
    );
}

/// FU-17 item 1: a start is logged when it ends — no "started dev" while it runs, one after.
#[test]
fn a_start_is_an_event_only_once_it_ends() {
    let mut r = command("local clickhouse start dev --json", "2026-11-06T11:00:00Z");
    r.outcome = wb_chctl::Outcome::Running;
    let mut s = ActivityStore::default();
    s.ingest(sources::command_log::batch(std::slice::from_ref(&r), 0));
    let started = |s: &ActivityStore| {
        s.query(&ActivityFilter::default())
            .iter()
            .filter(|e| e.summary == "started dev")
            .count()
    };
    assert!(s.is_empty(), "nothing while the start runs");
    r.outcome = wb_chctl::Outcome::Ok;
    s.ingest(sources::command_log::batch(std::slice::from_ref(&r), 0));
    assert_eq!(started(&s), 1);
}

#[test]
fn time_helpers_round_trip_and_group_by_local_day() {
    let ts = t("2026-11-06T23:30:00.250Z");
    assert_eq!(utc_micros(ts), "2026-11-06 23:30:00.250000");
    assert_eq!(local_day(ts, 0), "2026-11-06");
    assert_eq!(
        local_day(ts, 3600),
        "2026-11-07",
        "an hour east is tomorrow"
    );
    assert_eq!(local_day(ts, -3600), "2026-11-06");
    assert_eq!(t("2026-11-06T23:30:00.25+01:00"), ts - 3600 * SECOND);
    assert_eq!(parse_time("2026-11-06 23:30:00.250000"), Some(ts));
    assert_eq!(ts_of(system_of(ts)), ts);
    let now = t("2026-11-07T08:00:00Z");
    assert_eq!(day_title(ts, now, 0), "Yesterday · Friday 6 November");
    assert_eq!(day_title(now, now, 0), "Today · Saturday 7 November");
    assert_eq!(
        day_title(t("2025-12-31T12:00:00Z"), now, 0),
        "Wednesday 31 December 2025"
    );
    assert_eq!(local_hm(ts, 0), "23:30");
    assert!(parse_time("not a time").is_none());
}
