//! Unit tests for `features::live` (WB-047, D-20).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use rune::Tx;
use wb_core::activity::sources::journal::{JournalActor, JournalEntry, JournalTarget};
use wb_core::live::{Derived, LiveBusEvent, LiveEvent, WatchMode, WatchStatus};
use wb_core::{
    Engine, EnvTag, FactKind, Location, RefreshKind, Scope, Source, Status, Target, TargetFacts,
    TargetId, Update,
};

use super::{FEATURE, State, apply_derived, apply_events_for_test, indicator};
use crate::state::AppState;
use crate::theme::StatusHue;

fn make_target(
    id: TargetId,
    location: Location,
    status: Status,
    env: Option<EnvTag>,
    source: Source,
) -> Target {
    Target {
        id,
        display_name: "target".into(),
        kind: Engine::ClickHouse,
        location,
        env,
        status,
        version: None,
        endpoints: Vec::new(),
        facts: TargetFacts::default(),
        last_refreshed: 0.0,
        source,
    }
}

#[test]
fn default_state_compiles_and_never_starts_real_watchers_headlessly() {
    let st = State::default();
    assert!(st.enabled);
    assert!(!st.allow_non_prod_cloud_fingerprint);
    assert!(!st.has_active_watcher());
    assert!(st.statuses.is_empty());

    let mut s = AppState::default();
    let poll = FEATURE.poll.expect("live feature registers poll");
    let mut tx = Tx::default();
    assert!(!poll(&mut s, 0.0, &mut tx));
    assert!(
        !s.live.has_active_watcher(),
        "real OS watchers must never start in headless/test mode"
    );
}

#[test]
fn journal_start_debounces_and_schedules_local_project_and_global_refreshes() {
    let proj = PathBuf::from("/fixture/acme");
    let local_kind = RefreshKind::LocalProject(proj.clone());
    let global_kind = RefreshKind::LocalGlobal;

    let mut s = AppState::default();
    s.inventory.scheduler.watch(local_kind.clone());
    s.inventory.scheduler.watch(global_kind.clone());
    // Complete initial refreshes at t = 0 so neither kind is due again at t = 1.25.
    let initial = s.inventory.scheduler.due_lanes(0.0);
    for lane in &initial {
        s.inventory.scheduler.completed_lane(lane, Ok(()), 0.0);
    }
    assert!(s.inventory.scheduler.due(1.0).is_empty());

    let start_ev = LiveEvent::Journal(vec![JournalEntry {
        v: 1,
        id: "j-start-1".into(),
        actor: JournalActor {
            id: "agent:claude-code".into(),
            ..JournalActor::default()
        },
        command: "local clickhouse start".into(),
        positionals: vec!["test".into()],
        project: Some(proj.to_string_lossy().into_owned()),
        targets: vec![JournalTarget {
            kind: "local_clickhouse".into(),
            name: Some("test".into()),
            project: Some(proj.to_string_lossy().into_owned()),
            ..JournalTarget::default()
        }],
        ..JournalEntry::default()
    }]);

    // At t = 1.0, debouncer holds the derived refreshes for 250 ms.
    apply_events_for_test(&mut s, vec![start_ev], 1.0);
    assert!(
        s.inventory.scheduler.due(1.0).is_empty(),
        "must remain debounced before trailing deadline"
    );
    let wake = s.live.debouncer.next_wake().expect("pending debounce wake");
    assert!((wake - 1.25).abs() < 1e-9, "wake={wake}");

    // At t = 1.25, both LocalProject and LocalGlobal become immediately due.
    apply_events_for_test(&mut s, Vec::new(), 1.25);
    let due = s.inventory.scheduler.due(1.25);
    assert!(
        due.contains(&local_kind),
        "expected LocalProject refresh, got {due:?}"
    );
    assert!(
        due.contains(&global_kind),
        "expected LocalGlobal refresh, got {due:?}"
    );

    // Workbench's own actor entries (`app:workbench`) must be ignored.
    for lane in local_kind.lanes().into_iter().chain(global_kind.lanes()) {
        s.inventory.scheduler.completed_lane(&lane, Ok(()), 1.25);
    }
    let own_ev = LiveEvent::Journal(vec![JournalEntry {
        v: 1,
        id: "j-own-1".into(),
        actor: JournalActor {
            id: "app:workbench".into(),
            ..JournalActor::default()
        },
        command: "local clickhouse start".into(),
        project: Some(proj.to_string_lossy().into_owned()),
        ..JournalEntry::default()
    }]);
    apply_events_for_test(&mut s, vec![own_ev], 2.0);
    assert_eq!(s.live.debouncer.next_wake(), None);
    assert!(s.inventory.scheduler.due(3.0).is_empty());
}

#[test]
fn schema_check_on_prod_and_idle_cloud_targets_is_strictly_ignored_per_d20() {
    let proj = PathBuf::from("/fixture/acme");
    let prod_local = TargetId::LocalClickHouse {
        project: proj.clone(),
        name: "prod-local".into(),
    };
    let dev_local = TargetId::LocalClickHouse {
        project: proj.clone(),
        name: "dev-local".into(),
    };
    let idle_cloud = TargetId::CloudService {
        org: "org-1".into(),
        id: "svc-idle".into(),
    };

    let mut s = AppState::default();
    // Even if non-prod cloud opt-in is enabled, prod and idle targets must NEVER be fingerprinted.
    s.live.allow_non_prod_cloud_fingerprint = true;
    s.env_tags.tags.set(&prod_local, EnvTag::Prod);
    s.env_tags.tags.set(&dev_local, EnvTag::Dev);
    s.env_tags.tags.set(&idle_cloud, EnvTag::Staging);

    s.inventory.store.apply(Update {
        scope: Scope::LocalProject {
            project: proj.clone(),
            engine: Engine::ClickHouse,
        },
        targets: vec![
            make_target(
                prod_local.clone(),
                Location::Local {
                    project: proj.clone(),
                },
                Status::Running,
                Some(EnvTag::Prod),
                Source::LocalClickHouseList,
            ),
            make_target(
                dev_local.clone(),
                Location::Local {
                    project: proj.clone(),
                },
                Status::Running,
                Some(EnvTag::Dev),
                Source::LocalClickHouseList,
            ),
        ],
        at: 0.0,
    });
    s.inventory.store.apply(Update {
        scope: Scope::CloudOrg("org-1".into()),
        targets: vec![make_target(
            idle_cloud.clone(),
            Location::Cloud {
                provider: "aws".into(),
                region: "us-east-1".into(),
            },
            Status::Idle,
            Some(EnvTag::Staging),
            Source::CloudServiceList,
        )],
        at: 0.0,
    });

    apply_derived(
        &mut s,
        vec![
            Derived::SchemaCheck(prod_local.clone()),
            Derived::SchemaCheck(idle_cloud.clone()),
            Derived::SchemaCheck(dev_local.clone()),
        ],
        10.0,
    );

    assert!(
        !s.live.has_pending_schema_check(&prod_local),
        "D-20: prod-tagged target must NEVER be auto-fingerprinted"
    );
    assert!(
        !s.live.has_pending_schema_check(&idle_cloud),
        "D-20: idle Cloud service must NEVER be auto-fingerprinted"
    );
    assert!(
        s.live.has_pending_schema_check(&dev_local),
        "running non-prod local ClickHouse target should be eligible for schema check"
    );
}

#[test]
fn derived_bus_events_and_facts_invalidation() {
    let mut s = AppState::default();
    let mut rx = s.live.bus.subscribe();
    let target = TargetId::CloudService {
        org: "org-1".into(),
        id: "svc-1".into(),
    };
    let proj = PathBuf::from("/fixture/acme");
    s.inventory.facts.put(
        &target,
        FactKind::ClickPipes,
        vec!["pipe-1".to_owned()],
        1.0,
    );
    assert!(
        s.inventory
            .facts
            .is_fresh(&target, FactKind::ClickPipes, 2.0)
    );

    apply_derived(
        &mut s,
        vec![
            Derived::SchemaChanged {
                target: target.clone(),
                databases: vec!["analytics".into()],
            },
            Derived::PipesChanged {
                target: target.clone(),
            },
            Derived::ContextChanged {
                project: proj.clone(),
            },
            Derived::Versions,
            Derived::AuthStatus,
        ],
        5.0,
    );

    assert!(
        !s.inventory
            .facts
            .is_fresh(&target, FactKind::ClickPipes, 5.0),
        "SchemaChanged/PipesChanged should invalidate cached facts for target"
    );
    assert!(s.versions.which.loading);
    assert!(s.versions.installed.loading);

    assert_eq!(
        rx.try_recv().unwrap(),
        LiveBusEvent::SchemaChanged {
            target: target.clone(),
            databases: vec!["analytics".into()],
        }
    );
    assert_eq!(
        rx.try_recv().unwrap(),
        LiveBusEvent::PipesChanged { target }
    );
    assert_eq!(
        rx.try_recv().unwrap(),
        LiveBusEvent::ContextChanged { project: proj }
    );
    assert_eq!(rx.try_recv().unwrap(), LiveBusEvent::VersionsChanged);
    assert_eq!(rx.try_recv().unwrap(), LiveBusEvent::AuthChanged);
}

#[test]
fn indicator_summary_label_and_tooltip_reflect_watch_modes() {
    let events_only = vec![WatchStatus {
        path: PathBuf::from("/fixture/acme/.clickhouse/servers"),
        mode: WatchMode::Events,
    }];
    let events_plus_unavailable = vec![
        WatchStatus {
            path: PathBuf::from("/home/u/.clickhouse/journal/journal.jsonl"),
            mode: WatchMode::NotAvailable,
        },
        WatchStatus {
            path: PathBuf::from("/fixture/acme/.clickhouse/servers"),
            mode: WatchMode::Events,
        },
    ];
    let polling = vec![
        WatchStatus {
            path: PathBuf::from("/fixture/acme/.clickhouse/servers"),
            mode: WatchMode::Events,
        },
        WatchStatus {
            path: PathBuf::from("/home/u/.clickhouse"),
            mode: WatchMode::Polling("inotify limit reached".into()),
        },
    ];
    let not_available = vec![WatchStatus {
        path: PathBuf::from("/home/u/.clickhouse/journal/journal.jsonl"),
        mode: WatchMode::NotAvailable,
    }];

    assert_eq!(indicator::summary_label(true, &events_only), "Live");
    assert_eq!(
        indicator::summary_hue(true, &events_only),
        StatusHue::Running
    );

    assert_eq!(
        indicator::summary_label(true, &events_plus_unavailable),
        "Live"
    );
    assert_eq!(
        indicator::summary_hue(true, &events_plus_unavailable),
        StatusHue::Running
    );

    assert_eq!(indicator::summary_label(true, &polling), "Polling");
    assert_eq!(indicator::summary_hue(true, &polling), StatusHue::Stopped);

    assert_eq!(indicator::summary_label(true, &not_available), "Polling");
    assert_eq!(
        indicator::summary_hue(true, &not_available),
        StatusHue::Stopped
    );

    assert_eq!(indicator::summary_label(false, &events_only), "Off");
    assert_eq!(
        indicator::summary_hue(false, &events_only),
        StatusHue::Stopped
    );

    let tip = indicator::tooltip(true, &polling);
    assert!(tip.contains("live events"), "{tip}");
    assert!(tip.contains("polling (inotify limit reached)"), "{tip}");

    let na_tip = indicator::tooltip(true, &not_available);
    assert!(na_tip.contains("not available"), "{na_tip}");

    let off_tip = indicator::tooltip(false, &events_only);
    assert!(off_tip.contains("off"), "{off_tip}");

    // Ensure the Rune view builder constructs cleanly.
    let mut s = AppState::default();
    s.live.statuses = events_only;
    let th = crate::theme::theme();
    let mut layer = Vec::new();
    let mut vcx = crate::feature::ViewCtx {
        th: &th,
        layer: &mut layer,
    };
    let _el = indicator::view(&s, &mut vcx);
}
