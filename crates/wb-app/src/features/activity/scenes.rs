//! The Activity scenes (WB-046), project `/fixture/acme`, the wall clock fixed at
//! 2026-11-06 13:00 UTC and times shown in UTC. Scenes can't await, so every source is landed
//! synchronously: the command log from `fixtures/activity/commands.jsonl`, the journal read from
//! `fixtures/activity/journal.jsonl` through `journal_tail`, Cloud activity from the scenario's
//! `cloud activity list` rule through the fake, and DDL primed from
//! `fixtures/query/query-log-ddl.json` (a fixture query transport: headless has no worker).
//!
//! - `activity-populated`: three days, every actor kind, a command merged with its journal line
//!   and Cloud entry, and an agent's `local client` run with its DDL as a child (inferred).
//! - `activity-filtered-agent`: the Agent chip on.
//! - `activity-empty`, `activity-loading`.
//! - `activity-sources-degraded`: the journal missing (CHG-02), Cloud refused (exit 4), `prod-eu`
//!   without `query_log` access (497).
//! - `activity-inspector-ddl`: the agent's `CREATE TABLE`, linked under its `local client` run.
//! - `activity-inspector-cloud`: `cloud service start` with its journal line and Cloud entry.
//! - `activity-service-page`: `prod-eu`'s Service page on its Activity tab.
//! - `fleet-recent-activity`: the Fleet's strip from the same store.

use std::path::PathBuf;
use std::time::SystemTime;

use uuid::Uuid;
use wb_chctl::{CommandRecord, CommandSink};
use wb_core::TargetId;
use wb_core::activity::sources::{cloud as cloud_src, query_log};
use wb_core::activity::{
    ActorClass, HealthState, QueryLogRow, SourceHealth, SourceKind, Ts, parse_time, system_of,
};
use wb_core::agents::AgentSessionInfo;

use super::{fetch, open, select};
use crate::state::AppState;

pub const PROJECT: &str = "/fixture/acme";
pub const ORG: &str = "00000000-0000-4000-8000-000000000001";
pub const PROD_EU: &str = "00000000-0000-4000-8000-000000000011";
/// The scenes' wall clock.
pub const CLOCK: &str = "2026-11-06T13:00:00Z";
/// The dock sessions: Claude Code since the 4th (running), Codex for an hour on the 6th.
pub const CLAUDE: &str = "00000000-0000-4000-8000-00000000a5e1";
pub const CODEX: &str = "00000000-0000-4000-8000-00000000a5e2";
/// The agent's `local client` run (`journal.jsonl`).
pub const CLIENT_ENTRY: &str = "00000000-0000-4000-8000-00000000e001";
/// The SQL editor's own `ALTER` (rule 3).
pub const EDITOR_QUERY: &str = "00000000-0000-4000-8000-0000000dd102";
/// The workbench's `cloud service start` (merged with its journal line and Cloud entry).
pub const START_INVOCATION: &str = "00000000-0000-4000-8000-0000000c1005";

pub fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

pub fn clock() -> Ts {
    parse_time(CLOCK).unwrap_or(0)
}

pub fn prod_eu() -> TargetId {
    TargetId::CloudService {
        org: ORG.into(),
        id: PROD_EU.into(),
    }
}

pub fn local_default() -> TargetId {
    TargetId::LocalClickHouse {
        project: PROJECT.into(),
        name: "default".into(),
    }
}

/// The command log fixture's records.
pub fn command_records() -> Vec<CommandRecord> {
    std::fs::read_to_string(fixtures().join("activity/commands.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// The DDL fixture's rows for the target named `name` (`_target`).
pub fn ddl_rows(name: &str) -> Vec<QueryLogRow> {
    let rows: Vec<QueryLogRow> =
        std::fs::read_to_string(fixtures().join("query/query-log-ddl.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
    rows.into_iter()
        .filter(|r| r.extra.get("_target").and_then(|v| v.as_str()) == Some(name))
        .collect()
}

fn ts(s: &str) -> SystemTime {
    system_of(parse_time(s).unwrap_or(0))
}

fn session(id: &str, profile: &str, from: &str, to: Option<&str>) -> AgentSessionInfo {
    AgentSessionInfo {
        session: Uuid::parse_str(id).unwrap_or_default(),
        profile: profile.into(),
        actor: format!("agent:{profile}"),
        project: PROJECT.into(),
        pid: None,
        started: ts(from),
        ended: to.map(ts),
    }
}

/// `scenario` primed, the clock, this machine and the dock sessions set; nothing landed yet.
pub fn base(s: &mut AppState, scenario: &str) {
    if let Err(e) = crate::services::prime(s, scenario, PROJECT) {
        s.services.error = Some(format!("{scenario}: {e}"));
    }
    let a = &mut s.activity;
    a.clock = Some(system_of(clock()));
    a.offset_secs = 0;
    a.host_name = Some("dev-laptop".into());
    a.os_user = Some("dev".into());
    a.paused = true;
    a.journal_path = Some(fixtures().join("activity/missing-journal.jsonl"));
    s.agents
        .registry
        .upsert(session(CLAUDE, "claude-code", "2026-11-04T10:00:00Z", None));
    s.agents.registry.upsert(session(
        CODEX,
        "codex",
        "2026-11-06T10:00:00Z",
        Some("2026-11-06T11:00:00Z"),
    ));
    // The SQL editor ran this one over HttpDirect (WB-028's history would say so).
    s.activity.app_query_ids.insert(EDITOR_QUERY.to_owned());
    fetch::sync_context(s);
}

/// Lands the command log fixture.
pub fn commands(s: &mut AppState) {
    for r in command_records() {
        s.commandlog.log.record(&r);
    }
    fetch::land_commands(s, clock());
}

/// Reads the journal fixture through `journal_tail`.
pub fn journal(s: &mut AppState) {
    s.activity.journal_path = Some(fixtures().join("activity/journal.jsonl"));
    s.activity.journal_offset = 0;
    s.activity.poller.journal = Default::default();
    fetch::journal(s, clock());
}

/// The journal file missing (CHG-02 not built).
pub fn no_journal(s: &mut AppState) {
    s.activity.poller.journal = Default::default();
    fetch::journal(s, clock());
}

/// `cloud activity list` for the org, answered by the scenario's fake at once.
pub fn cloud(s: &mut AppState) {
    let since = clock() - i64::from(s.activity.poller.days) * wb_core::activity::DAY;
    let inv = cloud_src::list_invocation(ORG, since, clock(), s.inventory.cloud_cwd.as_deref());
    let Some(fake) = s.services.fake().cloned() else {
        return;
    };
    let result = fake
        .respond_now(&inv)
        .map_err(|e| cloud_src::error(&e))
        .and_then(|o| cloud_src::records(ORG, &o.stdout, since).map_err(|e| cloud_src::error(&e)));
    let auth = result.as_ref().err().map(|e| e.auth);
    s.activity.poller.landed_cloud(
        ORG,
        clock(),
        match auth {
            None => Ok(None),
            Some(a) => Err(a),
        },
    );
    s.activity
        .store
        .ingest(cloud_src::batch(ORG, "Acme Example", result, clock()));
}

/// DDL for `default` and `prod-eu` from the fixture.
pub fn ddl(s: &mut AppState) {
    fetch::prime_ddl(s, &local_default(), ddl_rows("default"), clock());
    fetch::prime_ddl(s, &prod_eu(), ddl_rows("prod-eu"), clock());
}

/// Every source landed, the Activity tab open.
pub fn populated_state(s: &mut AppState) {
    base(s, "activity.toml");
    open(s);
    commands(s);
    journal(s);
    cloud(s);
    ddl(s);
    super::timeline::derive(s);
}

pub fn populated(s: &mut AppState) {
    populated_state(s);
}

pub fn filtered_agent(s: &mut AppState) {
    populated_state(s);
    s.activity.filter.actors.insert(ActorClass::Agent);
    s.activity.version += 1;
    super::timeline::derive(s);
}

pub fn empty(s: &mut AppState) {
    base(s, "activity.toml");
    open(s);
    no_journal(s);
    s.activity.store.ingest(cloud_src::batch(
        ORG,
        "Acme Example",
        Ok(Vec::new()),
        clock(),
    ));
    fetch::prime_ddl(s, &local_default(), Vec::new(), clock());
    fetch::land_commands(s, clock());
    super::timeline::derive(s);
}

pub fn loading(s: &mut AppState) {
    base(s, "activity.toml");
    open(s);
    for (name, kind, label) in [
        (
            cloud_src::name(ORG),
            SourceKind::Cloud,
            "Cloud activity · Acme Example".to_owned(),
        ),
        (
            query_log::name(&local_default()),
            SourceKind::QueryLog,
            "DDL · default".to_owned(),
        ),
        (
            query_log::name(&prod_eu()),
            SourceKind::QueryLog,
            "DDL · prod-eu".to_owned(),
        ),
    ] {
        s.activity.store.set_health(SourceHealth {
            name,
            kind,
            label,
            state: HealthState::Loading,
            last_fetched: None,
        });
    }
    super::timeline::derive(s);
}

pub fn sources_degraded(s: &mut AppState) {
    base(s, "activity-degraded.toml");
    open(s);
    commands(s);
    no_journal(s);
    cloud(s);
    fetch::prime_ddl(s, &local_default(), ddl_rows("default"), clock());
    let (code, message) = query_log::failure("prod-eu", Some(query_log::ACCESS_DENIED), "");
    s.activity.poller.landed_ddl(&prod_eu(), clock(), Err(()));
    s.activity.store.ingest(query_log::batch(
        &prod_eu(),
        "prod-eu",
        Err((code, message)),
        clock(),
    ));
    super::timeline::derive(s);
}

/// The event whose primary record is the agent's `local client` run.
pub fn client_event() -> String {
    format!("journal:{CLIENT_ENTRY}")
}

pub fn inspector_ddl(s: &mut AppState) {
    populated_state(s);
    select(s, Some(client_event()));
}

pub fn inspector_cloud(s: &mut AppState) {
    populated_state(s);
    select(s, Some(format!("cmd:{START_INVOCATION}")));
}

pub fn service_page(s: &mut AppState) {
    populated_state(s);
    let tab = crate::features::cloud_services::page::open(s, &prod_eu());
    if let Some(p) = s.cloud_services.pages.get_mut(&tab) {
        p.tab = super::KIND;
    }
}

pub fn fleet_recent(s: &mut AppState) {
    populated_state(s);
    crate::features::fleet::open(s);
}
