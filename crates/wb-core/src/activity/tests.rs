//! WB-046's unit tests: the attribution table (one case per rule, plus precedence), dedup and
//! linking, the scheduler never touching an idle Cloud service, filters, and the time helpers.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::SystemTime;

use uuid::Uuid;
use wb_chctl::models::activity::{Activity, ActorType};
use wb_chctl::{CommandRecord, Invocation};

use super::attribution::{self, agent_in_user_agent};
use super::poller::{Poller, TargetView};
use super::sources::journal::JournalEntry;
use super::*;
use crate::{Engine, Location, Status};

pub(super) const ORG: &str = "00000000-0000-4000-8000-000000000001";
pub(super) const PROD: &str = "00000000-0000-4000-8000-000000000011";
const STAGING: &str = "00000000-0000-4000-8000-000000000013";
pub(super) const S1: &str = "00000000-0000-4000-8000-00000000a5e1";

pub(super) fn t(s: &str) -> Ts {
    parse_time(s).unwrap()
}

fn st(s: &str) -> SystemTime {
    system_of(t(s))
}

pub(super) fn prod() -> TargetId {
    TargetId::CloudService {
        org: ORG.into(),
        id: PROD.into(),
    }
}

pub(super) fn local() -> TargetId {
    TargetId::LocalClickHouse {
        project: PathBuf::from("/fixture/acme"),
        name: "default".into(),
    }
}

fn session(profile: &str, id: &str, from: &str, to: Option<&str>) -> AgentSessionInfo {
    AgentSessionInfo {
        session: Uuid::parse_str(id).unwrap(),
        profile: profile.into(),
        actor: format!("agent:{profile}"),
        project: PathBuf::from("/fixture/acme"),
        pid: None,
        started: st(from),
        ended: to.map(st),
    }
}

pub(super) fn ctx() -> Context {
    Context {
        sessions: vec![session("claude-code", S1, "2026-11-04T10:00:00Z", None)],
        host_name: Some("dev-laptop".into()),
        os_user: Some("dev".into()),
        ..Context::default()
    }
}

pub(super) fn command(args: &str, at: &str) -> CommandRecord {
    let words: Vec<&str> = args.split_whitespace().collect();
    let mut inv = Invocation::new(words);
    inv.mutating = true;
    let mut r = CommandRecord::for_invocation(1, Uuid::new_v4(), &inv, "app:workbench");
    r.started_at = st(at);
    r.outcome = wb_chctl::Outcome::Ok;
    r.cwd = Some(PathBuf::from("/fixture/acme"));
    r
}

pub(super) fn journal(actor: &str, command: &str, at: &str, mutating: bool) -> JournalEntry {
    JournalEntry {
        v: 1,
        id: Uuid::new_v4().to_string(),
        phase: Some("end".into()),
        ts: Some(at.into()),
        duration_ms: Some(0),
        actor: sources::journal::JournalActor {
            id: actor.into(),
            ..Default::default()
        },
        command: command.into(),
        mutating,
        outcome: Some("ok".into()),
        targets: vec![sources::journal::JournalTarget {
            kind: "cloud_service".into(),
            org_id: Some(ORG.into()),
            service_id: Some(PROD.into()),
            ..Default::default()
        }],
        ..JournalEntry::default()
    }
}

fn cloud(kind: &str, actor: ActorType, ua: Option<&str>, at: &str) -> CloudActivity {
    CloudActivity {
        org: ORG.into(),
        activity: Activity {
            id: Some(Uuid::new_v4().to_string()),
            kind: Some(kind.into()),
            created_at: Some(at.into()),
            actor_type: Some(actor),
            actor_id: Some("key-1234567890abcdef".into()),
            actor_details: Some("ana@example.com".into()),
            user_agent: ua.map(str::to_owned),
            service_id: Some(PROD.into()),
            organization_id: Some(ORG.into()),
            ..Activity::default()
        },
    }
}

pub(super) fn ddl(target: TargetId, query: &str, at: &str) -> DdlRow {
    DdlRow {
        target,
        row: QueryLogRow {
            query_id: Uuid::new_v4().to_string(),
            query_kind: "Create".into(),
            kind: "QueryFinish".into(),
            user: "default".into(),
            query: query.into(),
            event_us: Some(t(at)),
            interface: Some(2),
            ..QueryLogRow::default()
        },
    }
}

pub(super) fn store_with(records: Vec<SourceRecord>, ctx: Context) -> ActivityStore {
    let mut s = ActivityStore::default();
    s.set_context(ctx);
    s.ingest(SourceBatch {
        records,
        ..SourceBatch::default()
    });
    s
}

// ---------------------------------------------------------------------------------------------
// Attribution: one case per rule.

#[test]
fn rule_1_command_log_is_you_exact() {
    let r = command(
        "cloud service start S --org-id O --json",
        "2026-11-06T12:00:00Z",
    );
    let a = attribution::command(&r);
    assert_eq!(
        (a.actor, a.confidence, a.rule),
        (Actor::You, Confidence::Exact, 1)
    );
}

#[test]
fn rule_2_journal_vocabulary_and_session_link() {
    let c = ctx();
    let mut j = journal(
        "agent:claude-code",
        "cloud service scale",
        "2026-11-06T12:00:00Z",
        true,
    );
    j.session = Some(S1.into());
    let a = attribution::journal(&j, &c).unwrap();
    assert_eq!(
        a.actor,
        Actor::Agent {
            id: "claude-code".into(),
            session: Some(Uuid::parse_str(S1).unwrap())
        }
    );
    assert_eq!((a.confidence, a.rule), (Confidence::Exact, 2));
    // A session the app doesn't know is not linked.
    j.session = Some("someone-else".into());
    assert_eq!(attribution::journal(&j, &c).unwrap().actor.session(), None);
    let who = |id: &str| attribution::journal(&journal(id, "x", "2026-11-06T12:00:00Z", true), &c);
    assert_eq!(who("human").unwrap().actor, Actor::You);
    assert!(
        who("app:workbench").is_none(),
        "a duplicate of the command log"
    );
    assert_eq!(
        who("ci").unwrap().actor,
        Actor::Unknown { hint: "CI".into() }
    );
    assert_eq!(
        who("unknown").unwrap().actor,
        Actor::Unknown {
            hint: String::new()
        }
    );
}

#[test]
fn rule_3_the_sql_editors_query_id_is_you() {
    let mut c = ctx();
    let d = ddl(
        local(),
        "CREATE TABLE a.b (x UInt8) ENGINE = Memory",
        "2026-11-06T12:00:00Z",
    );
    c.app_query_ids.insert(d.row.query_id.clone());
    let a = attribution::ddl(&d, &c, &[]).unwrap();
    assert_eq!((a.actor, a.rule), (Actor::You, 3));
    // The app's own internal statement is never an event.
    let own = ddl(
        local(),
        "/* chwb:schema */ CREATE TEMPORARY TABLE t (x UInt8)",
        "2026-11-06T12:00:00Z",
    );
    assert!(attribution::ddl(&own, &c, &[]).is_none());
}

#[test]
fn rule_4_log_comment_correlation_links_the_journal_entry() {
    let c = ctx();
    let mut j = journal(
        "agent:codex",
        "cloud service query",
        "2026-11-06T10:30:01Z",
        false,
    );
    j.invocation_id = Some("inv-3".into());
    let mut d = ddl(prod(), "TRUNCATE TABLE a.b", "2026-11-06T10:30:00Z");
    d.row.log_comment = r#"{"chctl":"inv-3","actor":"agent:codex","session":"x"}"#.into();
    let a = attribution::ddl(&d, &c, &[&j]).unwrap();
    assert_eq!(a.rule, 4);
    assert_eq!(a.confidence, Confidence::Exact);
    assert_eq!(
        a.actor,
        Actor::Agent {
            id: "codex".into(),
            session: None
        }
    );
    assert_eq!(a.link.as_deref(), Some(j.id.as_str()));
}

#[test]
fn rule_5_agent_in_the_user_agent_with_an_inferred_session() {
    assert_eq!(
        agent_in_user_agent("clickhousectl/0.5.0 (agent=claude-code)"),
        Some("claude-code")
    );
    assert_eq!(agent_in_user_agent("clickhousectl/0.5.0"), None);
    let c = ctx();
    let x = cloud(
        "service_start",
        ActorType::Api,
        Some("clickhousectl/0.5.0 (agent=claude-code)"),
        "2026-11-06T12:00:00Z",
    );
    let a = attribution::cloud(&x, &c);
    assert_eq!(a.rule, 5);
    assert_eq!(a.confidence, Confidence::Inferred, "the session is a guess");
    assert_eq!(a.actor.session(), Some(Uuid::parse_str(S1).unwrap()));
    // No dock session of that profile: the agent is known, no session, exact.
    let a = attribution::cloud(&x, &Context::default());
    assert_eq!(
        (a.actor, a.confidence),
        (
            Actor::Agent {
                id: "claude-code".into(),
                session: None
            },
            Confidence::Exact
        )
    );
}

#[test]
fn rule_6_cloud_actor_types() {
    let c = ctx();
    let at = "2026-11-06T12:00:00Z";
    let of = |ty, ua| attribution::cloud(&cloud("service_stop", ty, ua, at), &c);
    assert_eq!(of(ActorType::System, None).actor, Actor::CloudSystem);
    assert_eq!(of(ActorType::Support, None).actor, Actor::CloudSupport);
    let console = of(ActorType::User, Some("Mozilla/5.0 (X11; Linux x86_64)"));
    assert_eq!(
        console.actor,
        Actor::CloudConsole {
            user: Some("ana@example.com".into())
        }
    );
    assert_eq!((console.rule, console.confidence), (6, Confidence::Exact));
    assert_eq!(
        of(ActorType::Api, Some("curl/8")).actor,
        Actor::ApiKey {
            key_id: "key-1234567890abcdef".into()
        }
    );
    // Unknown actor types are shown verbatim.
    assert_eq!(
        of(ActorType::Unknown("robot".into()), None).actor,
        Actor::Unknown {
            hint: "robot".into()
        }
    );
}

#[test]
fn rule_7_native_ddl_from_this_machine_matched_by_time() {
    let c = ctx();
    let mut j = journal(
        "agent:claude-code",
        "local client",
        "2026-11-06T12:04:14Z",
        false,
    );
    j.duration_ms = Some(4000);
    j.session = Some(S1.into());
    j.targets = vec![sources::journal::JournalTarget {
        kind: "local_clickhouse".into(),
        name: Some("default".into()),
        project: Some("/fixture/acme".into()),
        ..Default::default()
    }];
    let mut d = ddl(
        local(),
        "CREATE TABLE a.b (x UInt8) ENGINE = Memory",
        "2026-11-06T12:04:12Z",
    );
    d.row.interface = Some(1);
    d.row.client_hostname = "dev-laptop".into();
    d.row.os_user = "dev".into();
    let a = attribution::ddl(&d, &c, &[&j]).unwrap();
    assert_eq!((a.rule, a.confidence), (7, Confidence::Inferred));
    assert_eq!(a.link.as_deref(), Some(j.id.as_str()));
    assert!(a.why.unwrap().contains("Claude Code · acme"));
    // 20 s later: no entry within ±5 s, a session merely running → Unknown, never a guess.
    let mut late = d.clone();
    late.row.event_us = Some(t("2026-11-06T12:04:40Z"));
    let a = attribution::ddl(&late, &c, &[&j]).unwrap();
    assert_eq!(
        a.actor,
        Actor::Unknown {
            hint: "this machine, during Claude Code · acme".into()
        }
    );
    // Another machine: rule 8.
    let mut away = d.clone();
    away.row.client_hostname = "build-box".into();
    assert_eq!(attribution::ddl(&away, &c, &[&j]).unwrap().rule, 8);
}

#[test]
fn rule_8_unknown_names_user_client_and_address() {
    let mut d = ddl(prod(), "CREATE TABLE x", "2026-11-06T12:00:00Z");
    d.row.user = "etl".into();
    d.row.http_user_agent = "clickhouse-connect/0.8.11 (lv:py/3.12.4)".into();
    d.row.address = "::ffff:10.0.8.3".into();
    let a = attribution::ddl(&d, &Context::default(), &[]).unwrap();
    assert_eq!(
        a.actor,
        Actor::Unknown {
            hint: "etl · clickhouse-connect/0.8.11 · 10.0.8.3".into()
        }
    );
}

#[test]
fn precedence_journal_says_agent_and_the_user_agent_says_nothing() {
    // The journal names an agent; Cloud's entry (same service, type, 10 s later) only says "api".
    let mut j = journal(
        "agent:claude-code",
        "cloud service scale",
        "2026-11-05T10:02:00Z",
        true,
    );
    j.session = Some(S1.into());
    let c = cloud(
        "service_update_autoscaling_replicas",
        ActorType::Api,
        Some("clickhousectl/0.5.0"),
        "2026-11-05T10:02:10Z",
    );
    let s = store_with(
        vec![SourceRecord::Journal(j), SourceRecord::Cloud(c)],
        ctx(),
    );
    let evs = s.query(&ActivityFilter::default());
    assert_eq!(evs.len(), 1, "one action");
    assert_eq!(
        evs[0].actor.class(),
        ActorClass::Agent,
        "the chctl actor is kept"
    );
    assert_eq!(evs[0].confidence, Confidence::Exact);
    assert_eq!(evs[0].sources.len(), 2);
}

#[test]
fn precedence_command_log_and_journal_for_one_invocation() {
    let r = command(
        "cloud service start S --org-id O --json",
        "2026-11-06T11:58:00Z",
    );
    // A journal entry claiming an agent for the same invocation: the command log wins.
    let mut j = journal(
        "agent:claude-code",
        "cloud service start",
        "2026-11-06T11:58:01Z",
        true,
    );
    j.invocation_id = Some(r.invocation_id.to_string());
    let s = store_with(
        vec![SourceRecord::Command(r), SourceRecord::Journal(j)],
        ctx(),
    );
    let evs = s.query(&ActivityFilter::default());
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].actor, Actor::You);
    assert!(evs[0].has(SourceKind::CommandLog) && evs[0].has(SourceKind::Journal));
}

// ---------------------------------------------------------------------------------------------
// Dedup.

#[test]
fn command_log_and_journal_merge_without_an_invocation_id_by_path_and_time() {
    let r = command(
        &format!("cloud service start {PROD} --org-id {ORG} --json"),
        "2026-11-06T11:58:00Z",
    );
    let j = journal(
        "app:workbench",
        "cloud service start",
        "2026-11-06T11:58:00.500Z",
        true,
    );
    let s = store_with(
        vec![SourceRecord::Command(r), SourceRecord::Journal(j)],
        ctx(),
    );
    assert_eq!(s.query(&ActivityFilter::default()).len(), 1);
    assert_eq!(s.events()[0].sources.len(), 2);
}

#[test]
fn chctl_start_and_cloud_service_start_merge_within_120_s_not_at_121() {
    let at = "2026-11-06T11:58:00Z";
    let r = command(
        &format!("cloud service start {PROD} --org-id {ORG} --json"),
        at,
    );
    let near = cloud(
        "service_start",
        ActorType::Api,
        Some("clickhousectl/0.5.0"),
        "2026-11-06T12:00:00Z",
    );
    let s = store_with(
        vec![SourceRecord::Command(r.clone()), SourceRecord::Cloud(near)],
        ctx(),
    );
    let evs = s.query(&ActivityFilter::default());
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].sources.len(), 2);
    assert_eq!(evs[0].actor, Actor::You);
    let far = cloud(
        "service_start",
        ActorType::Api,
        None,
        "2026-11-06T12:00:01Z",
    );
    let s = store_with(
        vec![SourceRecord::Command(r.clone()), SourceRecord::Cloud(far)],
        ctx(),
    );
    assert_eq!(s.query(&ActivityFilter::default()).len(), 2);
    // A different type never merges.
    let other = cloud("service_stop", ActorType::Api, None, "2026-11-06T11:58:30Z");
    let s = store_with(
        vec![SourceRecord::Command(r), SourceRecord::Cloud(other)],
        ctx(),
    );
    assert_eq!(s.query(&ActivityFilter::default()).len(), 2);
}

#[test]
fn the_same_ddl_from_three_replicas_is_one_event() {
    let d = ddl(
        prod(),
        "CREATE TABLE a.b ON CLUSTER default (x UInt8) ENGINE = MergeTree ORDER BY x",
        "2026-11-06T12:00:00Z",
    );
    let mut s = ActivityStore::default();
    for host in ["r1", "r2", "r3"] {
        let mut copy = d.clone();
        copy.row.extra.insert("replica".into(), host.into());
        s.ingest(SourceBatch {
            records: vec![SourceRecord::Ddl(copy)],
            ..SourceBatch::default()
        });
    }
    assert_eq!(s.query(&ActivityFilter::default()).len(), 1);
    // The same row read again changes nothing.
    let rev = s.revision();
    let out = s.ingest(SourceBatch {
        records: vec![SourceRecord::Ddl({
            let mut c = d.clone();
            c.row.extra.insert("replica".into(), "r3".into());
            c
        })],
        ..SourceBatch::default()
    });
    assert!(out.new.is_empty() && out.merged.is_empty());
    assert_eq!(s.revision(), rev);
}

#[test]
fn ddl_under_a_local_client_run_is_a_child_of_its_event_in_any_arrival_order() {
    let c = ctx();
    let mut j = journal(
        "agent:claude-code",
        "local client",
        "2026-11-06T12:04:14Z",
        false,
    );
    j.duration_ms = Some(4000);
    j.session = Some(S1.into());
    j.targets = vec![sources::journal::JournalTarget {
        kind: "local_clickhouse".into(),
        name: Some("default".into()),
        project: Some("/fixture/acme".into()),
        ..Default::default()
    }];
    let mut d = ddl(
        local(),
        "CREATE TABLE analytics.events_hourly (h DateTime) ENGINE = Memory",
        "2026-11-06T12:04:12Z",
    );
    d.row.interface = Some(1);
    d.row.client_hostname = "dev-laptop".into();
    d.row.os_user = "dev".into();
    for order in [
        vec![
            SourceRecord::Journal(j.clone()),
            SourceRecord::Ddl(d.clone()),
        ],
        vec![
            SourceRecord::Ddl(d.clone()),
            SourceRecord::Journal(j.clone()),
        ],
    ] {
        let mut s = ActivityStore::default();
        s.set_context(c.clone());
        for r in order {
            s.ingest(SourceBatch {
                records: vec![r],
                ..SourceBatch::default()
            });
        }
        let top = s.query(&ActivityFilter::default());
        assert_eq!(top.len(), 1, "one linked event");
        let p = top[0];
        assert_eq!(p.children.len(), 1);
        assert_eq!(p.confidence, Confidence::Inferred);
        assert_eq!(p.summary, "created analytics.events_hourly");
        let child = s.get(&p.children[0]).unwrap();
        assert_eq!(child.parent.as_deref(), Some(p.id.as_str()));
        assert!(child.sql().unwrap().contains("events_hourly"));
    }
    // A non-mutating journal read with nothing under it is not an event.
    let s = store_with(vec![SourceRecord::Journal(j)], c);
    assert!(s.query(&ActivityFilter::default()).is_empty());
}

#[test]
fn reads_never_become_events_and_ingest_reports_new_and_merged() {
    let mut read = command("cloud service list --json", "2026-11-06T12:00:00Z");
    read.mutating = false;
    let mut s = ActivityStore::default();
    let out = s.ingest(sources::command_log::batch(&[read], 0));
    assert!(out.new.is_empty());
    let r = command(
        &format!("cloud service start {PROD} --org-id {ORG} --json"),
        "2026-11-06T11:58:00Z",
    );
    let out = s.ingest(sources::command_log::batch(std::slice::from_ref(&r), 0));
    assert_eq!(out.new.len(), 1);
    let rx = s.subscribe();
    let out = s.ingest(SourceBatch {
        records: vec![SourceRecord::Cloud(cloud(
            "service_start",
            ActorType::Api,
            None,
            "2026-11-06T11:58:40Z",
        ))],
        ..SourceBatch::default()
    });
    assert_eq!(out.merged, [format!("cmd:{}", r.invocation_id)]);
    assert!(rx.has_changed().unwrap());
    assert_eq!(*rx.borrow(), s.revision());
}

#[test]
fn the_store_keeps_at_most_its_capacity_newest_first() {
    let mut s = ActivityStore::new(3);
    let rows: Vec<SourceRecord> = (0..5)
        .map(|i| {
            SourceRecord::Ddl(ddl(
                local(),
                &format!("CREATE TABLE t{i} (x UInt8)"),
                &format!("2026-11-06T12:00:0{i}Z"),
            ))
        })
        .collect();
    s.ingest(SourceBatch {
        records: rows,
        ..SourceBatch::default()
    });
    let evs = s.query(&ActivityFilter::default());
    assert_eq!(evs.len(), 3);
    assert!(evs[0].summary.contains("t4") && evs[2].summary.contains("t2"));
}

// ---------------------------------------------------------------------------------------------
// The scheduler.

#[test]
fn no_poll_ever_targets_an_idle_or_stopped_cloud_service() {
    let staging = TargetId::CloudService {
        org: ORG.into(),
        id: STAGING.into(),
    };
    let cloud_loc = || Location::Cloud {
        provider: "aws".into(),
        region: "us-east-1".into(),
    };
    let views = vec![
        TargetView {
            id: prod(),
            kind: Engine::ClickHouse,
            status: Status::Running,
            location: cloud_loc(),
            is_prod: false,
        },
        TargetView {
            id: staging.clone(),
            kind: Engine::ClickHouse,
            status: Status::Idle,
            location: cloud_loc(),
            is_prod: false,
        },
        TargetView {
            id: TargetId::CloudService {
                org: ORG.into(),
                id: "stopped".into(),
            },
            kind: Engine::ClickHouse,
            status: Status::Stopped,
            location: cloud_loc(),
            is_prod: false,
        },
        TargetView {
            id: TargetId::CloudPostgres {
                org: ORG.into(),
                id: "pg".into(),
            },
            kind: Engine::Postgres,
            status: Status::Running,
            location: cloud_loc(),
            is_prod: false,
        },
    ];
    // A stand-in transport that counts every call per target.
    let calls: std::collections::HashMap<String, AtomicUsize> = views
        .iter()
        .map(|v| (v.id.key(), AtomicUsize::new(0)))
        .collect();
    let transport = |t: &TargetId| {
        calls[&t.key()].fetch_add(1, Ordering::SeqCst);
    };
    let mut p = Poller::default();
    let mut now = t("2026-11-06T12:00:00Z");
    for _ in 0..100 {
        for (target, _since) in p.due_ddl(now, &views) {
            transport(&target);
            p.landed_ddl(&target, now, Ok(None));
        }
        now += 16 * SECOND;
    }
    assert_eq!(
        calls[&staging.key()].load(Ordering::SeqCst),
        0,
        "idle: never"
    );
    assert_eq!(
        calls[&views[2].id.key()].load(Ordering::SeqCst),
        0,
        "stopped: never"
    );
    assert_eq!(
        calls[&views[3].id.key()].load(Ordering::SeqCst),
        0,
        "Postgres: never"
    );
    assert_eq!(calls[&prod().key()].load(Ordering::SeqCst), 100);
}

#[test]
fn prod_targets_are_never_background_polled_for_ddl() {
    let prod_cloud = prod();
    let prod_local = TargetId::LocalClickHouse {
        project: PathBuf::from("/fixture/prod-local"),
        name: "default".into(),
    };
    let prod_remote = TargetId::Remote { id: Uuid::new_v4() };
    let dev_local = local();
    let staging_cloud = TargetId::CloudService {
        org: ORG.into(),
        id: STAGING.into(),
    };
    let views = vec![
        TargetView {
            id: prod_cloud.clone(),
            kind: Engine::ClickHouse,
            status: Status::Running,
            location: Location::Cloud {
                provider: "aws".into(),
                region: "us-east-1".into(),
            },
            is_prod: true,
        },
        TargetView {
            id: prod_local.clone(),
            kind: Engine::ClickHouse,
            status: Status::Running,
            location: Location::Local {
                project: PathBuf::from("/fixture/prod-local"),
            },
            is_prod: true,
        },
        TargetView {
            id: prod_remote.clone(),
            kind: Engine::ClickHouse,
            status: Status::Running,
            location: Location::Remote {
                group: "prod".into(),
            },
            is_prod: true,
        },
        TargetView {
            id: dev_local.clone(),
            kind: Engine::ClickHouse,
            status: Status::Running,
            location: Location::Local {
                project: PathBuf::from("/fixture/acme"),
            },
            is_prod: false,
        },
        TargetView {
            id: staging_cloud.clone(),
            kind: Engine::ClickHouse,
            status: Status::Running,
            location: Location::Cloud {
                provider: "aws".into(),
                region: "us-east-1".into(),
            },
            is_prod: false,
        },
    ];
    for v in &views[..3] {
        assert!(
            !v.eligible_for_background_ddl(),
            "prod target must never be eligible: {:?}",
            v.id
        );
    }
    for v in &views[3..] {
        assert!(v.eligible_for_background_ddl(), "{:?}", v.id);
    }
    let mut p = Poller::default();
    let mut now = t("2026-11-06T12:00:00Z");
    for _ in 0..20 {
        let due = p.due_ddl(now, &views);
        let ids: Vec<TargetId> = due.iter().map(|(id, _)| id.clone()).collect();
        assert!(
            !ids.contains(&prod_cloud),
            "prod Cloud must never be polled"
        );
        assert!(
            !ids.contains(&prod_local),
            "prod Local must never be polled"
        );
        assert!(
            !ids.contains(&prod_remote),
            "prod Remote must never be polled"
        );
        assert_eq!(ids, vec![dev_local.clone(), staging_cloud.clone()]);
        for (target, _) in due {
            p.landed_ddl(&target, now, Ok(None));
        }
        now += 16 * SECOND;
    }
}

#[test]
fn failures_back_off_and_exit_4_holds_cloud_until_auth_changes() {
    let mut p = Poller::default();
    let now = t("2026-11-06T12:00:00Z");
    let orgs = vec![ORG.to_owned()];
    let due = p.due_cloud(now, &orgs, true);
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].1, now - 7 * DAY, "the first read goes back 7 days");
    assert!(p.due_cloud(now, &orgs, true).is_empty(), "busy");
    p.landed_cloud(ORG, now, Err(true));
    // Held: not even after the backoff.
    assert!(p.due_cloud(now + 3600 * SECOND, &orgs, true).is_empty());
    p.auth_changed();
    assert_eq!(p.due_cloud(now + SECOND, &orgs, true).len(), 1);
    p.landed_cloud(ORG, now + SECOND, Ok(Some(now)));
    assert!(p.due_cloud(now + 30 * SECOND, &orgs, true).is_empty());
    assert!(
        p.due_cloud(now + 62 * SECOND, &orgs, false).is_empty(),
        "hidden window"
    );
    let due = p.due_cloud(now + 62 * SECOND, &orgs, true);
    assert_eq!(due[0].1, now, "from the watermark");
    // A DDL failure backs off to 5 min.
    let views = vec![TargetView {
        id: local(),
        kind: Engine::ClickHouse,
        status: Status::Running,
        location: Location::Local {
            project: PathBuf::from("/fixture/acme"),
        },
        is_prod: false,
    }];
    assert_eq!(p.due_ddl(now, &views).len(), 1);
    p.landed_ddl(&local(), now, Err(()));
    assert!(p.due_ddl(now + 299 * SECOND, &views).is_empty());
    assert_eq!(p.due_ddl(now + 300 * SECOND, &views).len(), 1);
}
