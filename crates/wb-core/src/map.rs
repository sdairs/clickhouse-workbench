//! Pure mapping from chctl models to [`Target`]s, one function per source (WB-006's mapping
//! table). CHG-05 would replace the per-command state mapping with one vocabulary.

use std::path::{Path, PathBuf};

use wb_chctl::models::cloud_services::{CloudState, Service};
use wb_chctl::models::local_servers::{ServerEntry, ServerList};

use crate::model::{
    AppTime, Endpoint, Engine, Location, Protocol, Source, Status, Target, TargetFacts,
};
use crate::target_id::TargetId;

/// The host local servers listen on.
pub const LOCALHOST: &str = "localhost";

/// The targets of one project's `local clickhouse list` or `local postgres list` (cwd =
/// `project`). Entries of an unknown engine are skipped.
pub fn local(project: &Path, l: &ServerList, at: AppTime) -> Vec<Target> {
    l.servers
        .iter()
        .filter_map(|e| local_entry(project, e, at, None))
        .collect()
}

/// The targets of `local clickhouse list --global`: each entry's own `project`. Entries without
/// one are skipped.
pub fn local_global(l: &ServerList, at: AppTime) -> Vec<Target> {
    l.servers
        .iter()
        .filter_map(|e| {
            let project = PathBuf::from(e.project.as_deref()?);
            local_entry(&project, e, at, Some(Source::LocalGlobal))
        })
        .collect()
}

/// chctl's on-disk Postgres key, `<name>-pg<major>`: `("default", "postgres:17-alpine")` →
/// `default-pg17`. The major is the tag's leading digits, as chctl's `pg_major_from_tag`.
pub fn pg_key(name: &str, version: &str) -> String {
    let tag = version.strip_prefix("postgres:").unwrap_or(version);
    let major: String = tag.chars().take_while(char::is_ascii_digit).collect();
    format!("{name}-pg{major}")
}

fn local_entry(
    project: &Path,
    e: &ServerEntry,
    at: AppTime,
    source: Option<Source>,
) -> Option<Target> {
    let status = if e.running {
        Status::Running
    } else {
        Status::Stopped
    };
    let endpoint = |protocol, port| Endpoint {
        protocol,
        host: LOCALHOST.to_owned(),
        port,
        tls: false,
        username: None,
    };
    let (id, kind, version, endpoints, src) = match e.engine.as_str() {
        "clickhouse" => (
            TargetId::LocalClickHouse {
                project: project.to_owned(),
                name: e.name.clone(),
            },
            Engine::ClickHouse,
            e.version.clone(),
            e.http_port
                .map(|p| endpoint(Protocol::Http, p))
                .into_iter()
                .chain(e.tcp_port.map(|p| endpoint(Protocol::Native, p)))
                .collect(),
            Source::LocalClickHouseList,
        ),
        "postgres" => {
            let raw = e.version.as_deref().unwrap_or("");
            (
                TargetId::LocalPostgres {
                    project: project.to_owned(),
                    key: pg_key(&e.name, raw),
                },
                Engine::Postgres,
                e.version
                    .as_deref()
                    .map(|v| v.strip_prefix("postgres:").unwrap_or(v).to_owned()),
                e.tcp_port
                    .map(|p| endpoint(Protocol::Postgres, p))
                    .into_iter()
                    .collect(),
                Source::LocalPostgresList,
            )
        }
        _ => return None,
    };
    Some(Target {
        id,
        display_name: e.name.clone(),
        kind,
        location: Location::Local {
            project: project.to_owned(),
        },
        env: None,
        status,
        version,
        endpoints,
        facts: TargetFacts {
            pid: e.pid,
            ..TargetFacts::default()
        },
        last_refreshed: at,
        source: source.unwrap_or(src),
    })
}

/// One Cloud service from `service list` (`Source::CloudServiceList`). `None` for a service
/// that is gone (`terminated`, `softdeleted`): the merge then removes it.
pub fn cloud_service(org: &str, s: &Service, at: AppTime) -> Option<Target> {
    cloud_service_from(org, s, at, Source::CloudServiceList)
}

/// As [`cloud_service`], for `service get` (`Source::CloudServiceGet`).
pub fn cloud_service_get(org: &str, s: &Service, at: AppTime) -> Option<Target> {
    cloud_service_from(org, s, at, Source::CloudServiceGet)
}

fn cloud_service_from(org: &str, s: &Service, at: AppTime, source: Source) -> Option<Target> {
    let mut facts = TargetFacts {
        replicas: s.num_replicas,
        replicas_range: s.min_replicas.zip(s.max_replicas),
        memory_gb: s.min_replica_memory_gb.zip(s.max_replica_memory_gb),
        profile: s.profile.clone(),
        idle_scaling: s.idle_scaling,
        idle_timeout_min: s.idle_timeout_minutes,
        read_only: s.is_readonly,
        cloud_tags: cloud_tags(s),
        cloud_state: match &s.state {
            CloudState::Missing => None,
            st => Some(st.as_str().to_owned()),
        },
        warehouse: s.data_warehouse_id.clone(),
        primary: s.is_primary,
        ..TargetFacts::default()
    };
    let status = match &s.state {
        CloudState::Running => Status::Running,
        CloudState::Stopped => Status::Stopped,
        CloudState::Starting => Status::Starting,
        CloudState::Stopping => Status::Stopping,
        CloudState::Idle => Status::Idle,
        CloudState::Awaking => Status::Awaking,
        CloudState::Provisioning => Status::Provisioning,
        CloudState::PartiallyRunning | CloudState::Degraded => Status::Degraded,
        CloudState::Failed => Status::Failed,
        CloudState::Terminating | CloudState::Softdeleting => {
            facts.lifecycle = Some(s.state.as_str().to_owned());
            Status::Stopping
        }
        CloudState::Terminated | CloudState::Softdeleted => return None,
        CloudState::Other(raw) => {
            facts.raw_state = Some(raw.clone());
            Status::Unknown
        }
        CloudState::Missing => Status::Unknown,
    };
    let endpoints = s
        .endpoints
        .iter()
        .filter_map(|e| {
            let protocol = match e.protocol.as_str() {
                "https" => Protocol::Https,
                "nativesecure" => Protocol::NativeTls,
                "mysql" => Protocol::MySql,
                _ => return None,
            };
            Some(Endpoint {
                protocol,
                host: e.host.clone(),
                port: e.port,
                tls: true,
                username: e.username.clone(),
            })
        })
        .collect();
    Some(Target {
        id: TargetId::CloudService {
            org: org.to_owned(),
            id: s.id.clone(),
        },
        display_name: s.name.clone(),
        kind: Engine::ClickHouse,
        location: Location::Cloud {
            provider: s.provider.clone(),
            region: s.region.clone(),
        },
        env: None,
        status,
        version: s.clickhouse_version.clone(),
        endpoints,
        facts,
        last_refreshed: at,
        source,
    })
}

/// `tags[]{ key, value }`; entries without a key are skipped.
fn cloud_tags(s: &Service) -> Vec<(String, String)> {
    s.tags
        .iter()
        .filter(|t| !t.key.is_empty())
        .map(|t| (t.key.clone(), t.value.clone()))
        .collect()
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use wb_chctl::models::cloud_services::ServiceEndpoint;

    fn fixture<T: serde::de::DeserializeOwned>(name: &str) -> T {
        let p = wb_chctl::fake::fixtures_dir().join("chctl").join(name);
        wb_chctl::decode(&std::fs::read_to_string(p).expect("read")).expect("decode")
    }

    fn acme() -> PathBuf {
        PathBuf::from("/home/user/acme")
    }

    #[test]
    fn local_clickhouse_running_and_stopped() {
        let l: ServerList = fixture("local-clickhouse-list.populated.json");
        let t = local(&acme(), &l, 1.5);
        assert_eq!(t.len(), 2);
        let d = &t[0];
        assert_eq!(
            d.id,
            TargetId::LocalClickHouse {
                project: acme(),
                name: "default".into()
            }
        );
        assert_eq!((d.kind, d.status), (Engine::ClickHouse, Status::Running));
        assert_eq!(d.source, Source::LocalClickHouseList);
        assert_eq!(d.location, Location::Local { project: acme() });
        assert_eq!(d.facts.pid, Some(4242));
        assert_eq!(d.version.as_deref(), Some("26.9.1.1312"));
        assert_eq!(d.last_refreshed, 1.5);
        assert_eq!(d.env, None);
        let eps: Vec<_> = d
            .endpoints
            .iter()
            .map(|e| (e.protocol, e.host.as_str(), e.port, e.tls))
            .collect();
        assert_eq!(
            eps,
            [
                (Protocol::Http, LOCALHOST, 8123, false),
                (Protocol::Native, LOCALHOST, 9000, false)
            ]
        );
        let dev = &t[1];
        assert_eq!(dev.status, Status::Stopped);
        assert!(dev.endpoints.is_empty());
        assert_eq!((dev.facts.pid, dev.version.as_deref()), (None, None));
    }

    #[test]
    fn local_postgres_uses_the_disk_key_and_bare_version() {
        let l: ServerList = fixture("local-postgres-list.populated.json");
        let t = local(&acme(), &l, 0.0);
        let pg = &t[0];
        assert_eq!(
            pg.id,
            TargetId::LocalPostgres {
                project: acme(),
                key: "default-pg18".into()
            }
        );
        assert_eq!(pg.display_name, "default");
        assert_eq!((pg.kind, pg.status), (Engine::Postgres, Status::Running));
        assert_eq!(pg.version.as_deref(), Some("18"));
        assert_eq!(pg.source, Source::LocalPostgresList);
        assert_eq!(pg.endpoints.len(), 1);
        assert_eq!(
            (pg.endpoints[0].protocol, pg.endpoints[0].port),
            (Protocol::Postgres, 5432)
        );
        let mut stopped = l.clone();
        stopped.servers[0].running = false;
        assert_eq!(local(&acme(), &stopped, 0.0)[0].status, Status::Stopped);
    }

    #[test]
    fn unknown_engines_are_skipped() {
        let mut l: ServerList = fixture("local-clickhouse-list.populated.json");
        l.servers[0].engine = "duckdb".into();
        assert_eq!(local(&acme(), &l, 0.0).len(), 1);
    }

    #[test]
    fn global_uses_each_entrys_project() {
        let l: ServerList = fixture("local-clickhouse-list-global.populated.json");
        let t = local_global(&l, 0.0);
        assert_eq!(t[0].source, Source::LocalGlobal);
        assert_eq!(
            t[0].id,
            TargetId::LocalClickHouse {
                project: acme(),
                name: "default".into()
            }
        );
        let mut no_project = l.clone();
        no_project.servers[0].project = None;
        assert!(local_global(&no_project, 0.0).is_empty());
    }

    #[test]
    fn pg_key_takes_the_major() {
        assert_eq!(pg_key("default", "postgres:17"), "default-pg17");
        assert_eq!(pg_key("default", "postgres:17-alpine"), "default-pg17");
        assert_eq!(pg_key("app", "postgres:18.1"), "app-pg18");
        assert_eq!(pg_key("app", "18-bookworm"), "app-pg18");
    }

    fn service(state: &str) -> Service {
        let mut s: Service = fixture("cloud-service-get.running.json");
        s.state = CloudState::parse(state);
        s
    }

    #[test]
    fn cloud_status_table() {
        for (state, status) in [
            ("running", Status::Running),
            ("stopped", Status::Stopped),
            ("starting", Status::Starting),
            ("stopping", Status::Stopping),
            ("idle", Status::Idle),
            ("awaking", Status::Awaking),
            ("provisioning", Status::Provisioning),
            ("partially_running", Status::Degraded),
            ("degraded", Status::Degraded),
            ("failed", Status::Failed),
        ] {
            let t = cloud_service("o", &service(state), 0.0).expect(state);
            assert_eq!(t.status, status, "{state}");
            assert_eq!(
                (t.facts.lifecycle.clone(), t.facts.raw_state.clone()),
                (None, None)
            );
            assert_eq!(t.facts.cloud_state.as_deref(), Some(state));
        }
        for state in ["terminating", "softdeleting"] {
            let t = cloud_service("o", &service(state), 0.0).expect(state);
            assert_eq!(t.status, Status::Stopping);
            assert_eq!(t.facts.lifecycle.as_deref(), Some(state));
        }
        for state in ["terminated", "softdeleted"] {
            assert!(
                cloud_service("o", &service(state), 0.0).is_none(),
                "{state}"
            );
        }
        let t = cloud_service("o", &service("hibernating"), 0.0).expect("other");
        assert_eq!(t.status, Status::Unknown);
        assert_eq!(t.facts.raw_state.as_deref(), Some("hibernating"));
        assert_eq!(t.facts.cloud_state.as_deref(), Some("hibernating"));
        let mut missing = service("running");
        missing.state = CloudState::Missing;
        let t = cloud_service("o", &missing, 0.0).expect("missing");
        assert_eq!((t.status, t.facts.cloud_state), (Status::Unknown, None));
    }

    #[test]
    fn cloud_facts_endpoints_and_location() {
        let s: Service = fixture("cloud-service-get.running.json");
        let t = cloud_service("org-1", &s, 2.0).expect("target");
        assert_eq!(
            t.id,
            TargetId::CloudService {
                org: "org-1".into(),
                id: "00000000-0000-4000-8000-000000000004".into()
            }
        );
        assert_eq!(t.display_name, "events");
        assert_eq!(t.source, Source::CloudServiceList);
        assert_eq!(
            t.location,
            Location::Cloud {
                provider: "aws".into(),
                region: "eu-west-1".into()
            }
        );
        assert_eq!(t.version.as_deref(), Some("25.10.1.6"));
        assert_eq!(
            t.facts,
            TargetFacts {
                replicas: Some(3),
                replicas_range: Some((3, 3)),
                memory_gb: Some((8.0, 16.0)),
                idle_scaling: Some(false),
                idle_timeout_min: Some(5.0),
                read_only: Some(false),
                cloud_state: Some("running".into()),
                warehouse: Some("00000000-0000-4000-8000-000000000004".into()),
                primary: Some(true),
                ..TargetFacts::default()
            }
        );
        let protos: Vec<_> = t
            .endpoints
            .iter()
            .map(|e| (e.protocol, e.port, e.tls))
            .collect();
        assert_eq!(
            protos,
            [
                (Protocol::NativeTls, 9440, true),
                (Protocol::Https, 8443, true)
            ]
        );
        assert_eq!(t.endpoints[0].username.as_deref(), Some("default"));
        assert_eq!(
            cloud_service_get("org-1", &s, 2.0).map(|t| t.source),
            Some(Source::CloudServiceGet)
        );
    }

    #[test]
    fn mysql_endpoints_map_and_unknown_protocols_are_dropped() {
        let mut s = service("running");
        s.endpoints = vec![
            ServiceEndpoint {
                protocol: "mysql".into(),
                host: "h.host.example".into(),
                port: 3306,
                ..ServiceEndpoint::default()
            },
            ServiceEndpoint {
                protocol: "grpc".into(),
                ..ServiceEndpoint::default()
            },
        ];
        let t = cloud_service("o", &s, 0.0).expect("target");
        assert_eq!(t.endpoints.len(), 1);
        assert_eq!(t.endpoints[0].protocol, Protocol::MySql);
    }

    #[test]
    fn no_mapped_facts_carry_a_tier() {
        // A `tier` in the JSON (a build with `deprecated-fields`) lands in `extra`, never in facts.
        let mut s = service("running");
        s.extra.insert("tier".into(), "production".into());
        let t = cloud_service("o", &s, 0.0).expect("target");
        let shown = format!("{:?}", t.facts);
        assert!(
            !shown.contains("tier") && !shown.contains("production"),
            "{shown}"
        );
    }

    #[test]
    fn cloud_tags_are_mapped() {
        let s: Service = wb_chctl::decode(
            r#"{"id": "s1", "name": "a", "state": "running",
                "tags": [{"key": "Environment", "value": "production"}, {"key": "team"}, {"bad": 1}]}"#,
        )
        .expect("decode");
        let t = cloud_service("o", &s, 0.0).expect("target");
        assert_eq!(
            t.facts.cloud_tags,
            [
                ("Environment".to_owned(), "production".to_owned()),
                ("team".to_owned(), String::new())
            ]
        );
    }

    #[test]
    fn warehouse_membership_is_mapped() {
        let s: Service = wb_chctl::decode(
            r#"{"id": "s2", "name": "b", "state": "partially_running",
                "dataWarehouseId": "w1", "isPrimary": false, "isReadonly": true}"#,
        )
        .expect("decode");
        let t = cloud_service("o", &s, 0.0).expect("target");
        assert_eq!(t.status, Status::Degraded);
        assert_eq!(t.facts.cloud_state.as_deref(), Some("partially_running"));
        assert_eq!(
            (
                t.facts.warehouse.as_deref(),
                t.facts.primary,
                t.facts.read_only
            ),
            (Some("w1"), Some(false), Some(true))
        );
    }
}
