#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;
use std::time::Instant;

use wb_chctl::VecSink;
use wb_chctl::fake::{Scenario, scenarios_dir};
use wb_chctl::models::local_servers::{ServerEntry, ServerList};

use super::*;
use crate::model::Status;
use crate::target_id::TargetId;

fn acme() -> PathBuf {
    PathBuf::from("/home/user/acme")
}

fn fake(name: &str) -> Arc<FakeChctl> {
    let s = Scenario::load(&scenarios_dir().join(name)).expect("scenario");
    Arc::new(FakeChctl::new(s, VecSink::new()))
}

fn watched() -> Inventory {
    let mut inv = Inventory::default();
    inv.scheduler.watch(RefreshKind::LocalProject(acme()));
    inv.scheduler.watch(RefreshKind::LocalGlobal);
    inv.scheduler.watch(RefreshKind::CloudOrgs);
    inv
}

fn count(f: &FakeChctl, argv: &[&str]) -> usize {
    f.calls().iter().filter(|c| c.args == argv).count()
}

#[test]
fn m0_demo_lands_in_one_tick_and_repeats_are_quiet() {
    let f = fake("m0-demo.toml");
    let mut inv = watched();
    assert!(inv.prime(&f, 0.0));
    assert!(f.unmatched().is_empty(), "{:?}", f.unmatched());
    let names: Vec<_> = inv.store.iter().map(|t| t.display_name.as_str()).collect();
    assert_eq!(names.len(), 6, "{names:?}");
    for n in ["default", "dev", "analytics", "etl", "events"] {
        assert!(names.contains(&n), "{n} missing from {names:?}");
    }
    assert_eq!(inv.orgs.len(), 1);
    let pg = TargetId::LocalPostgres {
        project: acme(),
        key: "default-pg18".into(),
    };
    assert_eq!(inv.store.get(&pg).unwrap().status, Status::Running);
    // The global entry for acme/default is the project's own target.
    let d = TargetId::LocalClickHouse {
        project: acme(),
        name: "default".into(),
    };
    assert_eq!(
        inv.store.get(&d).unwrap().source,
        crate::model::Source::LocalClickHouseList
    );
    assert!(!inv.prime(&f, 0.1), "nothing due");
    assert!(!inv.prime(&f, 5.0), "same data again");
    assert_eq!(count(&f, &["local", "clickhouse", "list", "--json"]), 2);
    assert_eq!(count(&f, &["local", "postgres", "list", "--json"]), 2);
    assert_eq!(count(&f, &["cloud", "org", "list", "--json"]), 1);
    assert!(!inv.busy());
}

#[test]
fn every_invocation_runs_in_the_right_place() {
    let p = RefreshKind::LocalProject(acme());
    let lanes = p.lanes();
    let ch = invocation(&lanes[0], None).unwrap();
    assert_eq!(ch.args, ["local", "clickhouse", "list", "--json"]);
    assert_eq!(ch.cwd.as_deref(), Some(acme().as_path()));
    let pg = invocation(&lanes[1], None).unwrap();
    assert_eq!(pg.args, ["local", "postgres", "list", "--json"]);
    let home = PathBuf::from("/home/user/.clickhouse/workbench/home");
    let svc = RefreshKind::CloudServices { org: "o".into() };
    let s = invocation(&svc.lanes()[0], Some(&home)).unwrap();
    assert_eq!(
        s.args,
        ["cloud", "service", "list", "--org-id", "o", "--json"]
    );
    assert_eq!(s.cwd.as_deref(), Some(home.as_path()));
    assert!(invocation(&RefreshKind::Remote(uuid::Uuid::nil()).lanes()[0], None).is_none());
    // WB-012: the global list runs in the Cloud cwd, with its own 20 s timeout.
    let g = invocation(&RefreshKind::LocalGlobal.lanes()[0], Some(&home)).unwrap();
    assert_eq!(
        g.args,
        ["local", "clickhouse", "list", "--global", "--json"]
    );
    assert_eq!(g.cwd.as_deref(), Some(home.as_path()));
    assert_eq!(g.effective_timeout(), super::GLOBAL_TIMEOUT);
    for inv in [ch, pg, s, g] {
        assert!(!inv.mutating);
        assert!(!inv.args.iter().any(|a| a == "status"));
    }
}

#[test]
fn errors_scenario_marks_scopes_and_pauses_cloud() {
    let f = fake("errors.toml");
    let mut inv = watched();
    assert!(inv.prime(&f, 0.0), "health changed");
    let ch = Scope::LocalProject {
        project: acme(),
        engine: Engine::ClickHouse,
    };
    let pg = Scope::LocalProject {
        project: acme(),
        engine: Engine::Postgres,
    };
    assert!(matches!(inv.store.health(&ch), ScopeHealth::Stale { .. }));
    assert_eq!(
        inv.store.health(&pg),
        ScopeHealth::Stale {
            since: 0.0,
            code: "docker_unavailable".into()
        }
    );
    assert_eq!(
        inv.store.health(&Scope::LocalGlobal),
        ScopeHealth::Stale {
            since: 0.0,
            code: "timeout".into()
        }
    );
    assert_eq!(inv.orgs_health, ScopeHealth::AuthRequired);
    assert!(inv.scheduler.cloud_paused());
    // Backoff: the ClickHouse list isn't due again at 5 s, but is at 10 s.
    assert!(!inv.prime(&f, 5.0));
    assert_eq!(count(&f, &["local", "clickhouse", "list", "--json"]), 1);
    inv.prime(&f, 10.0);
    assert_eq!(count(&f, &["local", "clickhouse", "list", "--json"]), 2);
    assert_eq!(count(&f, &["cloud", "org", "list", "--json"]), 1, "paused");
}

#[test]
fn a_removed_org_takes_its_services_and_watch_with_it() {
    let f = fake("m0-demo.toml");
    let mut inv = watched();
    inv.prime(&f, 0.0);
    let org = inv.orgs[0].id.clone();
    let services = RefreshKind::CloudServices { org: org.clone() };
    assert!(inv.scheduler.is_watched(&services));
    let lane = RefreshKind::CloudOrgs.lanes().remove(0);
    inv.scheduler.refresh_now(&RefreshKind::CloudOrgs);
    inv.scheduler.due_lanes(1.0);
    let out = f
        .respond_now(&Invocation::new(["--version"]))
        .expect("version");
    inv.land(
        &lane,
        Ok(Output {
            stdout: "[]".into(),
            ..out
        }),
        1.0,
    );
    assert!(!inv.scheduler.is_watched(&services));
    assert!(inv.orgs.is_empty());
    assert!(
        inv.store
            .iter()
            .all(|t| !matches!(t.id, TargetId::CloudService { .. }))
    );
}

#[test]
fn a_decode_failure_keeps_the_data_and_marks_stale() {
    let f = fake("m0-demo.toml");
    let mut inv = watched();
    inv.prime(&f, 0.0);
    let n = inv.store.len();
    let lane = RefreshKind::LocalGlobal.lanes().remove(0);
    inv.scheduler.refresh_now(&RefreshKind::LocalGlobal);
    inv.scheduler.due_lanes(1.0);
    let out = f
        .respond_now(&Invocation::new(["--version"]))
        .expect("version");
    inv.land(
        &lane,
        Ok(Output {
            stdout: "not json".into(),
            ..out
        }),
        1.0,
    );
    assert_eq!(inv.store.len(), n);
    assert!(matches!(
        inv.store.health(&Scope::LocalGlobal),
        ScopeHealth::Stale { ref code, .. } if code == "decode"
    ));
}

fn big_list(n: usize) -> ServerList {
    ServerList {
        servers: (0..n)
            .map(|i| ServerEntry {
                name: format!("server-{i}"),
                running: i % 3 != 0,
                pid: Some(1000 + u32::try_from(i).unwrap()),
                version: Some("26.9.1.1312".into()),
                http_port: Some(8123),
                tcp_port: Some(9000),
                engine: "clickhouse".into(),
                ..ServerEntry::default()
            })
            .collect(),
        ..ServerList::default()
    }
}

/// 500 targets map and merge in under 2 ms, so `poll` stays far under 8 ms.
#[test]
#[cfg_attr(debug_assertions, ignore = "timing: run with --release")]
fn five_hundred_targets_map_and_apply_fast() {
    let l = big_list(500);
    let mut store = InventoryStore::new();
    let scope = Scope::LocalProject {
        project: acme(),
        engine: Engine::ClickHouse,
    };
    store.apply(Update {
        scope: scope.clone(),
        targets: map::local(&acme(), &l, 0.0),
        at: 0.0,
    });
    let mut best = f64::MAX;
    for i in 0..20 {
        let mut l = l.clone();
        l.servers[i].running = !l.servers[i].running;
        let start = Instant::now();
        let targets = map::local(&acme(), &l, 1.0);
        let c = store.apply(Update {
            scope: scope.clone(),
            targets,
            at: 1.0,
        });
        best = best.min(start.elapsed().as_secs_f64());
        assert!(!c.is_empty());
    }
    assert_eq!(store.len(), 500);
    assert!(best < 0.002, "500 targets took {:.3} ms", best * 1e3);
}

#[test]
fn five_hundred_targets_are_correct() {
    let l = big_list(500);
    let targets = map::local(&acme(), &l, 0.0);
    let mut store = InventoryStore::new();
    let c = store.apply(Update {
        scope: Scope::LocalProject {
            project: acme(),
            engine: Engine::ClickHouse,
        },
        targets,
        at: 0.0,
    });
    assert_eq!(c.added.len(), 500);
}
