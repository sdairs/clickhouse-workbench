//! `Inventory`: the store, the scheduler and the in-flight map, stepped once per `poll`.
//!
//! `tick` submits what is due, drains what landed, decodes and maps it, and merges it into the
//! store. It returns true only when something a view shows changed: targets, scope health or the
//! org list. An unchanged refresh returns false, so an idle window draws nothing.
//!
//! Organizations (FU-21, D-18): exactly one is *active* (Cloud views and pickers show only its
//! services) and any number are *expanded*. Only expanded organizations' `cloud service list` is
//! watched, plus one fetch of an active organization that has never loaded. When the org list
//! lands with no (or a vanished) active organization, the `preferred_org` hint, else the first
//! by name, becomes active and expanded. Collapsing an organization unwatches it but keeps its
//! targets in the store, for tabs already open on them; [`Inventory::unpolled_stale`] marks
//! them after [`UNPOLLED_STALE_AFTER`]. The shared per-service [`FactsCache`] lives here too.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use wb_chctl::models::cloud_orgs::Org;
use wb_chctl::models::cloud_postgres::PostgresListItem;
use wb_chctl::models::cloud_services::Service;
use wb_chctl::models::local_servers::ServerList;
use wb_chctl::{ChctlError, FakeChctl, Invocation, Output};

use crate::driver::{Driver, InlineDriver, Request};
use crate::facts_cache::FactsCache;
use crate::inventory::InventoryStore;
use crate::map;
use crate::model::{AppTime, Engine, Scope, ScopeHealth, Target, Update};
use crate::scheduler::{Cadence, Lane, RefreshKind, Scheduler};
use crate::target_id::TargetId;

/// A loaded Cloud target whose organization is no longer refreshed reads as stale after this
/// long (seconds).
pub const UNPOLLED_STALE_AFTER: f64 = 300.0;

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
    /// Watch `CloudServices { org }` for the expanded orgs the org list finds (on by default).
    pub follow_orgs: bool,
    /// Per-service facts shared by the Map and Lineage (FU-21).
    pub facts: FactsCache,
    /// The organization to make active when none is (the app's most recently used one).
    pub preferred_org: Option<String>,
    active_org: Option<String>,
    expanded: BTreeSet<String>,
    /// Orgs whose service list landed at least once.
    loaded: BTreeSet<String>,
    in_flight: BTreeMap<u64, Lane>,
    next_id: u64,
    orgs_generation: u64,
    /// Increments when the active or expanded organizations change (the app saves them).
    org_choice_generation: u64,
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
            facts: FactsCache::new(),
            preferred_org: None,
            active_org: None,
            expanded: BTreeSet::new(),
            loaded: BTreeSet::new(),
            in_flight: BTreeMap::new(),
            next_id: 1,
            orgs_generation: 0,
            org_choice_generation: 0,
        }
    }

    /// The active organization's id.
    pub fn active_org(&self) -> Option<&str> {
        self.active_org.as_deref()
    }

    /// The active organization, once the org list has it.
    pub fn active_org_entry(&self) -> Option<&Org> {
        let id = self.active_org.as_deref()?;
        self.orgs.iter().find(|o| o.id == id)
    }

    /// The active organization's name ("" before the org list lands).
    pub fn active_org_name(&self) -> String {
        self.active_org_entry()
            .map(|o| o.name.clone())
            .unwrap_or_default()
    }

    /// The expanded organizations' ids.
    pub fn expanded(&self) -> &BTreeSet<String> {
        &self.expanded
    }

    pub fn is_expanded(&self, org: &str) -> bool {
        self.expanded.contains(org)
    }

    /// Whether `org`'s service list has landed at least once.
    pub fn is_loaded(&self, org: &str) -> bool {
        self.loaded.contains(org)
    }

    /// Expands or collapses `org`: an expanded org's lists are watched, a collapsed one's are not
    /// (its loaded targets stay).
    pub fn set_expanded(&mut self, org: &str, on: bool) {
        let moved = if on {
            self.expanded.insert(org.to_owned())
        } else {
            self.expanded.remove(org)
        };
        if moved {
            self.org_choice_generation += 1;
            self.sync_org_watches();
        }
    }

    /// Makes `org` the active organization, and expands it.
    pub fn set_active_org(&mut self, org: &str) {
        if self.active_org.as_deref() != Some(org) {
            self.active_org = Some(org.to_owned());
            self.org_choice_generation += 1;
        }
        self.set_expanded(org, true);
        self.sync_org_watches();
    }

    /// Puts back the saved choice (before the first org list; `set_orgs` checks it).
    pub fn restore_orgs(&mut self, active: Option<String>, expanded: BTreeSet<String>) {
        self.active_org = active;
        self.expanded = expanded;
        self.org_choice_generation += 1;
        self.sync_org_watches();
    }

    /// Increments when the active or expanded organizations change.
    pub fn org_choice_generation(&self) -> u64 {
        self.org_choice_generation
    }

    /// The orgs whose lists are watched now: the expanded ones, and the active one until it has
    /// loaded once. Other features that list per org (Cloud Postgres) follow it.
    pub fn polled_orgs(&self) -> Vec<String> {
        self.orgs
            .iter()
            .map(|o| o.id.clone())
            .filter(|o| {
                self.expanded.contains(o)
                    || (self.active_org.as_deref() == Some(o.as_str()) && !self.loaded.contains(o))
            })
            .collect()
    }

    /// Whether `t` belongs in the active-organization views (pickers, Map, Fleet's Cloud card):
    /// every non-Cloud target, and the active organization's Cloud targets.
    pub fn in_active_scope(&self, t: &Target) -> bool {
        self.in_active_scope_id(&t.id)
    }

    pub fn in_active_scope_id(&self, id: &TargetId) -> bool {
        match id {
            TargetId::CloudService { org, .. } | TargetId::CloudPostgres { org, .. } => {
                self.active_org.as_deref() == Some(org.as_str())
            }
            _ => true,
        }
    }

    /// A loaded Cloud target of an organization that is no longer refreshed, last refreshed more
    /// than [`UNPOLLED_STALE_AFTER`] before `now`.
    pub fn unpolled_stale(&self, t: &Target, now: AppTime) -> bool {
        let org = match &t.id {
            TargetId::CloudService { org, .. } | TargetId::CloudPostgres { org, .. } => org,
            _ => return false,
        };
        !self.expanded.contains(org) && now - t.last_refreshed > UNPOLLED_STALE_AFTER
    }

    /// Watches the polled orgs' service lists and unwatches the rest.
    fn sync_org_watches(&mut self) {
        if !self.follow_orgs {
            return;
        }
        let want = self.polled_orgs();
        for o in &self.orgs {
            let kind = RefreshKind::CloudServices { org: o.id.clone() };
            if want.contains(&o.id) {
                self.scheduler.watch(kind);
            } else {
                self.scheduler.unwatch(&kind);
            }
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
                if self.loaded.insert(org.clone()) {
                    // A collapsed active org was fetched once: it isn't polled.
                    self.sync_org_watches();
                }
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
            self.loaded.remove(&org);
            if self.expanded.remove(&org) {
                self.org_choice_generation += 1;
            }
            let scope = Scope::CloudOrg(org);
            self.store.apply(Update {
                scope,
                targets: Vec::new(),
                at,
            });
        }
        if self.orgs != orgs {
            self.orgs = orgs;
            self.orgs_generation += 1;
        }
        let known = |id: &str| self.orgs.iter().any(|o| o.id == id);
        if !self.active_org.as_deref().is_some_and(known) {
            let mut sorted: Vec<&Org> = self.orgs.iter().collect();
            sorted.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
            let pick = self
                .preferred_org
                .clone()
                .filter(|p| known(p))
                .or_else(|| sorted.first().map(|o| o.id.clone()));
            if let Some(org) = pick {
                self.active_org = Some(org.clone());
                self.expanded.insert(org);
                self.org_choice_generation += 1;
            }
        }
        self.sync_org_watches();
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
