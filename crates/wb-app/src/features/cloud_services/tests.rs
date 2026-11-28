#![allow(clippy::expect_used, clippy::unwrap_used)]
//! WB-017's unit and `rune::Runtime` tests, on the `cloud-service*` scenarios with the inline
//! driver.

use std::collections::BTreeSet;
use std::path::PathBuf;

use rune::{Env, Runtime};
use wb_chctl::models::cloud_orgs::Org;
use wb_chctl::models::cloud_services::Service;
use wb_core::{
    Engine, Inventory, Lane, Location, RefreshKind, Scope, Source, Status, Target, TargetFacts,
    TargetId, Update,
};

use super::scenes::{self, ORG, ORG_B, PROD_EU, READER, STAGING};
use super::*;

const DT: f64 = 1.0 / 60.0;

fn fixture<T: serde::de::DeserializeOwned>(name: &str) -> T {
    let p = wb_chctl::fake::fixtures_dir().join("chctl").join(name);
    wb_chctl::decode(&std::fs::read_to_string(p).expect("read")).expect("decode")
}

fn target(status: Status, state: Option<&str>) -> Target {
    Target {
        id: TargetId::CloudService {
            org: "o".into(),
            id: "s".into(),
        },
        display_name: "svc".into(),
        kind: Engine::ClickHouse,
        location: Location::Cloud {
            provider: "aws".into(),
            region: "eu-west-1".into(),
        },
        env: None,
        status,
        version: Some("25.8.1.8909".into()),
        endpoints: Vec::new(),
        facts: TargetFacts {
            cloud_state: state.map(str::to_owned),
            ..TargetFacts::default()
        },
        last_refreshed: 0.0,
        source: Source::CloudServiceList,
    }
}

#[test]
fn row_detail_follows_the_table() {
    let d = |st: Status, s: Option<&str>| rows::row_detail(&target(st, s));
    assert_eq!(d(Status::Running, Some("running")), "25.8");
    assert_eq!(d(Status::Idle, Some("idle")), "idle");
    assert_eq!(d(Status::Awaking, Some("awaking")), "awaking");
    assert_eq!(d(Status::Starting, Some("starting")), "starting");
    assert_eq!(d(Status::Stopping, Some("stopping")), "stopping");
    assert_eq!(
        d(Status::Provisioning, Some("provisioning")),
        "provisioning"
    );
    assert_eq!(d(Status::Stopped, Some("stopped")), "stopped");
    assert_eq!(
        d(Status::Degraded, Some("partially_running")),
        "partially_running"
    );
    assert_eq!(d(Status::Degraded, Some("degraded")), "degraded");
    assert_eq!(d(Status::Failed, Some("failed")), "failed");
    for state in ["terminating", "softdeleting"] {
        let mut t = target(Status::Stopping, Some(state));
        t.facts.lifecycle = Some(state.into());
        assert_eq!(rows::row_detail(&t), "deleting", "{state}");
    }
    // Missing state: Unknown with no detail; any other string: shown verbatim.
    assert_eq!(d(Status::Unknown, None), "");
    let mut other = target(Status::Unknown, Some("hibernating"));
    other.facts.raw_state = Some("hibernating".into());
    assert_eq!(rows::row_detail(&other), "hibernating");
    // A running service without a version says nothing; a read-only secondary says so.
    let mut bare = target(Status::Running, Some("running"));
    bare.version = None;
    assert_eq!(rows::row_detail(&bare), "");
    let mut ro = target(Status::Running, Some("running"));
    ro.facts.read_only = Some(true);
    assert_eq!(rows::row_detail_at(&ro, 1), "25.8 · read-only");
    assert_eq!(rows::row_detail_at(&ro, 0), "25.8");
}

#[test]
fn terminated_services_are_removed_and_mapped_rows_match_the_table() {
    let list: Vec<Service> = fixture("cloud-service-list.mixed.json");
    let t: Vec<Target> = list
        .iter()
        .filter_map(|s| wb_core::map::cloud_service(ORG, s, 0.0))
        .collect();
    let details: Vec<String> = t.iter().map(rows::row_detail).collect();
    assert_eq!(
        details,
        [
            "25.8",
            "25.8",
            "idle",
            "stopped",
            "provisioning",
            "hibernating"
        ]
    );
    let mut gone = list[0].clone();
    gone.state = wb_chctl::models::cloud_services::CloudState::Terminated;
    assert!(wb_core::map::cloud_service(ORG, &gone, 0.0).is_none());
}

#[test]
fn warehouse_members_sit_under_their_primary() {
    let list: Vec<Service> = fixture("cloud-service-list.mixed.json");
    let t: Vec<Target> = list
        .iter()
        .filter_map(|s| wb_core::map::cloud_service(ORG, s, 0.0))
        .collect();
    let order: Vec<(u8, &str)> = rows::ordered(t.iter(), ORG)
        .into_iter()
        .map(|(d, t)| (d, t.display_name.as_str()))
        .collect();
    assert_eq!(
        order,
        [
            (0, "archive"),
            (0, "legacy"),
            (0, "new-ingest"),
            (0, "prod-eu"),
            (1, "prod-eu-reader"),
            (0, "staging"),
        ]
    );
    // Another org's services never show.
    assert!(rows::ordered(t.iter(), "other").is_empty());
}

#[test]
fn two_org_fixture_decodes() {
    let orgs: Vec<Org> = fixture("cloud-org-list.two.json");
    let ids: Vec<&str> = orgs.iter().map(|o| o.id.as_str()).collect();
    assert_eq!(ids, [ORG, ORG_B]);
    assert_eq!(orgs[1].name, "Beta Labs");
}

#[test]
fn poll_interval_is_fast_only_while_transitional() {
    for st in rows::TRANSITIONAL {
        assert_eq!(page::poll_interval(Some(st)), page::FAST_POLL, "{st}");
    }
    for st in ["running", "idle", "stopped", "failed", "hibernating"] {
        assert_eq!(page::poll_interval(Some(st)), page::SLOW_POLL, "{st}");
    }
    assert_eq!(page::poll_interval(None), page::SLOW_POLL);
    assert_eq!(
        page::get_command(ORG, STAGING),
        format!("clickhousectl cloud service get {STAGING} --org-id {ORG} --json")
    );
}

fn inventory_with(status: Status, state: &str) -> Inventory {
    let mut inv = Inventory::default();
    inv.orgs = vec![Org {
        id: "o".into(),
        name: "O".into(),
        ..Org::default()
    }];
    inv.scheduler
        .watch(RefreshKind::CloudServices { org: "o".into() });
    set_state(&mut inv, status, state);
    inv
}

fn set_state(inv: &mut Inventory, status: Status, state: &str) {
    inv.store.apply(Update {
        scope: Scope::CloudOrg("o".into()),
        targets: vec![target(status, Some(state))],
        at: 0.0,
    });
}

fn services_interval(inv: &Inventory, now: f64) -> f64 {
    let lane = Lane {
        kind: RefreshKind::CloudServices { org: "o".into() },
        engine: None,
    };
    inv.scheduler.interval(&lane, now).expect("watched")
}

#[test]
fn a_transitional_state_boosts_the_org_until_none_remains() {
    let mut inv = inventory_with(Status::Running, "running");
    let mut boosted = BTreeSet::new();
    orgs::sync_boosts(&mut inv, &mut boosted, 0.0);
    assert!(boosted.is_empty());
    assert_eq!(services_interval(&inv, 1.0), 30.0);

    set_state(&mut inv, Status::Awaking, "awaking");
    orgs::sync_boosts(&mut inv, &mut boosted, 1.0);
    assert!(boosted.contains("o"));
    let i = services_interval(&inv, 2.0);
    assert!((2.0..=5.0).contains(&i), "boosted to {i}");

    // Staying transitional keeps it boosted without restarting it.
    orgs::sync_boosts(&mut inv, &mut boosted, 3.0);
    assert!(services_interval(&inv, 3.0) <= 5.0);

    set_state(&mut inv, Status::Running, "running");
    orgs::sync_boosts(&mut inv, &mut boosted, 10.0);
    assert!(boosted.is_empty());
    assert_eq!(services_interval(&inv, 11.0), 30.0);
}

#[test]
fn the_org_list_runs_every_ten_minutes() {
    let mut inv = Inventory::default();
    orgs::set_cadence(&mut inv);
    inv.scheduler.watch(RefreshKind::CloudOrgs);
    let lane = Lane {
        kind: RefreshKind::CloudOrgs,
        engine: None,
    };
    assert_eq!(inv.scheduler.interval(&lane, 0.0), Some(orgs::ORG_INTERVAL));
}

fn runtime_on(apply: fn(&mut AppState)) -> Runtime<AppState> {
    let mut s = AppState::default();
    apply(&mut s);
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    rt.frame(DT);
    rt
}

fn has(rt: &Runtime<AppState>, key: &str) -> bool {
    rt.elements().iter().any(|e| e.key.as_deref() == Some(key))
}

fn label(rt: &Runtime<AppState>, key: &str) -> Option<String> {
    let els = rt.elements();
    let e = els.iter().find(|e| e.key.as_deref() == Some(key))?;
    Some(
        e.label
            .clone()
            .or_else(|| e.text.clone())
            .unwrap_or_default(),
    )
}

fn row_key(id: &str) -> String {
    crate::features::sidebar_v2::projects_section::cloud_row_key(&scenes::service(id))
}

#[test]
fn every_cloud_call_passes_org_id_and_runs_in_the_cloud_cwd() {
    let rt = runtime_on(scenes::overview_running);
    let s = &rt.state;
    let fake = s.services.fake().expect("fake").clone();
    let cwd = crate::features::cloud_auth::cloud_cwd(s).expect("cwd");
    assert_eq!(cwd, PathBuf::from(scenes::PROJECT));
    let cloud: Vec<_> = fake
        .calls()
        .into_iter()
        .filter(|c| c.args.first().map(String::as_str) == Some("cloud"))
        .collect();
    let lists: Vec<_> = cloud
        .iter()
        .filter(|c| c.args[..3] == ["cloud", "service", "list"])
        .collect();
    let gets: Vec<_> = cloud
        .iter()
        .filter(|c| c.args[..3] == ["cloud", "service", "get"])
        .collect();
    assert!(!lists.is_empty() && !gets.is_empty());
    for c in lists.iter().chain(gets.iter()) {
        let at = c
            .args
            .iter()
            .position(|a| a == "--org-id")
            .expect("--org-id");
        assert_eq!(c.args[at + 1], ORG, "{:?}", c.args);
        assert_eq!(c.args.last().map(String::as_str), Some("--json"));
        assert_eq!(c.cwd.as_deref(), Some(cwd.as_path()), "{:?}", c.args);
    }
    assert_eq!(gets[0].args, page::get_args(ORG, PROD_EU));
    for c in &cloud {
        assert_eq!(c.cwd.as_deref(), Some(cwd.as_path()), "{:?}", c.args);
    }
    assert!(fake.unmatched().is_empty(), "{:?}", fake.unmatched());
}

#[test]
fn the_mixed_rows_keep_their_keys_and_indent_the_secondary() {
    let mut rt = runtime_on(scenes::mixed);
    assert!(has(&rt, &row_key(PROD_EU)));
    // The labels: the secondary's starts one indent further in.
    let left = |id: &str| {
        let path = format!("{}/label", rune::path_segment(&row_key(id)));
        rt.elements()
            .iter()
            .find(|e| e.path.ends_with(&path))
            .map(|e| e.rect[0])
            .expect("label")
    };
    let (px, rx) = (left(PROD_EU), left(READER));
    assert!(rx > px, "{rx} vs {px}");
    // A refresh with the same data keeps every row (merge by id).
    let before: Vec<String> = rt
        .elements()
        .iter()
        .filter_map(|e| e.key.clone())
        .filter(|k| {
            k.starts_with("sidebar-v2/cloud/cloud-service:")
                && !k.contains("/env")
                && !k.ends_with("/dot")
        })
        .collect();
    for _ in 0..(31.0 / DT) as usize {
        rt.frame(DT);
    }
    let after: Vec<String> = rt
        .elements()
        .iter()
        .filter_map(|e| e.key.clone())
        .filter(|k| {
            k.starts_with("sidebar-v2/cloud/cloud-service:")
                && !k.contains("/env")
                && !k.ends_with("/dot")
        })
        .collect();
    assert_eq!(before, after);
    assert_eq!(before.len(), 6);
}

#[test]
fn double_clicking_a_row_opens_one_page_per_service() {
    let mut rt = runtime_on(scenes::mixed);
    let key = row_key(STAGING);
    for _ in 0..2 {
        let (x, y) = rt.find(&key).expect("row");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(DT);
        rt.frame(DT);
    }
    let s = &rt.state;
    assert_eq!(s.shell.tabs.len(), 1, "one tab per service");
    assert_eq!(s.cloud_services.pages.len(), 1);
    assert!(has(&rt, &page::page_key(&scenes::service(STAGING))));
    assert_eq!(
        label(&rt, "cloud_services/page/pill").as_deref(),
        Some("idle")
    );
}

#[test]
fn a_deleted_service_leaves_the_sidebar_and_the_page_says_so() {
    let mut rt = runtime_on(scenes::gone);
    rt.frame(DT);
    assert!(has(&rt, "cloud_services/page/gone"));
    assert!(!has(&rt, &row_key(STAGING)), "the row is removed");
    assert!(
        rt.state
            .inventory
            .store
            .get(&scenes::service(STAGING))
            .is_none()
    );
    assert!(has(&rt, &row_key(PROD_EU)), "other rows stay");
    // Close closes the tab.
    let (x, y) = rt.find("cloud_services/page/gone/close").expect("close");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(DT);
    rt.frame(DT);
    assert!(rt.state.shell.tabs.is_empty());
    assert!(rt.state.cloud_services.pages.is_empty());
}

#[test]
fn waking_polls_every_five_seconds_until_running() {
    let mut rt = runtime_on(scenes::awaking_start);
    let fake = rt.state.services.fake().expect("fake").clone();
    let gets = || {
        fake.calls()
            .into_iter()
            .filter(|c| c.args[..3] == ["cloud", "service", "get"])
            .count()
    };
    assert_eq!(gets(), 1);
    assert_eq!(
        label(&rt, "cloud_services/page/pill").as_deref(),
        Some("idle")
    );
    // Idle: nothing for 30 s.
    for _ in 0..(10.0 / DT) as usize {
        rt.frame(DT);
    }
    assert_eq!(gets(), 1, "idle polls every 30 s");
    // The person refreshes: awaking, then 5 s polls.
    let (x, y) = rt.find("cloud_services/page/refresh").expect("refresh");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(DT);
    rt.frame(DT);
    assert_eq!(gets(), 2);
    assert_eq!(
        label(&rt, "cloud_services/page/pill").as_deref(),
        Some("awaking")
    );
    let row = label(&rt, &row_key(STAGING)).unwrap_or_default();
    assert!(row.starts_with("staging"), "{row}");
    for _ in 0..(4.5 / DT) as usize {
        rt.frame(DT);
    }
    assert_eq!(gets(), 2, "not before 5 s");
    for _ in 0..(1.0 / DT) as usize {
        rt.frame(DT);
    }
    assert_eq!(gets(), 3, "5 s while awaking");
    for _ in 0..(5.5 / DT) as usize {
        rt.frame(DT);
    }
    assert_eq!(gets(), 4);
    assert_eq!(
        label(&rt, "cloud_services/page/pill").as_deref(),
        Some("running")
    );
    // Running: back to 30 s.
    for _ in 0..(10.0 / DT) as usize {
        rt.frame(DT);
    }
    assert_eq!(gets(), 4);
}

#[test]
fn a_failing_get_backs_off_to_the_cloud_cap_and_resets() {
    let cap = wb_core::Cadence::default().cloud_backoff_cap;
    assert_eq!(page::backoff_interval(page::FAST_POLL, 0, cap), 5.0);
    assert_eq!(page::backoff_interval(page::FAST_POLL, 1, cap), 10.0);
    assert_eq!(page::backoff_interval(page::FAST_POLL, 3, cap), 40.0);
    assert_eq!(page::backoff_interval(page::FAST_POLL, 10, cap), cap);
    assert_eq!(page::backoff_interval(page::SLOW_POLL, 2, cap), 120.0);
    assert_eq!(page::backoff_interval(page::SLOW_POLL, u32::MAX, cap), cap);
}

#[test]
fn a_failed_get_counts_failures_and_success_resets_them() {
    let mut rt = runtime_on(|s| {
        scenes::on(s, "cloud-service-deleted");
        page::open(s, &scenes::service(PROD_EU));
    });
    rt.frame(DT);
    let failures = |rt: &Runtime<AppState>| {
        rt.state
            .cloud_services
            .pages
            .values()
            .map(|p| p.failures)
            .max()
            .unwrap_or(0)
    };
    assert_eq!(failures(&rt), 1, "rate_limited counts");
    let mut rt = runtime_on(scenes::overview_running);
    rt.frame(DT);
    assert_eq!(failures(&rt), 0, "a good get resets");
}

fn page_gets(fake: &wb_chctl::FakeChctl) -> usize {
    fake.calls()
        .into_iter()
        .filter(|c| c.args[..3] == ["cloud", "service", "get"])
        .count()
}

fn run_for(rt: &mut Runtime<AppState>, secs: f64) {
    for _ in 0..(secs / DT) as usize {
        rt.frame(DT);
    }
}

#[test]
fn the_page_poll_holds_while_hidden_or_cloud_paused() {
    let mut rt = runtime_on(scenes::overview_running);
    let fake = rt.state.services.fake().expect("fake").clone();
    // Only the page's own poll from here: headless `services` would reset the visibility.
    rt.poll = Some(page::poll);
    let n = page_gets(&fake);
    assert!(n >= 1);
    rt.state
        .inventory
        .scheduler
        .set_visibility(wb_core::Visibility::Hidden, 0.0);
    run_for(&mut rt, 40.0);
    assert_eq!(page_gets(&fake), n, "no get while hidden");
    rt.state
        .inventory
        .scheduler
        .set_visibility(wb_core::Visibility::Focused, 40.0);
    rt.frame(DT);
    rt.frame(DT);
    assert_eq!(page_gets(&fake), n + 1, "visible again: a get at once");

    // Exit 4 on a Cloud lane pauses Cloud refresh.
    let sched = &mut rt.state.inventory.scheduler;
    let lane = sched
        .kinds()
        .into_iter()
        .find(RefreshKind::is_cloud)
        .and_then(|k| k.lanes().into_iter().next())
        .expect("a cloud lane");
    let auth = wb_chctl::ChctlError::AuthRequired {
        code: "auth_required".into(),
        message: "sign in".into(),
    };
    sched.completed_lane(&lane, Err(&auth), 40.0);
    assert!(sched.cloud_paused());
    run_for(&mut rt, 40.0);
    assert_eq!(page_gets(&fake), n + 1, "no get while Cloud is paused");
    rt.state.inventory.scheduler.resume_cloud();
    rt.frame(DT);
    rt.frame(DT);
    assert_eq!(page_gets(&fake), n + 2, "resume_cloud: a get at once");
}

#[test]
fn a_failed_get_keeps_the_page_and_shows_the_code() {
    let mut rt = runtime_on(|s| {
        scenes::on(s, "cloud-service-deleted");
        page::open(s, &scenes::service(PROD_EU));
    });
    rt.frame(DT);
    let err = label(&rt, "cloud_services/page/error").unwrap_or_default();
    assert!(err.contains("rate_limited"), "{err}");
    assert!(!has(&rt, "cloud_services/page/gone"));
    assert!(has(&rt, &row_key(PROD_EU)));
}

#[test]
fn the_stale_org_keeps_its_rows_with_a_footer() {
    let mut rt = runtime_on(scenes::stale);
    rt.frame(DT);
    let s = &rt.state;
    assert!(matches!(
        s.inventory.store.health(&Scope::CloudOrg(ORG.into())),
        wb_core::ScopeHealth::Stale { .. }
    ));
    let pid = wb_core::projects::project_id(std::path::Path::new(scenes::PROJECT));
    assert!(has(&rt, &format!("sidebar-v2/project/{pid}/cloud/stale")));
    assert!(has(&rt, &row_key(PROD_EU)));
    let ins = label(&rt, "shell/inspector/title").unwrap_or_default();
    assert!(ins.contains("Acme Example"), "{ins}");
}

#[test]
fn overview_lines() {
    let s: Service = fixture("cloud-service-get.prod-eu.json");
    assert_eq!(
        overview::scaling_lines(&s),
        [
            "Autoscaling: vertical",
            "3 replicas × 16–32 GiB",
            "Profile: v1-default",
            "Now: 3 replicas × 24–32 GiB",
            "Scaling schedule set",
        ]
    );
    assert_eq!(overview::idle_line(&s), "Idle scaling off · never idles");
    let mut h = s.clone();
    h.autoscaling_mode = Some("horizontal".into());
    (h.min_replicas, h.max_replicas, h.replica_memory_gb) = (Some(2), Some(6), Some(8.0));
    h.profile = None;
    h.current_scaling = None;
    h.scaling_schedule = None;
    assert_eq!(
        overview::scaling_lines(&h),
        ["Autoscaling: horizontal", "2–6 replicas × 8 GiB"]
    );
    let idle: Service = fixture("cloud-service-get.staging-idle.json");
    assert_eq!(
        overview::idle_line(&idle),
        "Idle scaling on · idles after 10 min"
    );
    assert_eq!(
        overview::created_line("2026-03-04T09:30:00Z"),
        "2026-03-04 09:30 UTC"
    );
    assert_eq!(overview::created_line("yesterday"), "yesterday");
    assert_eq!(
        overview::https_url(&s.endpoints[0]).as_deref(),
        Some("https://prod-eu.eu-west-1.aws.example.invalid:8443")
    );
    assert_eq!(overview::https_url(&s.endpoints[1]), None);
    assert_eq!(overview::age(75.0), "1 min ago");
    assert_eq!(overview::age(0.4), "just now");
}

#[test]
fn the_overview_shows_endpoints_open_ips_and_the_command() {
    let rt = runtime_on(scenes::overview_running);
    for proto in ["https", "nativesecure", "mysql"] {
        let base = format!("cloud_services/page/endpoint/{proto}");
        assert!(has(&rt, &base), "{proto}");
        assert!(has(&rt, &format!("{base}/copy-host")), "{proto}");
    }
    assert!(has(&rt, "cloud_services/page/endpoint/https/copy-url"));
    assert!(has(&rt, "cloud_services/page/open-to-all"));
    assert_eq!(
        label(&rt, "cloud_services/page/command"),
        Some(format!("$ {}", page::get_command(ORG, PROD_EU)))
    );
}

#[test]
fn a_page_survives_save_and_restore() {
    let rt = runtime_on(scenes::overview_running);
    let s = &rt.state;
    let tab = s.shell.tabs.active().expect("tab");
    let v = page::save(s, tab).expect("saved");
    let mut fresh = AppState::default();
    assert!(page::restore(&mut fresh, crate::shell::TabId(9), &v));
    assert_eq!(
        fresh.cloud_services.pages[&crate::shell::TabId(9)].target,
        scenes::service(PROD_EU)
    );
    assert!(!page::restore(
        &mut fresh,
        crate::shell::TabId(10),
        &serde_json::json!({"target": "local-clickhouse:%2Fp:dev"})
    ));
}

/// FU-06: the app on `cloud-pg-mixed` (ClickHouse and Postgres rows in one org) at `WB_HOME` =
/// `home`, the way `main` starts it.
fn at_home(home: &std::path::Path) -> Runtime<AppState> {
    let store = wb_core::persist::open_store_from(Some(home.as_os_str().to_owned()), None, true);
    let mut s = AppState::default();
    crate::persist::start(&mut s, store);
    s.env_tags.use_store(None);
    crate::features::cloud_postgres::scenes::on(&mut s, "cloud-pg-mixed");
    assert!(s.services.error.is_none(), "{:?}", s.services.error);
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    for _ in 0..30 {
        rt.frame(DT);
    }
    rt
}

#[test]
fn a_collapsed_project_org_stays_collapsed_after_a_restart() {
    use crate::features::cloud_postgres::scenes as pg_scenes;
    use crate::features::sidebar_v2::projects_section::{
        cloud_row_key, project_row_key, project_toggle_key,
    };

    let dir = tempfile::tempdir().expect("tempdir");
    let home = dir.path().join("wb");
    let pid = wb_core::projects::project_id(std::path::Path::new(scenes::PROJECT));
    let ch_row = row_key(PROD_EU);
    let pg_row = cloud_row_key(&pg_scenes::pg(pg_scenes::PG_PROD));
    let toggle = project_toggle_key(&pid);
    let press = |rt: &mut Runtime<AppState>, key: &str| {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        for _ in 0..60 {
            rt.frame(DT);
        }
    };

    let mut rt = at_home(&home);
    assert_eq!(
        rt.state.inventory.active_org(),
        Some(ORG),
        "first run: active"
    );
    assert!(has(&rt, &ch_row) && has(&rt, &pg_row), "both kinds of row");
    press(&mut rt, &toggle);
    assert!(!rt.state.inventory.is_expanded(ORG));
    assert!(
        !has(&rt, &ch_row) && !has(&rt, &pg_row),
        "collapsed hides both"
    );
    rt.state.store.flush();
    drop(rt);

    let rt = at_home(&home);
    assert!(!rt.state.inventory.is_expanded(ORG));
    assert_eq!(rt.state.inventory.active_org(), Some(ORG), "still active");
    assert!(has(&rt, &project_row_key(&pid)), "the project row is there");
    assert!(!has(&rt, &ch_row) && !has(&rt, &pg_row), "still collapsed");
    drop(rt);

    // Expanding saves too.
    let mut rt = at_home(&home);
    press(&mut rt, &toggle);
    rt.state.store.flush();
    drop(rt);
    let rt = at_home(&home);
    assert!(rt.state.inventory.is_expanded(ORG));
    assert!(has(&rt, &ch_row) && has(&rt, &pg_row));
}

/// FU-12 1: a detail that can't show whole gives way a ` · ` part at a time, never cut.
#[test]
fn a_detail_shows_whole_parts_or_nothing() {
    let k = crate::theme::kit();
    let detail = "25.8 · read-only";
    let name = "prod-eu-reader";
    assert_eq!(
        rows::fit_detail(k, 600.0, 1, name, detail, 0.0),
        rows::DetailFit::Full
    );
    // Room for "25.8" but not the whole detail: the version alone, no "25.8 ·…".
    let name_w = rune::text::measure(name, &[], k.ty.ui, None).0;
    let lead_w = rune::text::measure("25.8", &[], k.ty.small, None).0;
    let w = 8.0 * 4.0 + 16.0 + 6.0 + 16.0 + name_w + 6.0 + lead_w + 4.0;
    assert_eq!(
        rows::fit_detail(k, w, 1, name, detail, 0.0),
        rows::DetailFit::Lead(1)
    );
    assert_eq!(rows::lead(detail, 1), "25.8");
    assert_eq!(
        rows::fit_detail(k, w - lead_w, 1, name, detail, 0.0),
        rows::DetailFit::Drop
    );
    // A one-part detail never cuts: whole or dropped.
    assert_eq!(
        rows::fit_detail(k, w - lead_w, 1, name, "provisioning", 0.0),
        rows::DetailFit::Drop
    );
}

/// FU-18 6: `cloud-service-awaking` shows the awaking state: the header pill and the inspector
/// say "awaking", and Wake isn't offered while it runs.
#[test]
fn the_awaking_scene_shows_awaking_and_no_wake() {
    let mut rt = runtime_on(scenes::awaking);
    assert_eq!(
        label(&rt, "cloud_services/page/pill").as_deref(),
        Some("awaking")
    );
    // UX v2: the right-edge detail overlay stays closed on the service's own page until opened.
    rt.update(|s, _| s.shell.inspector.set_open(true));
    rt.frame(DT);
    let els = rt.elements();
    let inspector_seg = rune::path_segment("shell/inspector");
    let inspector_seg: &str = &inspector_seg;
    let inspector: String = els
        .iter()
        .filter(|e| e.path.contains(inspector_seg))
        .flat_map(|e| [e.label.clone(), e.text.clone()])
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(inspector.contains("awaking"), "{inspector}");
    assert!(
        (crate::features::cloud_lifecycle::actions::WAKE.enabled)(&rt.state).is_err(),
        "Wake disabled while it wakes"
    );
    assert!(rt.find("cloud_lifecycle/inspector/wake").is_none());
}
