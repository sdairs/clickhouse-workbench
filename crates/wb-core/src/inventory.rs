//! `InventoryStore`: every target keyed by `TargetId`, merged by scope, with per-scope health.
//!
//! Ownership: a project's lists own that project's targets; `local clickhouse list --global`
//! owns only targets it alone found. A global entry never overwrites a project-owned one (the
//! project list is fuller: it also shows stopped servers), and a project list replaces a global
//! one with the same id.

use std::collections::BTreeMap;

use wb_chctl::ChctlError;

use crate::env_tags::EnvTags;
use crate::model::{AppTime, Changes, EnvTag, Scope, ScopeHealth, Status, Target, Update};
use crate::target_id::TargetId;

/// Consecutive failures after which a local scope's statuses turn `Unknown`.
pub const LOCAL_UNKNOWN_AFTER: u32 = 3;

#[derive(Clone, Debug)]
struct HealthEntry {
    health: ScopeHealth,
    failures: u32,
    /// What the last failure said (WB-012's inspector shows it).
    error: Option<ScopeError>,
}

/// The last failed refresh of a scope that isn't `Fresh`, as the error envelope gave it: views
/// show `message` and `guidance`, and branch on `code` only.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScopeError {
    pub code: String,
    pub message: String,
    /// The envelope's `guidance[].message` lines.
    pub guidance: Vec<String>,
}

impl ScopeError {
    pub fn from_chctl(e: &ChctlError) -> Self {
        Self {
            code: error_code(e),
            message: e.to_string(),
            guidance: e
                .envelope()
                .map(|env| env.guidance.into_iter().filter_map(|g| g.message).collect())
                .unwrap_or_default(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct InventoryStore {
    targets: BTreeMap<TargetId, Target>,
    health: BTreeMap<Scope, HealthEntry>,
    /// Environment tags (WB-022), applied to every target that lands, so `Target.env` is current.
    env: BTreeMap<TargetId, EnvTag>,
    generation: u64,
    health_generation: u64,
}

impl InventoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces everything inside `u.scope` with `u.targets`: targets in the scope but not in the
    /// update are removed, targets outside it are untouched. Marks the scope `Fresh`.
    pub fn apply(&mut self, u: Update) -> Changes {
        let mut changes = Changes::default();
        let mut seen = Vec::with_capacity(u.targets.len());
        for mut t in u.targets {
            t.env = self.env_for(&t);
            if let Some(old) = self.targets.get_mut(&t.id) {
                if !u.scope.contains(old) && u.scope == Scope::LocalGlobal {
                    // Project-owned: the project list is the better record.
                    continue;
                }
                seen.push(t.id.clone());
                if !old.same_visible(&t) {
                    changes.changed.push(t.id.clone());
                }
                *old = t;
            } else {
                seen.push(t.id.clone());
                changes.added.push(t.id.clone());
                self.targets.insert(t.id.clone(), t);
            }
        }
        seen.sort();
        let gone: Vec<TargetId> = self
            .targets
            .values()
            .filter(|t| u.scope.contains(t) && seen.binary_search(&t.id).is_err())
            .map(|t| t.id.clone())
            .collect();
        for id in gone {
            self.targets.remove(&id);
            changes.removed.push(id);
        }
        self.set_health(u.scope, ScopeHealth::Fresh, 0);
        if !changes.is_empty() {
            self.generation += 1;
        }
        changes
    }

    /// Records a failed refresh of `s`, keeping its targets. `AuthRequired` on a Cloud scope sets
    /// `ScopeHealth::AuthRequired` and the scope's statuses to `Unknown`; three consecutive
    /// failures of a local scope set its statuses to `Unknown`; anything else is `Stale`.
    pub fn apply_failure(&mut self, s: &Scope, e: &ChctlError, now: AppTime) -> Changes {
        let failures = self.health.get(s).map_or(0, |h| h.failures) + 1;
        let auth = matches!(e, ChctlError::AuthRequired { .. }) && s.is_cloud();
        let health = if auth {
            ScopeHealth::AuthRequired
        } else {
            let since = match self.health(s) {
                ScopeHealth::Stale { since, .. } => since,
                _ => now,
            };
            ScopeHealth::Stale {
                since,
                code: error_code(e),
            }
        };
        let unknown = auth || (s.is_local() && failures >= LOCAL_UNKNOWN_AFTER);
        let mut changes = Changes::default();
        if unknown {
            for t in self.targets.values_mut().filter(|t| s.contains(t)) {
                if t.status != Status::Unknown {
                    t.status = Status::Unknown;
                    changes.changed.push(t.id.clone());
                }
            }
        }
        self.set_health(s.clone(), health, failures);
        if let Some(h) = self.health.get_mut(s) {
            h.error = Some(ScopeError::from_chctl(e));
        }
        if !changes.is_empty() {
            self.generation += 1;
        }
        changes
    }

    /// `t`'s tag: the stored one, else what its Cloud `env` tag names (FU-18).
    fn env_for(&self, t: &Target) -> Option<EnvTag> {
        env_for(&self.env, t)
    }

    /// Takes the environment tags (WB-022) and re-applies them to every target; tags of targets
    /// not in the store are kept for when they come back. Never runs chctl.
    pub fn set_env_tags(&mut self, tags: &EnvTags) -> Changes {
        self.env = tags.resolved();
        let mut changes = Changes::default();
        for t in self.targets.values_mut() {
            let env = env_for(&self.env, t);
            if t.env != env {
                t.env = env;
                changes.changed.push(t.id.clone());
            }
        }
        if !changes.is_empty() {
            self.generation += 1;
        }
        changes
    }

    pub fn get(&self, id: &TargetId) -> Option<&Target> {
        self.targets.get(id)
    }

    /// Every target, in `TargetId` order.
    pub fn iter(&self) -> impl Iterator<Item = &Target> {
        self.targets.values()
    }

    pub fn len(&self) -> usize {
        self.targets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.targets.is_empty()
    }

    /// `Fresh` for a scope that never failed (or was never refreshed).
    pub fn health(&self, s: &Scope) -> ScopeHealth {
        self.health
            .get(s)
            .map_or(ScopeHealth::Fresh, |h| h.health.clone())
    }

    /// What the last failed refresh of `s` said, while `s` isn't `Fresh`.
    pub fn last_error(&self, s: &Scope) -> Option<&ScopeError> {
        self.health.get(s).and_then(|h| h.error.as_ref())
    }

    /// Increments on every non-empty `Changes`.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Increments whenever any scope's health changes.
    pub fn health_generation(&self) -> u64 {
        self.health_generation
    }

    fn set_health(&mut self, s: Scope, health: ScopeHealth, failures: u32) {
        let changed = self.health(&s) != health;
        if health == ScopeHealth::Fresh {
            self.health.remove(&s);
        } else {
            self.health.insert(
                s,
                HealthEntry {
                    health,
                    failures,
                    error: None,
                },
            );
        }
        if changed {
            self.health_generation += 1;
        }
    }
}

/// The code a failure shows: the envelope's `code`, else the failure kind.
pub fn error_code(e: &ChctlError) -> String {
    if let Some(c) = e.code() {
        return c.to_owned();
    }
    match e {
        ChctlError::Usage { .. } => "usage",
        ChctlError::Cancelled => "cancelled",
        ChctlError::Spawn(_) => "spawn",
        ChctlError::Timeout => "timeout",
        ChctlError::Decode { .. } => "decode",
        ChctlError::Crashed { .. } => "crashed",
        ChctlError::Runtime { .. } | ChctlError::AuthRequired { .. } => "unparsed",
    }
    .to_owned()
}

/// The stored tag for `t`, else the one its Cloud resource tags name ([`crate::env_tags::cloud_tag`]).
fn env_for(stored: &BTreeMap<TargetId, EnvTag>, t: &Target) -> Option<EnvTag> {
    stored
        .get(&t.id)
        .cloned()
        .or_else(|| crate::env_tags::cloud_tag(t))
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::model::{Engine, Location, Source, TargetFacts};

    fn acme() -> PathBuf {
        PathBuf::from("/home/user/acme")
    }

    fn ch(project: &str, name: &str, status: Status, source: Source) -> Target {
        Target {
            id: TargetId::LocalClickHouse {
                project: project.into(),
                name: name.into(),
            },
            display_name: name.into(),
            kind: Engine::ClickHouse,
            location: Location::Local {
                project: project.into(),
            },
            env: None,
            status,
            version: None,
            endpoints: Vec::new(),
            facts: TargetFacts::default(),
            last_refreshed: 0.0,
            source,
        }
    }

    fn pg(name: &str) -> Target {
        Target {
            id: TargetId::LocalPostgres {
                project: acme(),
                key: format!("{name}-pg18"),
            },
            kind: Engine::Postgres,
            source: Source::LocalPostgresList,
            ..ch(
                "/home/user/acme",
                name,
                Status::Running,
                Source::LocalPostgresList,
            )
        }
    }

    fn cloud(org: &str, id: &str) -> Target {
        Target {
            id: TargetId::CloudService {
                org: org.into(),
                id: id.into(),
            },
            location: Location::Cloud {
                provider: "aws".into(),
                region: "us-east-1".into(),
            },
            source: Source::CloudServiceList,
            ..ch("/x", id, Status::Running, Source::CloudServiceList)
        }
    }

    fn ch_scope() -> Scope {
        Scope::LocalProject {
            project: acme(),
            engine: Engine::ClickHouse,
        }
    }

    fn pg_scope() -> Scope {
        Scope::LocalProject {
            project: acme(),
            engine: Engine::Postgres,
        }
    }

    fn update(scope: Scope, targets: Vec<Target>, at: AppTime) -> Update {
        Update { scope, targets, at }
    }

    fn acme_ch(name: &str, status: Status) -> Target {
        ch("/home/user/acme", name, status, Source::LocalClickHouseList)
    }

    #[test]
    fn merge_replaces_inside_the_scope_and_leaves_the_rest() {
        let mut s = InventoryStore::new();
        s.apply(update(pg_scope(), vec![pg("default")], 0.0));
        s.apply(update(
            Scope::CloudOrg("o".into()),
            vec![cloud("o", "a")],
            0.0,
        ));
        let c = s.apply(update(
            ch_scope(),
            vec![
                acme_ch("default", Status::Running),
                acme_ch("dev", Status::Stopped),
            ],
            0.0,
        ));
        assert_eq!(c.added.len(), 2);
        assert_eq!(s.len(), 4);
        let c = s.apply(update(
            ch_scope(),
            vec![acme_ch("dev", Status::Running)],
            1.0,
        ));
        assert_eq!(c.removed, [acme_ch("default", Status::Running).id]);
        assert_eq!(c.changed, [acme_ch("dev", Status::Running).id]);
        assert!(c.added.is_empty());
        assert_eq!(s.len(), 3, "the Postgres and Cloud targets are untouched");
        assert!(s.get(&pg("default").id).is_some());
        assert!(s.get(&cloud("o", "a").id).is_some());
    }

    #[test]
    fn identical_refresh_is_empty_and_keeps_the_generation() {
        let mut s = InventoryStore::new();
        s.apply(update(
            ch_scope(),
            vec![acme_ch("default", Status::Running)],
            0.0,
        ));
        let g = s.generation();
        assert_eq!(g, 1);
        let mut again = acme_ch("default", Status::Running);
        again.last_refreshed = 5.0;
        again.source = Source::LocalGlobal; // source isn't visible either
        let c = s.apply(update(ch_scope(), vec![again], 5.0));
        assert!(c.is_empty(), "{c:?}");
        assert_eq!(s.generation(), g);
        assert_eq!(
            s.get(&acme_ch("default", Status::Running).id)
                .unwrap()
                .last_refreshed,
            5.0
        );
    }

    #[test]
    fn global_never_overwrites_project_targets() {
        let mut s = InventoryStore::new();
        s.apply(update(
            ch_scope(),
            vec![acme_ch("dev", Status::Stopped)],
            0.0,
        ));
        let other = ch(
            "/home/user/other",
            "x",
            Status::Running,
            Source::LocalGlobal,
        );
        let shadow = ch(
            "/home/user/acme",
            "dev",
            Status::Running,
            Source::LocalGlobal,
        );
        let c = s.apply(update(Scope::LocalGlobal, vec![shadow, other.clone()], 1.0));
        assert_eq!(c.added, std::slice::from_ref(&other.id));
        assert!(c.changed.is_empty());
        let dev = s.get(&acme_ch("dev", Status::Stopped).id).unwrap();
        assert_eq!(dev.source, Source::LocalClickHouseList);
        // An empty global list removes only what it owned.
        let c = s.apply(update(Scope::LocalGlobal, Vec::new(), 2.0));
        assert_eq!(c.removed, [other.id]);
        assert_eq!(s.len(), 1);
    }

    #[test]
    fn project_list_adopts_a_global_target() {
        let mut s = InventoryStore::new();
        let g = ch(
            "/home/user/acme",
            "default",
            Status::Running,
            Source::LocalGlobal,
        );
        s.apply(update(Scope::LocalGlobal, vec![g], 0.0));
        let c = s.apply(update(
            ch_scope(),
            vec![acme_ch("default", Status::Running)],
            1.0,
        ));
        assert!(c.is_empty());
        let t = s.get(&acme_ch("default", Status::Running).id).unwrap();
        assert_eq!(t.source, Source::LocalClickHouseList);
        let c = s.apply(update(Scope::LocalGlobal, Vec::new(), 2.0));
        assert!(c.is_empty(), "the project now owns it");
    }

    #[test]
    fn postgres_docker_failure_marks_only_the_postgres_scope() {
        let mut s = InventoryStore::new();
        s.apply(update(
            ch_scope(),
            vec![acme_ch("default", Status::Running)],
            0.0,
        ));
        s.apply(update(pg_scope(), vec![pg("default")], 0.0));
        let docker = ChctlError::Runtime {
            code: "docker_unavailable".into(),
            message: "Docker is not running".into(),
            details: None,
            raw: serde_json::Value::Null,
        };
        for i in 0..LOCAL_UNKNOWN_AFTER {
            s.apply_failure(&pg_scope(), &docker, 10.0 + f64::from(i));
        }
        assert_eq!(
            s.health(&pg_scope()),
            ScopeHealth::Stale {
                since: 10.0,
                code: "docker_unavailable".into()
            }
        );
        assert_eq!(s.get(&pg("default").id).unwrap().status, Status::Unknown);
        assert_eq!(s.health(&ch_scope()), ScopeHealth::Fresh);
        assert_eq!(
            s.get(&acme_ch("default", Status::Running).id)
                .unwrap()
                .status,
            Status::Running
        );
    }

    #[test]
    fn local_statuses_turn_unknown_on_the_third_failure() {
        let mut s = InventoryStore::new();
        s.apply(update(
            ch_scope(),
            vec![acme_ch("default", Status::Running)],
            0.0,
        ));
        let id = acme_ch("default", Status::Running).id;
        assert!(
            s.apply_failure(&ch_scope(), &ChctlError::Timeout, 1.0)
                .is_empty()
        );
        assert!(
            s.apply_failure(&ch_scope(), &ChctlError::Timeout, 2.0)
                .is_empty()
        );
        assert_eq!(s.get(&id).unwrap().status, Status::Running, "data kept");
        let c = s.apply_failure(&ch_scope(), &ChctlError::Timeout, 3.0);
        assert_eq!(c.changed, std::slice::from_ref(&id));
        assert_eq!(s.get(&id).unwrap().status, Status::Unknown);
        // Success resets health and failures.
        s.apply(update(
            ch_scope(),
            vec![acme_ch("default", Status::Running)],
            4.0,
        ));
        assert_eq!(s.health(&ch_scope()), ScopeHealth::Fresh);
        assert!(
            s.apply_failure(&ch_scope(), &ChctlError::Timeout, 5.0)
                .is_empty()
        );
    }

    #[test]
    fn auth_required_on_cloud_sets_unknown_at_once() {
        let mut s = InventoryStore::new();
        let scope = Scope::CloudOrg("o".into());
        s.apply(update(
            scope.clone(),
            vec![cloud("o", "a"), cloud("o", "b")],
            0.0,
        ));
        let hg = s.health_generation();
        let e = ChctlError::AuthRequired {
            code: "auth_required".into(),
            message: "no credentials".into(),
        };
        let c = s.apply_failure(&scope, &e, 1.0);
        assert_eq!(c.changed.len(), 2);
        assert_eq!(s.health(&scope), ScopeHealth::AuthRequired);
        assert!(s.iter().all(|t| t.status == Status::Unknown));
        assert!(s.health_generation() > hg);
    }

    #[test]
    fn a_terminated_get_removes_only_that_service() {
        let mut s = InventoryStore::new();
        s.apply(update(
            Scope::CloudOrg("o".into()),
            vec![cloud("o", "a"), cloud("o", "b")],
            0.0,
        ));
        let one = Scope::CloudService {
            org: "o".into(),
            id: "a".into(),
        };
        let c = s.apply(update(one, Vec::new(), 1.0));
        assert_eq!(c.removed, [cloud("o", "a").id]);
        assert_eq!(s.len(), 1);
    }

    #[test]
    fn the_last_error_is_kept_while_stale_and_dropped_on_success() {
        let mut s = InventoryStore::new();
        let raw = serde_json::json!({"error": {"code": "server_metadata_invalid",
            "message": "Server metadata is invalid",
            "guidance": [{"action": "remove", "message": "Remove the server's metadata"}]}});
        let e = ChctlError::Runtime {
            code: "server_metadata_invalid".into(),
            message: "Server metadata is invalid".into(),
            details: None,
            raw,
        };
        assert!(s.last_error(&ch_scope()).is_none());
        s.apply_failure(&ch_scope(), &e, 1.0);
        let got = s.last_error(&ch_scope()).unwrap();
        assert_eq!(got.code, "server_metadata_invalid");
        assert_eq!(got.message, "Server metadata is invalid");
        assert_eq!(got.guidance, ["Remove the server's metadata"]);
        s.apply_failure(&ch_scope(), &ChctlError::Timeout, 2.0);
        assert_eq!(s.last_error(&ch_scope()).unwrap().code, "timeout");
        s.apply(update(ch_scope(), Vec::new(), 3.0));
        assert!(s.last_error(&ch_scope()).is_none());
    }

    #[test]
    fn error_codes_name_the_failure() {
        assert_eq!(error_code(&ChctlError::Timeout), "timeout");
        assert_eq!(
            error_code(&ChctlError::AuthRequired {
                code: "auth_required".into(),
                message: String::new()
            }),
            "auth_required"
        );
    }
}
