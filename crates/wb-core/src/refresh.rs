//! `Inventory`: the store, the scheduler and the in-flight map, stepped once per `poll`.
//!
//! `tick` submits what is due, drains what landed, decodes and maps it, and merges it into the
//! store. It returns true only when something a view shows changed: targets, scope health or the
//! org list. An unchanged refresh returns false, so an idle window draws nothing.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use wb_chctl::models::cloud_orgs::Org;
use wb_chctl::models::cloud_postgres::PostgresListItem;
use wb_chctl::models::cloud_services::Service;
use wb_chctl::models::local_servers::ServerList;
use wb_chctl::{ChctlError, FakeChctl, Invocation, Output};

use crate::driver::{Driver, InlineDriver, Request};
use crate::inventory::InventoryStore;
use crate::map;
use crate::model::{AppTime, Engine, Scope, ScopeHealth, Update};
use crate::scheduler::{Cadence, Lane, RefreshKind, Scheduler};

/// Rounds of submit-and-drain one tick runs, so an inline org list's services land in the same
/// frame.
const ROUNDS: usize = 4;

/// `local clickhouse list --global`'s timeout (WB-012).
pub const GLOBAL_TIMEOUT: Duration = Duration::from_secs(20);

pub struct Inventory {
    pub store: InventoryStore,
    pub scheduler: Scheduler,
    /// From the last good `cloud org list`.
    pub orgs: Vec<Org>,
    pub orgs_health: ScopeHealth,
    /// Where Cloud commands run (WB-016's `cloud_cwd()`); `None` inherits the app's cwd.
    pub cloud_cwd: Option<PathBuf>,
    /// Watch `CloudServices { org }` for every org the org list finds (on by default).
    pub follow_orgs: bool,
    in_flight: BTreeMap<u64, Lane>,
    next_id: u64,
    orgs_generation: u64,
}

impl Default for Inventory {
    fn default() -> Self {
        Self::new(Cadence::default())
    }
}

impl Inventory {
    pub fn new(c: Cadence) -> Self {
        Self {
            store: InventoryStore::new(),
            scheduler: Scheduler::new(c),
            orgs: Vec::new(),
            orgs_health: ScopeHealth::Fresh,
            cloud_cwd: None,
            follow_orgs: true,
            in_flight: BTreeMap::new(),
            next_id: 1,
            orgs_generation: 0,
        }
    }

    /// Submits what is due, lands what finished. True when visible state changed.
    pub fn tick(&mut self, now: AppTime, d: &mut dyn Driver) -> bool {
        let before = self.stamp();
        for _ in 0..ROUNDS {
            let due = self.scheduler.due_lanes(now);
            for lane in due {
                match invocation(&lane, self.cloud_cwd.as_deref()) {
                    Some(inv) => {
                        let id = self.next_id;
                        self.next_id += 1;
                        self.in_flight.insert(id, lane);
                        d.submit(Request { id, inv });
                    }
                    // Remotes are WB-021's; nothing to run yet.
                    None => self.scheduler.completed_lane(&lane, Ok(()), now),
                }
            }
            let done = d.drain();
            if done.is_empty() {
                break;
            }
            for c in done {
                if let Some(lane) = self.in_flight.remove(&c.id) {
                    self.land(&lane, c.result, now);
                }
            }
        }
        self.stamp() != before
    }

    /// Runs everything due now against `fake`, synchronously: how scenes prime the store.
    pub fn prime(&mut self, fake: &Arc<FakeChctl>, now: AppTime) -> bool {
        self.tick(now, &mut InlineDriver::new(fake.clone()))
    }

    /// Whether any request is still running.
    pub fn busy(&self) -> bool {
        !self.in_flight.is_empty()
    }

    /// Increments when the org list changes.
    pub fn orgs_generation(&self) -> u64 {
        self.orgs_generation
    }

    fn stamp(&self) -> (u64, u64, u64) {
        (
            self.store.generation(),
            self.store.health_generation(),
            self.orgs_generation,
        )
    }

    /// Decodes, maps and merges one lane's result, then tells the scheduler.
    pub fn land(&mut self, lane: &Lane, result: Result<Output, ChctlError>, now: AppTime) {
        let outcome = result.and_then(|out| self.merge(lane, &out.stdout, now));
        match &outcome {
            Ok(()) => self.scheduler.completed_lane(lane, Ok(()), now),
            Err(e) => {
                self.fail(lane, e, now);
                self.scheduler.completed_lane(lane, Err(e), now);
            }
        }
    }

    fn merge(&mut self, lane: &Lane, stdout: &str, at: AppTime) -> Result<(), ChctlError> {
        match (&lane.kind, lane.engine) {
            (RefreshKind::LocalProject(p), Some(engine)) => {
                let l: ServerList = wb_chctl::decode(stdout)?;
                let mut targets = map::local(p, &l, at);
                targets.retain(|t| t.kind == engine);
                let scope = Scope::LocalProject {
                    project: p.clone(),
                    engine,
                };
                self.store.apply(Update { scope, targets, at });
            }
            (RefreshKind::LocalGlobal, _) => {
                let l: ServerList = wb_chctl::decode(stdout)?;
                let targets = map::local_global(&l, at);
                let scope = Scope::LocalGlobal;
                self.store.apply(Update { scope, targets, at });
            }
            (RefreshKind::CloudOrgs, _) => {
                let orgs: Vec<Org> = wb_chctl::decode(stdout)?;
                self.set_orgs(orgs, at);
            }
            (RefreshKind::CloudServices { org }, _) => {
                let list: Vec<Service> = wb_chctl::decode(stdout)?;
                let targets = list
                    .iter()
                    .filter_map(|s| map::cloud_service(org, s, at))
                    .collect();
                let scope = Scope::CloudOrg(org.clone());
                self.store.apply(Update { scope, targets, at });
            }
            (RefreshKind::CloudPostgres { org }, _) => {
                let list: Vec<PostgresListItem> = wb_chctl::decode(stdout)?;
                let targets = list
                    .iter()
                    .filter_map(|p| map::cloud_postgres(org, p, at))
                    .collect();
                let scope = Scope::CloudPostgresOrg(org.clone());
                self.store.apply(Update { scope, targets, at });
            }
            _ => {}
        }
        Ok(())
    }

    fn set_orgs(&mut self, orgs: Vec<Org>, at: AppTime) {
        if self.orgs_health != ScopeHealth::Fresh {
            self.orgs_health = ScopeHealth::Fresh;
            self.orgs_generation += 1;
        }
        let gone: Vec<String> = self
            .orgs
            .iter()
            .filter(|o| !orgs.iter().any(|n| n.id == o.id))
            .map(|o| o.id.clone())
            .collect();
        for org in gone {
            self.scheduler
                .unwatch(&RefreshKind::CloudServices { org: org.clone() });
            let scope = Scope::CloudOrg(org);
            self.store.apply(Update {
                scope,
                targets: Vec::new(),
                at,
            });
        }
        if self.follow_orgs {
            for o in &orgs {
                self.scheduler
                    .watch(RefreshKind::CloudServices { org: o.id.clone() });
            }
        }
        if self.orgs != orgs {
            self.orgs = orgs;
            self.orgs_generation += 1;
        }
    }

    fn fail(&mut self, lane: &Lane, e: &ChctlError, now: AppTime) {
        let scope = match (&lane.kind, lane.engine) {
            (RefreshKind::LocalProject(p), Some(engine)) => Scope::LocalProject {
                project: p.clone(),
                engine,
            },
            (RefreshKind::LocalGlobal, _) => Scope::LocalGlobal,
            (RefreshKind::CloudServices { org }, _) => Scope::CloudOrg(org.clone()),
            (RefreshKind::CloudPostgres { org }, _) => Scope::CloudPostgresOrg(org.clone()),
            (RefreshKind::CloudOrgs, _) => {
                let health = if matches!(e, ChctlError::AuthRequired { .. }) {
                    // Every org's services are now "? auth needed".
                    let orgs: Vec<String> = self.orgs.iter().map(|o| o.id.clone()).collect();
                    for org in orgs {
                        self.store.apply_failure(&Scope::CloudOrg(org), e, now);
                    }
                    ScopeHealth::AuthRequired
                } else {
                    let since = match &self.orgs_health {
                        ScopeHealth::Stale { since, .. } => *since,
                        _ => now,
                    };
                    ScopeHealth::Stale {
                        since,
                        code: crate::inventory::error_code(e),
                    }
                };
                if self.orgs_health != health {
                    self.orgs_health = health;
                    self.orgs_generation += 1;
                }
                return;
            }
            _ => return,
        };
        self.store.apply_failure(&scope, e, now);
    }
}

/// The chctl command for a lane, or `None` for a lane with nothing to run yet (remotes).
pub fn invocation(lane: &Lane, cloud_cwd: Option<&Path>) -> Option<Invocation> {
    let cloud = |inv: Invocation| match cloud_cwd {
        Some(d) => inv.cwd(d),
        None => inv,
    };
    let inv = match (&lane.kind, lane.engine) {
        (RefreshKind::LocalProject(p), Some(Engine::ClickHouse)) => {
            Invocation::new(["local", "clickhouse", "list"])
                .json()
                .cwd(p)
                .label("Refresh ClickHouse servers")
        }
        (RefreshKind::LocalProject(p), Some(Engine::Postgres)) => {
            Invocation::new(["local", "postgres", "list"])
                .json()
                .cwd(p)
                .label("Refresh Postgres servers")
        }
        // Process discovery takes seconds (WB-012); it runs where Cloud does: the active
        // project, else the app home.
        (RefreshKind::LocalGlobal, _) => cloud(
            Invocation::new(["local", "clickhouse", "list", "--global"])
                .json()
                .timeout(GLOBAL_TIMEOUT),
        )
        .label("Refresh running servers"),
        (RefreshKind::CloudOrgs, _) => {
            cloud(Invocation::new(["cloud", "org", "list"]).json()).label("Refresh organizations")
        }
        (RefreshKind::CloudServices { org }, _) => {
            cloud(Invocation::new(["cloud", "service", "list", "--org-id", org.as_str()]).json())
                .label("Refresh Cloud services")
        }
        (RefreshKind::CloudPostgres { org }, _) => {
            cloud(Invocation::new(["cloud", "postgres", "list", "--org-id", org.as_str()]).json())
                .label("Refresh Cloud Postgres services")
        }
        _ => return None,
    };
    Some(inv)
}

#[cfg(test)]
#[path = "refresh_tests.rs"]
mod tests;
