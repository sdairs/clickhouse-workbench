//! Reading the four sources into the store (WB-046 "Sources"), on the schedule
//! `wb_core::activity::Poller` keeps:
//!
//! - the command log: every mutating record, whenever its generation moves;
//! - the journal: [`journal_tail`] from the last offset every 10 s (a small local read, inline);
//! - Cloud activity: `cloud activity list` per org through WB-016's [`Backend`] (never
//!   `AuthAware`: an exit 4 here holds the org and never reaches the auth flow);
//! - DDL: the `query_log` read on a worker through the query feature's resolver, sent only when
//!   the route is `HttpDirect` (a Query API route is reported, not used), and only for targets
//!   the poller lets through (running ClickHouse; never an idle Cloud service).
//!
//! Statements are passed through WB-048's `redact_sql` and the value redactor before they are
//! stored, so the timeline never shows what the editor would hide.

use std::collections::BTreeMap;

use wb_chctl::CommandRecord;

use wb_core::activity::poller::TargetView;
use wb_core::activity::sources::{
    cloud as cloud_src, command_log, journal as journal_src, query_log,
};
use wb_core::activity::{HealthState, QueryLogRow, SourceBatch, SourceRecord, Ts, journal_tail};
use wb_core::secrets::Redactor;
use wb_core::{Engine, Status, TargetId};
use wb_query::transport::{QueryRequest, Route, collect};

use super::{CloudCall, DdlMsg, context};
use crate::features::cloud_auth::status::backend;
use crate::state::AppState;

/// Fills in this machine once a real window runs: the time zone, host name, user and journal.
fn init_machine(s: &mut AppState) {
    if s.activity.journal_path.is_some()
        || rune::is_headless()
        || s.services.runtime_handle().is_none()
    {
        return;
    }
    s.activity.offset_secs = super::local_offset_secs();
    s.activity.host_name = sysinfo::System::host_name();
    s.activity.os_user = std::env::var("USER").ok().filter(|u| !u.is_empty());
    if let Some(home) = std::env::var_os("HOME") {
        s.activity.journal_path = Some(journal_src::default_path(std::path::Path::new(&home)));
    }
}

/// Re-reads attribution's context when sessions, history or the inventory moved.
pub fn sync_context(s: &mut AppState) -> bool {
    init_machine(s);
    let seen = (
        s.agents.registry.generation(),
        s.history.version,
        s.inventory.store.generation(),
    );
    if seen == s.activity.seen {
        return false;
    }
    s.activity.seen = seen;
    let ctx = context(s);
    s.activity.store.set_context(ctx)
}

/// A job still running: its commands aren't logged yet (FU-17).
#[derive(Clone, Debug, PartialEq)]
pub struct RunningJob {
    pub id: u64,
    /// `TargetId::key()`, when the job has a target.
    pub target: Option<String>,
    /// Every invocation it has issued, as `command_log::command_text` writes it.
    pub commands: Vec<String>,
}

/// The jobs still running, by id.
pub fn running_jobs(s: &AppState) -> Vec<RunningJob> {
    s.jobs
        .runner
        .jobs()
        .filter(|j| !j.state.is_finished())
        .map(|j| RunningJob {
            id: j.id.0,
            target: j.spec.target.clone(),
            commands: j.commands.clone(),
        })
        .collect()
}

/// What the landed log depends on among running jobs: their ids, so one ending in the same
/// poll as another starting still re-lands.
pub fn running_key(running: &[RunningJob]) -> Vec<u64> {
    running.iter().map(|j| j.id).collect()
}

/// The log ids of running jobs' own records (FU-17): a start whose command has returned but
/// whose server isn't up yet isn't "started dev" until the job ends. Per job and issued
/// command, only the newest record on the job's target with that command is held, so the
/// target's earlier history (yesterday's stop, an earlier start) stays listed. Ids and the
/// clock can't link them: the log numbers records itself and scenes pin record times.
pub fn held_ids(records: &[CommandRecord], running: &[RunningJob]) -> Vec<u64> {
    let mut held = Vec::new();
    for j in running {
        let Some(target) = &j.target else { continue };
        for cmd in &j.commands {
            if let Some(r) = records.iter().rev().find(|r| {
                r.target.as_ref() == Some(target) && wb_core::command_log::command_text(r) == *cmd
            }) {
                held.push(r.id);
            }
        }
    }
    held
}

/// `records` without the running jobs' own ([`held_ids`]).
pub fn unheld(records: Vec<CommandRecord>, running: &[RunningJob]) -> Vec<CommandRecord> {
    let held = held_ids(&records, running);
    records
        .into_iter()
        .filter(|r| !held.contains(&r.id))
        .collect()
}

/// The command log's mutating records, when it or the running jobs moved. A record is landed
/// once its command and its job have ended.
pub fn land_commands(s: &mut AppState, ts: Ts) -> bool {
    let running = running_jobs(s);
    let g = (s.commandlog.log.generation(), running_key(&running));
    if s.activity.seen_log.as_ref() == Some(&g) {
        return false;
    }
    s.activity.seen_log = Some(g);
    let records = unheld(s.commandlog.log.records(), &running);
    let rev = s.activity.store.revision();
    s.activity.store.ingest(command_log::batch(&records, ts));
    rev != s.activity.store.revision()
}

/// The journal, when due.
pub fn journal(s: &mut AppState, ts: Ts) -> bool {
    if !s.activity.poller.due_journal(ts) {
        return false;
    }
    let read = match s.activity.journal_path.clone() {
        None => Err(std::io::Error::from(std::io::ErrorKind::NotFound)),
        Some(p) => journal_tail(&p, s.activity.journal_offset),
    };
    s.activity.poller.landed_journal(ts);
    let (records, status) = match read {
        Ok((entries, offset)) => {
            s.activity.journal_offset = offset;
            (
                entries.into_iter().map(SourceRecord::Journal).collect(),
                Ok(()),
            )
        }
        Err(e) => (Vec::new(), Err(e)),
    };
    let rev = s.activity.store.revision();
    s.activity.store.ingest(SourceBatch {
        records,
        health: Some(journal_src::health(&status, ts)),
        replace: None,
    });
    rev != s.activity.store.revision()
}

/// The orgs' Cloud activity, when due and signed in.
pub fn cloud(s: &mut AppState, ts: Ts) -> bool {
    if !s.cloud_auth.signed_in() || s.cloud_auth.hold {
        return false;
    }
    // The active organization only, and nothing while Cloud is dormant (FU-21).
    let orgs: Vec<String> = s
        .inventory
        .active_org()
        .map(str::to_owned)
        .into_iter()
        .collect();
    let visible = !s.inventory.scheduler.background_paused();
    let due = s.activity.poller.due_cloud(ts, &orgs, visible);
    if due.is_empty() {
        return false;
    }
    let Some(b) = backend(s) else {
        for (org, _) in &due {
            s.activity.poller.landed_cloud(org, ts, Err(false));
        }
        return false;
    };
    let cwd = s.inventory.cloud_cwd.clone();
    let mut changed = false;
    for (org, since) in due {
        let inv = cloud_src::list_invocation(&org, since, ts, cwd.as_deref());
        if s.activity.store.health_of(&cloud_src::name(&org)).is_none() {
            changed |= s
                .activity
                .store
                .set_health(wb_core::activity::SourceHealth {
                    name: cloud_src::name(&org),
                    kind: wb_core::activity::SourceKind::Cloud,
                    label: format!("Cloud activity · {}", org_name(s, &org)),
                    state: HealthState::Loading,
                    last_fetched: None,
                });
        }
        s.activity.cloud_calls.push(CloudCall {
            org,
            since,
            call: b.run(inv),
        });
    }
    changed
}

fn org_name(s: &AppState, org: &str) -> String {
    s.inventory
        .orgs
        .iter()
        .find(|o| o.id == org)
        .map_or_else(|| wb_core::activity::short_id(org), |o| o.name.clone())
}

/// Cloud reads that answered.
pub fn land_cloud(s: &mut AppState, ts: Ts) -> bool {
    let mut changed = false;
    let mut calls = std::mem::take(&mut s.activity.cloud_calls);
    calls.retain_mut(|c| {
        let Some(result) = c.call.take() else {
            return true;
        };
        let result = result.map_err(|e| cloud_src::error(&e)).and_then(|out| {
            cloud_src::records(&c.org, &out.stdout, c.since).map_err(|e| cloud_src::error(&e))
        });
        let newest = result
            .as_ref()
            .ok()
            .and_then(|r| r.iter().map(SourceRecord::at).max());
        let auth = result.as_ref().err().map(|e| e.auth);
        match auth {
            None => s.activity.poller.landed_cloud(&c.org, ts, Ok(newest)),
            Some(a) => s.activity.poller.landed_cloud(&c.org, ts, Err(a)),
        }
        let name = org_name(s, &c.org);
        s.activity
            .store
            .ingest(cloud_src::batch(&c.org, &name, result, ts));
        changed = true;
        false
    });
    s.activity.cloud_calls.extend(calls);
    changed
}

/// Releases Cloud orgs held by an exit 4 once the credentials change: a known state that differs
/// from the last known one (the first check landing is not a change).
pub fn auth_watch(s: &mut AppState) -> bool {
    use crate::features::cloud_auth::state::Check;
    let now = s.cloud_auth.check.clone();
    if !matches!(now, Check::Known(_)) || s.activity.seen_auth.as_ref() == Some(&now) {
        return false;
    }
    let had = s.activity.seen_auth.replace(now).is_some();
    if had {
        s.activity.poller.auth_changed();
    }
    false
}

/// Where DDL workers run.
fn handle(s: &AppState) -> Option<tokio::runtime::Handle> {
    s.activity
        .exec
        .clone()
        .or_else(|| s.services.runtime_handle())
}

/// Why a ClickHouse target isn't read now.
fn skip_reason(st: Status) -> Option<&'static str> {
    match st {
        Status::Running => None,
        Status::Idle => Some("idle: not read (a query would wake it)"),
        Status::Stopped => Some("stopped"),
        Status::Starting | Status::Awaking | Status::Provisioning => Some("starting"),
        Status::Stopping => Some("stopping"),
        Status::Unreachable => Some("unreachable"),
        Status::Degraded | Status::Failed => Some("not running"),
        Status::Unknown => Some("status unknown"),
    }
}

/// DDL reads that are due.
pub fn ddl(s: &mut AppState, ts: Ts) -> bool {
    let views: Vec<TargetView> = s
        .inventory
        .store
        .iter()
        .filter(|t| t.kind == Engine::ClickHouse)
        .map(|t| TargetView {
            id: t.id.clone(),
            kind: t.kind,
            status: t.status,
            location: t.location.clone(),
            is_prod: t.env.as_ref().is_some_and(wb_core::EnvTag::is_prod),
        })
        .collect();
    let mut changed = false;
    // Chips for targets not read now (kept once written: a later read replaces them).
    for v in &views {
        if let Some(why) = skip_reason(v.status) {
            let name = super::target_name(s, &v.id);
            changed |= s.activity.store.set_health(query_log::skipped(
                &v.id,
                &name,
                HealthState::Skipped(why.to_owned()),
            ));
        }
    }
    let Some(rt) = handle(s) else {
        return changed;
    };
    let due = s.activity.poller.due_ddl(ts, &views);
    let include_failed = s.activity.filter.include_failed;
    for (id, since) in due {
        let Some(target) = s.inventory.store.get(&id).cloned() else {
            continue;
        };
        let resolver = s.query.resolver.clone();
        let tx = s.activity.tx.clone();
        let wake = crate::services::wake(&s.services);
        let cloud = matches!(id, TargetId::CloudService { .. });
        let name = target.display_name.clone();
        rt.spawn(async move {
            let msg = match resolver(&target) {
                Err(e) => DdlMsg {
                    target: id,
                    result: Err((
                        "unreachable".to_owned(),
                        format!("DDL history unavailable on {name}: {e}"),
                    )),
                    skipped: None,
                },
                Ok(r) if r.route != Route::Http || r.wakes => DdlMsg {
                    target: id,
                    result: Ok(Vec::new()),
                    skipped: Some(
                        "needs a direct connection (the Query API is never used for history)"
                            .to_owned(),
                    ),
                },
                Ok(r) => {
                    let caps = r.transport.capabilities();
                    let mut q = QueryRequest::internal(
                        query_log::ddl_sql(cloud, since, include_failed),
                        BTreeMap::new(),
                    )
                    .tag(query_log::TAG);
                    q.max_rows = query_log::LIMIT;
                    if caps.settings {
                        q.settings
                            .insert("log_comment".to_owned(), "chwb:activity".to_owned());
                    }
                    let result = match collect(r.transport.as_ref(), q).await {
                        Ok(rs) => crate::features::lineage::source::decode::<QueryLogRow>(&rs)
                            .map_err(|e| ("decode".to_owned(), e.message().to_owned())),
                        Err(e) => Err(query_failure(&name, &e)),
                    };
                    DdlMsg {
                        target: id,
                        result,
                        skipped: None,
                    }
                }
            };
            let _ = tx.send(msg);
            wake();
        });
        changed = true;
    }
    changed
}

/// A failed read as the chip says it.
pub fn query_failure(name: &str, e: &wb_query::error::QueryError) -> (String, String) {
    use wb_query::error::QueryError;
    match e {
        QueryError::Server(se) => query_log::failure(name, Some(se.code), &se.message),
        other => query_log::failure(name, None, &other.to_string()),
    }
}

/// A row as the store keeps it: the statement redacted.
pub fn redact_row(mut r: QueryLogRow) -> QueryLogRow {
    let sql = wb_bridge::policy::redact_sql(&r.query);
    r.query = Redactor::global().redact(&sql).into_owned();
    r.exception = Redactor::global().redact(&r.exception).into_owned();
    r
}

/// DDL reads that landed.
pub fn land_ddl(s: &mut AppState, ts: Ts) -> bool {
    let mut changed = false;
    while let Ok(m) = s.activity.rx.try_recv() {
        changed = true;
        let name = super::target_name(s, &m.target);
        if let Some(why) = m.skipped {
            s.activity.poller.skipped_ddl(&m.target, ts);
            s.activity.store.set_health(query_log::skipped(
                &m.target,
                &name,
                HealthState::NotAvailable(why),
            ));
            continue;
        }
        let result = m
            .result
            .map(|rows| rows.into_iter().map(redact_row).collect::<Vec<_>>());
        let newest = result
            .as_ref()
            .ok()
            .and_then(|rows| rows.iter().map(QueryLogRow::at).max());
        s.activity.poller.landed_ddl(
            &m.target,
            ts,
            result.as_ref().map(|_| newest).map_err(|_| ()),
        );
        s.activity
            .store
            .ingest(query_log::batch(&m.target, &name, result, ts));
    }
    changed
}

/// The inspector's "Refresh record": `cloud activity get` for a Cloud event's record.
pub fn refresh_record(s: &mut AppState, event: &str) {
    let Some(rec) = s.activity.store.get(event).and_then(|e| {
        e.sources.iter().find_map(|r| match r {
            SourceRecord::Cloud(c) => Some(c.clone()),
            _ => None,
        })
    }) else {
        return;
    };
    let (Some(id), Some(b)) = (rec.activity.id.clone(), backend(s)) else {
        return;
    };
    let cwd = s.inventory.cloud_cwd.clone();
    let call = b.run(cloud_src::get_invocation(&rec.org, &id, cwd.as_deref()));
    s.activity.refresh_call = Some((event.to_owned(), rec.org, call));
}

/// The refreshed record, when it answered (a failure leaves the record as it was).
pub fn land_refresh(s: &mut AppState) -> bool {
    let Some((_, org, call)) = s.activity.refresh_call.as_mut() else {
        return false;
    };
    let Some(result) = call.take() else {
        return false;
    };
    let org = org.clone();
    s.activity.refresh_call = None;
    if let Ok(out) = result
        && let Ok(a) = wb_chctl::decode::<wb_chctl::models::activity::Activity>(&out.stdout)
        && a.id.is_some()
    {
        s.activity.store.ingest(SourceBatch {
            records: vec![SourceRecord::Cloud(wb_core::activity::CloudActivity {
                org,
                activity: a,
            })],
            ..SourceBatch::default()
        });
    }
    true
}

/// Primes the DDL source of `target` with `rows` (scenes, tests: a fixture query transport).
pub fn prime_ddl(s: &mut AppState, target: &TargetId, rows: Vec<QueryLogRow>, ts: Ts) {
    let name = super::target_name(s, target);
    let rows: Vec<QueryLogRow> = rows.into_iter().map(redact_row).collect();
    let newest = rows.iter().map(QueryLogRow::at).max();
    s.activity.poller.landed_ddl(target, ts, Ok(newest));
    s.activity
        .store
        .ingest(query_log::batch(target, &name, Ok(rows), ts));
}
