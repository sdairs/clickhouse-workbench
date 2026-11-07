//! The Fleet's scenes, on `fixtures/scenarios/fleet-*.toml` (and WB-012's for the local-only
//! ones), `/fixture/acme` open where a project is, WB-021's `remotes.toml` on an in-memory store
//! with health set as probes would leave it, and the fixed wall clock 2026-11-06T12:30:00Z.
//! Nothing is probed and nothing mutating runs; the failed job runs on its own fake.
//!
//! `fleet-first-run` (nothing set up), `fleet-populated` (local, Cloud, two remote groups and the
//! command log's lifecycle records), `fleet-attention` (a failed service, an unreachable remote,
//! a failed job and prod-eu stopped), `fleet-signed-out` (local servers, Cloud signed out, no
//! remotes), `fleet-filtered-none`, `fleet-loading` (the first lists in flight) and `fleet-stale`
//! (the project's list failing after one good answer).

use std::sync::Arc;
use std::time::Duration;

use wb_chctl::fake::{Scenario, scenarios_dir};
use wb_chctl::{CommandRecord, CommandSink, FakeChctl, VecSink};
use wb_core::jobs::{InvocationSpec, StepSpec};
use wb_core::persist::{FileKind, MemoryStore};
use wb_core::remotes::{HealthState, ProbeFailure};
use wb_core::secrets::CachedSecrets;
use wb_core::{EnvTag, InlineDriver, JobSpec, TargetId};

use crate::features::remotes::scenes::{FIXTURE, SHARD_A, SHARD_B, clock};
use crate::state::AppState;

pub const PROJECT: &str = "/fixture/acme";
/// The Cloud org of every fleet scenario.
pub const ORG: &str = "00000000-0000-4000-8000-000000000001";
/// `prod-eu`.
pub const PROD_EU: &str = "00000000-0000-4000-8000-000000000005";
/// The command log's lifecycle records (`fixtures/fleet/activity.jsonl`).
pub const ACTIVITY: &str = include_str!("../../../../../fixtures/fleet/activity.jsonl");

pub fn prod_eu() -> TargetId {
    TargetId::CloudService {
        org: ORG.into(),
        id: PROD_EU.into(),
    }
}

/// The records of [`ACTIVITY`].
pub fn activity_records() -> Vec<CommandRecord> {
    ACTIVITY
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

fn fail(s: &mut AppState, e: impl ToString) {
    s.services.error = Some(e.to_string());
}

/// `scenario` with `/fixture/acme` open, landed at time 0.
fn on(s: &mut AppState, scenario: &str) {
    if let Err(e) = crate::services::prime(s, &format!("{scenario}.toml"), PROJECT) {
        fail(s, e);
    }
}

/// The fixed clock, in-memory env tags and keychain, and `remotes` as `remotes.toml`.
fn remotes(s: &mut AppState, file: &str) {
    s.remotes.clock = Some(clock());
    s.env_tags.use_store(None);
    s.remotes.secrets = Some(Arc::new(CachedSecrets::new(Arc::new(
        wb_core::secrets::MemoryStore::new(),
    ))));
    let store = Arc::new(MemoryStore::with(FileKind::Remotes, file.as_bytes()));
    if let Some(e) = s.remotes.use_store(store) {
        fail(s, e);
    }
}

/// The fixture remotes as WB-021's scenes leave them: `ch-shard-a` up 3 d (tagged prod),
/// `ch-shard-b` unreachable for 3 minutes, `warehouse` not probed yet.
fn remote_health(s: &mut AppState) {
    let now = clock();
    let p = &mut s.remotes.probes;
    let up = HealthState::Ok {
        version: "24.12.3.47".into(),
        uptime: Duration::from_secs(273_000),
        at: now - Duration::from_secs(12),
    };
    p.set_health(SHARD_A, up, now - Duration::from_secs(12));
    let down = HealthState::Failing {
        class: ProbeFailure::Tls,
        message: "invalid peer certificate: UnknownIssuer".into(),
        consecutive: 4,
        last_seen: Some(now - Duration::from_secs(185)),
        version: Some("24.12.3.47".into()),
    };
    p.set_health(SHARD_B, down, now - Duration::from_secs(20));
    s.env_tags
        .tags
        .set(&TargetId::Remote { id: SHARD_A }, EnvTag::Prod);
}

/// The lifecycle records, as the command log would hold them.
fn fill_log(s: &mut AppState) {
    for r in activity_records() {
        s.commandlog.log.record(&r);
    }
}

/// A failed `local clickhouse start dev` (exit 1, `startup_exit`), ended a minute before 0.
fn failed_job(s: &mut AppState) {
    let sc = match Scenario::load(&scenarios_dir().join("jobs.toml")) {
        Ok(sc) => sc,
        Err(e) => return fail(s, e),
    };
    let mut d = InlineDriver::new(Arc::new(FakeChctl::new(sc, VecSink::new())));
    let target = TargetId::LocalClickHouse {
        project: PROJECT.into(),
        name: "dev".into(),
    };
    s.jobs.runner.start(JobSpec {
        title: "Start dev".into(),
        target: Some(target.key()),
        steps: vec![StepSpec::Run {
            label: "Start the server".into(),
            inv: InvocationSpec::mutating(["local", "clickhouse", "start", "dev", "--json"])
                .cwd(Some(PROJECT.into())),
        }],
    });
    crate::features::jobs::step(s, -64.0, &mut d);
    s.toasts = Default::default();
}

pub fn first_run(s: &mut AppState) {
    match Scenario::load(&scenarios_dir().join("fleet-first-run.toml")) {
        Ok(sc) => {
            let fake = FakeChctl::new(sc, crate::services::sink(s));
            crate::services::start_inline(s, Arc::new(fake));
            s.inventory.cloud_cwd = crate::features::cloud_auth::cloud_cwd(s);
            crate::services::tick_now(s, 0.0);
        }
        Err(e) => fail(s, e),
    }
    remotes(s, "version = 1\n");
}

pub fn populated(s: &mut AppState) {
    on(s, "fleet-mixed");
    remotes(s, FIXTURE);
    remote_health(s);
    s.env_tags.tags.set(&prod_eu(), EnvTag::Prod);
    fill_log(s);
}

pub fn attention(s: &mut AppState) {
    on(s, "fleet-attention");
    remotes(s, FIXTURE);
    remote_health(s);
    s.env_tags.tags.set(&prod_eu(), EnvTag::Prod);
    failed_job(s);
    fill_log(s);
}

pub fn signed_out(s: &mut AppState) {
    on(s, "local-servers-mixed");
    remotes(s, "version = 1\n");
}

pub fn filtered_none(s: &mut AppState) {
    populated(s);
    s.fleet.search.replace_text("no-such-target");
    s.fleet.filters.search = "no-such-target".into();
}

/// The first lists are in flight (taken from the scheduler and never answered).
pub fn loading(s: &mut AppState) {
    match Scenario::load(&scenarios_dir().join("fleet-mixed.toml")) {
        Ok(sc) => {
            let fake = FakeChctl::new(sc, crate::services::sink(s));
            crate::services::start_inline(s, Arc::new(fake));
        }
        Err(e) => return fail(s, e),
    }
    crate::features::projects::fixture(s, PROJECT);
    remotes(s, FIXTURE);
    crate::features::local_servers::scenes::hold_in_flight(s);
}

/// One good list, then the next refresh (at 5 s) fails: the card's rows dimmed over "Couldn't
/// refresh".
pub fn stale(s: &mut AppState) {
    on(s, "local-servers-error");
    crate::services::tick_now(s, 5.0);
    remotes(s, FIXTURE);
    remote_health(s);
}
