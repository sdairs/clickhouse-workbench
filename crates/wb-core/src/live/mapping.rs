//! Pure mapping from [`LiveEvent`] to narrow [`Derived`] refresh actions (WB-047).
//!
//! Recognizes both `cloud service` and `cloud clickhouse`/`ch` (clickhousectl 0.6.1), `cloud use`
//! and `.clickhouse/context.json` (`ContextChanged`), and ignores entries emitted by Workbench
//! itself (`actor.id == "app:workbench"`).

use std::path::PathBuf;

use wb_chctl::invocation::is_cloud_clickhouse_group;

use super::{Derived, GlobalChange, LiveEvent};
use crate::activity::JournalEntry;
use crate::inventory::InventoryStore;
use crate::model::Location;
use crate::scheduler::RefreshKind;
use crate::target_id::TargetId;

/// How long transitional Cloud service mutations boost polling (10 minutes; WB-047).
pub const CLOUD_BOOST_SECS: f64 = 600.0;

/// Follow-up delay for schema fingerprinting after `local client` / `cloud ... query` to let
/// `system.query_log` flush (8 seconds; WB-047).
pub const QUERY_LOG_FLUSH_DELAY_SECS: f64 = 8.0;

/// Maps one [`LiveEvent`] to the narrowest set of [`Derived`] actions given the current inventory.
pub fn derive(event: &LiveEvent, inv: &InventoryStore) -> Vec<Derived> {
    let mut out = Vec::new();
    match event {
        LiveEvent::ProjectMeta(project) => {
            push_unique(
                &mut out,
                Derived::Refresh(RefreshKind::LocalProject(project.clone())),
            );
        }
        LiveEvent::ProjectContext(project) => {
            push_unique(
                &mut out,
                Derived::ContextChanged {
                    project: project.clone(),
                },
            );
        }
        LiveEvent::GlobalMeta(GlobalChange::Versions) => {
            push_unique(&mut out, Derived::Versions);
        }
        LiveEvent::GlobalMeta(GlobalChange::Auth) | LiveEvent::Auth => {
            push_unique(&mut out, Derived::AuthStatus);
            push_unique(&mut out, Derived::Refresh(RefreshKind::CloudOrgs));
        }
        LiveEvent::DdlIngested { target, databases } => {
            let mut dbs: Vec<String> = databases
                .iter()
                .filter(|d| !d.is_empty())
                .cloned()
                .collect();
            dbs.sort();
            dbs.dedup();
            if !dbs.is_empty() {
                push_unique(
                    &mut out,
                    Derived::SchemaChanged {
                        target: target.clone(),
                        databases: dbs,
                    },
                );
            }
        }
        LiveEvent::Rescan(path) => {
            for target in inv.iter() {
                if let Location::Local { project } = &target.location
                    && (path.starts_with(project) || project.starts_with(path))
                {
                    push_unique(
                        &mut out,
                        Derived::Refresh(RefreshKind::LocalProject(project.clone())),
                    );
                }
            }
        }
        LiveEvent::Journal(entries) => {
            for entry in entries {
                derive_journal_entry(entry, inv, &mut out);
            }
        }
    }
    out
}

fn derive_journal_entry(entry: &JournalEntry, inv: &InventoryStore, out: &mut Vec<Derived>) {
    // Workbench's own runs are already refreshed by WB-010 jobs and callers.
    if entry.actor.id == "app:workbench" {
        return;
    }
    let words: Vec<&str> = entry.command.split_whitespace().collect();
    match words.as_slice() {
        [
            "local",
            "clickhouse" | "server",
            "start" | "stop" | "stop-all" | "remove",
            ..,
        ] => {
            if let Some(project) = entry_project(entry) {
                push_unique(out, Derived::Refresh(RefreshKind::LocalProject(project)));
            }
            push_unique(out, Derived::Refresh(RefreshKind::LocalGlobal));
        }
        ["local", "postgres" | "pg", verb, ..] if *verb != "list" => {
            if let Some(project) = entry_project(entry) {
                push_unique(out, Derived::Refresh(RefreshKind::LocalProject(project)));
            }
            push_unique(out, Derived::Refresh(RefreshKind::LocalGlobal));
        }
        ["local", "init", ..] => {
            if let Some(project) = entry_project(entry) {
                push_unique(out, Derived::Refresh(RefreshKind::LocalProject(project)));
            }
        }
        ["local", "install" | "use" | "remove", ..] => {
            push_unique(out, Derived::Versions);
        }
        ["local", "client", ..] => {
            if let Some(target) = resolve_local_client_target(entry) {
                push_unique(out, Derived::SchemaCheck(target));
            }
        }
        ["cloud", "use", ..] => {
            if let Some(project) = entry_project(entry) {
                push_unique(out, Derived::ContextChanged { project });
            }
        }
        ["cloud", "auth", "login" | "logout", ..] => {
            push_unique(out, Derived::AuthStatus);
            push_unique(out, Derived::Refresh(RefreshKind::CloudOrgs));
        }
        ["cloud", group, "create" | "delete", ..] if is_cloud_clickhouse_group(group) => {
            if let Some(org) = resolve_cloud_service_org(entry, inv) {
                push_unique(out, Derived::Refresh(RefreshKind::CloudServices { org }));
            }
        }
        [
            "cloud",
            group,
            "start" | "stop" | "wake" | "scale" | "update" | "reset-password",
            ..,
        ] if is_cloud_clickhouse_group(group) => {
            if let Some(org) = resolve_cloud_service_org(entry, inv) {
                let kind = RefreshKind::CloudServices { org };
                push_unique(out, Derived::Refresh(kind.clone()));
                push_unique(out, Derived::Boost(kind, CLOUD_BOOST_SECS));
            }
        }
        ["cloud", group, "query", ..] if is_cloud_clickhouse_group(group) => {
            if let Some(target) = resolve_cloud_service_target(entry, inv) {
                push_unique(out, Derived::SchemaCheck(target));
            }
        }
        ["cloud", "postgres" | "pg", verb, ..] if !matches!(*verb, "list" | "get") => {
            if let Some(org) = resolve_cloud_postgres_org(entry, inv) {
                push_unique(out, Derived::Refresh(RefreshKind::CloudPostgres { org }));
            }
        }
        ["cloud", "clickpipe", verb, ..] if !matches!(*verb, "list" | "get") => {
            if let Some(target) = resolve_cloud_service_target(entry, inv) {
                push_unique(out, Derived::PipesChanged { target });
            }
        }
        _ => {
            // Unknown or read-only journal command: no refresh.
        }
    }
}

fn entry_project(entry: &JournalEntry) -> Option<PathBuf> {
    entry
        .targets
        .iter()
        .find_map(|t| t.project.as_deref())
        .or(entry.project.as_deref())
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
}

fn resolve_local_client_target(entry: &JournalEntry) -> Option<TargetId> {
    if let Some(t) = entry.target() {
        return Some(t);
    }
    let project = entry_project(entry)?;
    let name = entry
        .positionals
        .first()
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| "default".to_owned());
    Some(TargetId::LocalClickHouse { project, name })
}

fn resolve_cloud_service_org(entry: &JournalEntry, inv: &InventoryStore) -> Option<String> {
    if let Some(org) = entry
        .targets
        .iter()
        .find_map(|t| t.org_id.as_deref())
        .filter(|o| !o.is_empty())
    {
        return Some(org.to_owned());
    }
    let svc_id = entry
        .targets
        .iter()
        .find_map(|t| t.service_id.as_deref())
        .or_else(|| entry.positionals.first().map(String::as_str))?;
    inv.iter().find_map(|t| match &t.id {
        TargetId::CloudService { org, id } if id == svc_id => Some(org.clone()),
        _ => None,
    })
}

fn resolve_cloud_postgres_org(entry: &JournalEntry, inv: &InventoryStore) -> Option<String> {
    if let Some(org) = entry
        .targets
        .iter()
        .find_map(|t| t.org_id.as_deref())
        .filter(|o| !o.is_empty())
    {
        return Some(org.to_owned());
    }
    let pg_id = entry
        .targets
        .iter()
        .find_map(|t| t.postgres_id.as_deref().or(t.service_id.as_deref()))
        .or_else(|| entry.positionals.first().map(String::as_str))?;
    inv.iter().find_map(|t| match &t.id {
        TargetId::CloudPostgres { org, id } if id == pg_id => Some(org.clone()),
        _ => None,
    })
}

fn resolve_cloud_service_target(entry: &JournalEntry, inv: &InventoryStore) -> Option<TargetId> {
    if let Some(t @ TargetId::CloudService { .. }) = entry.target() {
        return Some(t);
    }
    let svc_id = entry
        .targets
        .iter()
        .find_map(|t| t.service_id.as_deref())
        .or_else(|| entry.positionals.first().map(String::as_str))?;
    inv.iter().find_map(|t| match &t.id {
        TargetId::CloudService { id, .. } if id == svc_id => Some(t.id.clone()),
        _ => None,
    })
}

fn push_unique(out: &mut Vec<Derived>, item: Derived) {
    if !out.contains(&item) {
        out.push(item);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::activity::sources::journal::{JournalActor, JournalTarget};
    use crate::model::{Engine, Scope, Source, Status, Target, TargetFacts, Update};

    const ORG: &str = "org-1";
    const SVC: &str = "svc-1";
    const PG: &str = "pg-1";

    fn inv_fixture() -> InventoryStore {
        let mut inv = InventoryStore::new();
        inv.apply(Update {
            scope: Scope::LocalProject {
                project: PathBuf::from("/fixture/acme"),
                engine: Engine::ClickHouse,
            },
            targets: vec![Target {
                id: TargetId::LocalClickHouse {
                    project: PathBuf::from("/fixture/acme"),
                    name: "default".into(),
                },
                display_name: "default".into(),
                kind: Engine::ClickHouse,
                location: Location::Local {
                    project: PathBuf::from("/fixture/acme"),
                },
                env: None,
                status: Status::Running,
                version: None,
                endpoints: Vec::new(),
                facts: TargetFacts::default(),
                last_refreshed: 0.0,
                source: Source::LocalClickHouseList,
            }],
            at: 0.0,
        });
        inv.apply(Update {
            scope: Scope::CloudOrg(ORG.into()),
            targets: vec![Target {
                id: TargetId::CloudService {
                    org: ORG.into(),
                    id: SVC.into(),
                },
                display_name: "staging-eu".into(),
                kind: Engine::ClickHouse,
                location: Location::Cloud {
                    provider: "aws".into(),
                    region: "eu-west-1".into(),
                },
                env: None,
                status: Status::Running,
                version: None,
                endpoints: Vec::new(),
                facts: TargetFacts::default(),
                last_refreshed: 0.0,
                source: Source::CloudServiceList,
            }],
            at: 0.0,
        });
        inv.apply(Update {
            scope: Scope::CloudPostgresOrg(ORG.into()),
            targets: vec![Target {
                id: TargetId::CloudPostgres {
                    org: ORG.into(),
                    id: PG.into(),
                },
                display_name: "pg-staging".into(),
                kind: Engine::Postgres,
                location: Location::Cloud {
                    provider: "aws".into(),
                    region: "eu-west-1".into(),
                },
                env: None,
                status: Status::Running,
                version: None,
                endpoints: Vec::new(),
                facts: TargetFacts::default(),
                last_refreshed: 0.0,
                source: Source::CloudPostgresList,
            }],
            at: 0.0,
        });
        inv
    }

    fn journal_event(
        actor: &str,
        command: &str,
        project: Option<&str>,
        targets: Vec<JournalTarget>,
    ) -> LiveEvent {
        LiveEvent::Journal(vec![JournalEntry {
            v: 1,
            id: "id-1".into(),
            actor: JournalActor {
                id: actor.into(),
                ..JournalActor::default()
            },
            command: command.into(),
            project: project.map(str::to_owned),
            targets,
            ..JournalEntry::default()
        }])
    }

    fn cloud_svc_target(org: Option<&str>, svc: Option<&str>) -> JournalTarget {
        JournalTarget {
            kind: "cloud_service".into(),
            org_id: org.map(str::to_owned),
            service_id: svc.map(str::to_owned),
            ..JournalTarget::default()
        }
    }

    #[test]
    fn mapping_table_covers_every_row_and_actor_rule() {
        let inv = inv_fixture();
        let proj = PathBuf::from("/fixture/acme");
        let cloud_svc = TargetId::CloudService {
            org: ORG.into(),
            id: SVC.into(),
        };
        let local_ch = TargetId::LocalClickHouse {
            project: proj.clone(),
            name: "default".into(),
        };

        // 1. local clickhouse start/stop/stop-all/remove & local postgres ...
        for cmd in [
            "local clickhouse start",
            "local clickhouse stop",
            "local clickhouse stop-all",
            "local clickhouse remove",
            "local postgres start",
            "local postgres remove",
        ] {
            let ev = journal_event("agent:claude-code", cmd, Some("/fixture/acme"), vec![]);
            assert_eq!(
                derive(&ev, &inv),
                vec![
                    Derived::Refresh(RefreshKind::LocalProject(proj.clone())),
                    Derived::Refresh(RefreshKind::LocalGlobal),
                ],
                "{cmd}"
            );
        }

        // 2. .clickhouse/servers/*.json change -> LocalProject(P)
        assert_eq!(
            derive(&LiveEvent::ProjectMeta(proj.clone()), &inv),
            vec![Derived::Refresh(RefreshKind::LocalProject(proj.clone()))]
        );

        // 3. local install/use/remove & ~/.clickhouse/versions or default -> Versions
        for cmd in ["local install", "local use", "local remove"] {
            let ev = journal_event("human", cmd, None, vec![]);
            assert_eq!(derive(&ev, &inv), vec![Derived::Versions], "{cmd}");
        }
        assert_eq!(
            derive(&LiveEvent::GlobalMeta(GlobalChange::Versions), &inv),
            vec![Derived::Versions]
        );

        // 4. cloud clickhouse|ch|service create/delete -> CloudServices { org }
        for group in ["service", "clickhouse", "ch"] {
            for verb in ["create", "delete"] {
                let cmd = format!("cloud {group} {verb}");
                let ev = journal_event(
                    "agent:claude-code",
                    &cmd,
                    None,
                    vec![cloud_svc_target(Some(ORG), Some(SVC))],
                );
                assert_eq!(
                    derive(&ev, &inv),
                    vec![Derived::Refresh(RefreshKind::CloudServices {
                        org: ORG.into(),
                    })],
                    "{cmd}"
                );
            }
        }

        // 5. cloud clickhouse|ch|service start/stop/wake/scale/update/reset-password -> Refresh + Boost
        for group in ["service", "clickhouse", "ch"] {
            for verb in ["start", "stop", "wake", "scale", "update", "reset-password"] {
                let cmd = format!("cloud {group} {verb}");
                // Test inventory org resolution when org_id is omitted in the journal target.
                let ev = journal_event("ci", &cmd, None, vec![cloud_svc_target(None, Some(SVC))]);
                let kind = RefreshKind::CloudServices { org: ORG.into() };
                assert_eq!(
                    derive(&ev, &inv),
                    vec![
                        Derived::Refresh(kind.clone()),
                        Derived::Boost(kind, CLOUD_BOOST_SECS),
                    ],
                    "{cmd}"
                );
            }
        }

        // 6. cloud postgres|pg ... -> CloudPostgres { org }
        for cmd in ["cloud postgres create", "cloud pg restart"] {
            let ev = journal_event(
                "human",
                cmd,
                None,
                vec![JournalTarget {
                    kind: "cloud_postgres".into(),
                    postgres_id: Some(PG.into()),
                    ..JournalTarget::default()
                }],
            );
            assert_eq!(
                derive(&ev, &inv),
                vec![Derived::Refresh(RefreshKind::CloudPostgres {
                    org: ORG.into(),
                })],
                "{cmd}"
            );
        }

        // 7. cloud auth login/logout & tokens.json/credentials.json -> AuthStatus + CloudOrgs
        for cmd in ["cloud auth login", "cloud auth logout"] {
            let ev = journal_event("human", cmd, None, vec![]);
            assert_eq!(
                derive(&ev, &inv),
                vec![
                    Derived::AuthStatus,
                    Derived::Refresh(RefreshKind::CloudOrgs),
                ],
                "{cmd}"
            );
        }
        assert_eq!(
            derive(&LiveEvent::Auth, &inv),
            vec![
                Derived::AuthStatus,
                Derived::Refresh(RefreshKind::CloudOrgs),
            ]
        );
        assert_eq!(
            derive(&LiveEvent::GlobalMeta(GlobalChange::Auth), &inv),
            vec![
                Derived::AuthStatus,
                Derived::Refresh(RefreshKind::CloudOrgs),
            ]
        );

        // 8. cloud use & .clickhouse/context.json -> ContextChanged
        let use_ev = journal_event(
            "agent:claude-code",
            "cloud use",
            Some("/fixture/acme"),
            vec![],
        );
        assert_eq!(
            derive(&use_ev, &inv),
            vec![Derived::ContextChanged {
                project: proj.clone(),
            }]
        );
        assert_eq!(
            derive(&LiveEvent::ProjectContext(proj.clone()), &inv),
            vec![Derived::ContextChanged {
                project: proj.clone(),
            }]
        );

        // 9. cloud clickpipe ... -> PipesChanged { target }
        let pipe_ev = journal_event(
            "agent:codex",
            "cloud clickpipe create",
            None,
            vec![cloud_svc_target(None, Some(SVC))],
        );
        assert_eq!(
            derive(&pipe_ev, &inv),
            vec![Derived::PipesChanged {
                target: cloud_svc.clone(),
            }]
        );

        // 10. local client & cloud clickhouse|ch|service query -> SchemaCheck(target)
        let lc_ev = journal_event(
            "agent:claude-code",
            "local client",
            Some("/fixture/acme"),
            vec![],
        );
        assert_eq!(
            derive(&lc_ev, &inv),
            vec![Derived::SchemaCheck(local_ch.clone())]
        );

        for group in ["service", "clickhouse", "ch"] {
            let cmd = format!("cloud {group} query");
            let q_ev = journal_event(
                "agent:codex",
                &cmd,
                None,
                vec![cloud_svc_target(Some(ORG), Some(SVC))],
            );
            assert_eq!(
                derive(&q_ev, &inv),
                vec![Derived::SchemaCheck(cloud_svc.clone())],
                "{cmd}"
            );
        }

        // 11. DDL ingested -> SchemaChanged { target, databases }
        assert_eq!(
            derive(
                &LiveEvent::DdlIngested {
                    target: local_ch.clone(),
                    databases: vec!["b".into(), "a".into(), "b".into()],
                },
                &inv,
            ),
            vec![Derived::SchemaChanged {
                target: local_ch,
                databases: vec!["a".into(), "b".into()],
            }]
        );

        // 12. app:workbench is ALWAYS ignored (WB-010 jobs/callers already refresh).
        let own = journal_event(
            "app:workbench",
            "local clickhouse start",
            Some("/fixture/acme"),
            vec![],
        );
        assert!(derive(&own, &inv).is_empty());

        // 13. Unknown journal command -> nothing.
        let unknown = journal_event("agent:claude-code", "cloud saved-query list", None, vec![]);
        assert!(derive(&unknown, &inv).is_empty());
    }
}
