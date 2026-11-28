//! Unit and headless `rune::Runtime` tests for `project_home`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use rune::{Env, Runtime, TextEdit};
use wb_chctl::fake::{Scenario, scenarios_dir};
use wb_chctl::models::cloud_auth::{
    Active, AuthScope, AuthSource, AuthState, Verification, Whoami, WhoamiUser,
};
use wb_chctl::models::cloud_orgs::Org;
use wb_chctl::models::query_endpoints::{QueryApiEndpoint, QueryApiEndpointList};
use wb_chctl::models::saved_query::SavedQueryItem;
use wb_chctl::{FakeChctl, VecSink};
use wb_core::budget::{BudgetConfig, ManualClock, SharedBudget};
use wb_core::history::HistoryEntry;
use wb_core::jobs::{InvocationSpec, StepSpec};
use wb_core::projects::project_id;
use wb_core::{
    Endpoint, Engine, InlineDriver, JobSpec, Location, Protocol, Scope, Source, Status, Target,
    TargetFacts, TargetId, Update,
};

use super::cloud_access::{self, CloudAccessLevel};
use super::view::{self, AttentionAction, AttentionSeverity};
use super::{Feedback, KIND, OPEN, Section, open, open_section, tab_id};
use crate::features::bridge::{AgentChangeMarker, HookActivity};
use crate::features::cloud_auth::state::Check;
use crate::features::connections;
use crate::features::fleet::cards::part;
use crate::features::history::saved::ListState;
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

fn acme() -> PathBuf {
    PathBuf::from("/fixture/acme")
}

fn radar() -> PathBuf {
    PathBuf::from("/fixture/radar")
}

fn local_ch_target(project: &Path, name: &str, status: Status) -> Target {
    Target {
        id: TargetId::LocalClickHouse {
            project: project.to_path_buf(),
            name: name.to_owned(),
        },
        display_name: name.to_owned(),
        kind: Engine::ClickHouse,
        location: Location::Local {
            project: project.to_path_buf(),
        },
        env: None,
        status,
        version: Some("26.9.1.1312".to_owned()),
        endpoints: vec![Endpoint {
            protocol: Protocol::Http,
            host: "localhost".to_owned(),
            port: 8123,
            tls: false,
            username: None,
        }],
        facts: TargetFacts::default(),
        last_refreshed: 0.0,
        source: Source::LocalClickHouseList,
    }
}

fn local_pg_target(project: &Path, name: &str, status: Status) -> Target {
    Target {
        id: TargetId::LocalPostgres {
            project: project.to_path_buf(),
            key: format!("{name}-pg18"),
        },
        display_name: name.to_owned(),
        kind: Engine::Postgres,
        location: Location::Local {
            project: project.to_path_buf(),
        },
        env: None,
        status,
        version: Some("18".to_owned()),
        endpoints: vec![Endpoint {
            protocol: Protocol::Postgres,
            host: "localhost".to_owned(),
            port: 5432,
            tls: false,
            username: None,
        }],
        facts: TargetFacts::default(),
        last_refreshed: 0.0,
        source: Source::LocalPostgresList,
    }
}

fn cloud_svc_target(org: &str, id: &str, name: &str, status: Status) -> Target {
    Target {
        id: TargetId::CloudService {
            org: org.to_owned(),
            id: id.to_owned(),
        },
        display_name: name.to_owned(),
        kind: Engine::ClickHouse,
        location: Location::Cloud {
            provider: "aws".to_owned(),
            region: "us-east-1".to_owned(),
        },
        env: None,
        status,
        version: Some("25.8.1.42".to_owned()),
        endpoints: Vec::new(),
        facts: TargetFacts::default(),
        last_refreshed: 0.0,
        source: Source::CloudServiceList,
    }
}

fn oauth_active_state() -> AuthState {
    AuthState::Active(Active {
        source: AuthSource::OAuth,
        scope: AuthScope::ReadOnly,
        identity: Some(Whoami::User(WhoamiUser {
            email: Some("dev@example.com".to_owned()),
            ..WhoamiUser::default()
        })),
        verification: Verification::Verified,
        warning: None,
    })
}

fn api_key_active_state() -> AuthState {
    AuthState::Active(Active {
        source: AuthSource::ApiKey,
        scope: AuthScope::ReadWrite,
        identity: None,
        verification: Verification::Verified,
        warning: None,
    })
}

fn runtime_with(setup: impl FnOnce(&mut AppState)) -> Runtime<AppState> {
    let mut s = AppState::default();
    setup(&mut s);
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    for _ in 0..8 {
        rt.frame(DT);
    }
    rt
}

fn click(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no element {key}"));
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    for _ in 0..8 {
        rt.frame(DT);
    }
}

#[test]
fn tab_id_is_deterministic_and_distinct_per_project() {
    let a1 = tab_id(&acme());
    let a2 = tab_id(&acme());
    let b = tab_id(&radar());

    assert_eq!(a1, a2);
    assert_ne!(a1, b);
    assert_ne!(a1.0, 0);
}

#[test]
fn open_creates_and_deduplicates_project_tabs() {
    let mut s = AppState::default();
    crate::features::projects::fixture(&mut s, "/fixture/acme");
    crate::features::projects::fixture(&mut s, "/fixture/radar");

    assert!((OPEN.enabled)(&s).is_ok());

    let t1 = open(&mut s, &acme());
    assert_eq!(s.shell.tabs.len(), 1);
    assert_eq!(s.shell.tabs.active(), Some(t1));
    assert_eq!(s.shell.tabs.get(t1).map(|t| t.kind), Some(KIND));

    // Re-opening the same project re-activates without duplicating.
    let t1_again = open(&mut s, &acme());
    assert_eq!(t1_again, t1);
    assert_eq!(s.shell.tabs.len(), 1);

    // Opening a second project opens a distinct tab.
    let t2 = open(&mut s, &radar());
    assert_ne!(t1, t2);
    assert_eq!(s.shell.tabs.len(), 2);
    assert_eq!(s.shell.tabs.active(), Some(t2));

    // Re-opening the first project switches back to t1 with no extra tab.
    assert_eq!(open(&mut s, &acme()), t1);
    assert_eq!(s.shell.tabs.len(), 2);
    assert_eq!(s.shell.tabs.active(), Some(t1));

    // Save/restore roundtrip preserves path and section.
    let pid = project_id(&acme());
    s.project_home.page_mut(&pid).unwrap().section = Section::CloudAccess;
    let saved = super::save(&s, t1).expect("saved json");
    let mut fresh = AppState::default();
    let fresh_tab = fresh.shell.tabs.open_as(KIND, false);
    assert!(super::restore(&mut fresh, fresh_tab, &saved));
    let (_, page) = fresh.project_home.page_for_tab(fresh_tab).expect("page");
    assert_eq!(page.path, acme());
    assert_eq!(page.section, Section::CloudAccess);
}

#[test]
fn open_action_requires_an_active_project() {
    let s = AppState::default();
    assert!((OPEN.enabled)(&s).is_err());
}

#[test]
fn attention_aggregates_targets_jobs_rate_limit_and_bridge_hook_markers() {
    let mut s = AppState::default();
    crate::features::projects::fixture(&mut s, "/fixture/acme");
    crate::features::projects::fixture(&mut s, "/fixture/radar");

    // Local failed target in acme, plus unreachable target in radar (must be excluded for acme).
    s.inventory.store.apply(Update {
        scope: Scope::LocalProject {
            project: acme(),
            engine: Engine::ClickHouse,
        },
        targets: vec![
            local_ch_target(&acme(), "default", Status::Running),
            local_ch_target(&acme(), "broken", Status::Failed),
        ],
        at: 1.0,
    });
    s.inventory.store.apply(Update {
        scope: Scope::LocalProject {
            project: radar(),
            engine: Engine::ClickHouse,
        },
        targets: vec![local_ch_target(
            &radar(),
            "other-broken",
            Status::Unreachable,
        )],
        at: 1.0,
    });

    // Failed job scoped to acme (using the jobs.toml scenario where `start dev` exits 1).
    let sc = Scenario::load(&scenarios_dir().join("jobs.toml")).expect("jobs scenario");
    let mut driver = InlineDriver::new(Arc::new(FakeChctl::new(sc, VecSink::new())));
    let job_id = s.jobs.runner.start(JobSpec {
        title: "Start dev".to_owned(),
        target: Some(
            TargetId::LocalClickHouse {
                project: acme(),
                name: "dev".to_owned(),
            }
            .key(),
        ),
        steps: vec![StepSpec::Run {
            label: "Start the server".to_owned(),
            inv: InvocationSpec::mutating(["local", "clickhouse", "start", "dev", "--json"])
                .cwd(Some(acme())),
        }],
    });
    crate::features::jobs::step(&mut s, 0.0, &mut driver);

    // Cloud rate-limit pause notice.
    let clock = ManualClock::new(0.0);
    s.services.budget = Arc::new(SharedBudget::with_clock(BudgetConfig::default(), clock));
    s.services.budget.pause_for(40.0);

    // Bridge hook change markers (D-22 Layer 3): two in acme (ok + non-zero), one in radar.
    s.bridge.hook_activity.insert(
        wb_bridge::SessionId("sess-1".to_owned()),
        HookActivity {
            recent_chctl_changes: vec![
                AgentChangeMarker {
                    command: "clickhousectl local clickhouse start dev".to_owned(),
                    chctl_args: vec![
                        "local".into(),
                        "clickhouse".into(),
                        "start".into(),
                        "dev".into(),
                    ],
                    exit_status: Some(0),
                    cwd: Some(acme()),
                    timestamp_ms: 1_000,
                },
                AgentChangeMarker {
                    command: "clickhousectl cloud service scale svc-1".to_owned(),
                    chctl_args: vec!["cloud".into(), "service".into(), "scale".into()],
                    exit_status: Some(1),
                    cwd: Some(acme().join("subdir")),
                    timestamp_ms: 2_000,
                },
                AgentChangeMarker {
                    command: "clickhousectl local clickhouse stop radar-db".to_owned(),
                    chctl_args: vec!["local".into(), "clickhouse".into(), "stop".into()],
                    exit_status: Some(0),
                    cwd: Some(radar()),
                    timestamp_ms: 3_000,
                },
            ],
            seq: 3,
            ..HookActivity::default()
        },
    );

    let items = view::collect_attention(&s, &acme());
    assert!(
        items.iter().any(|i| i.text == "broken failed"
            && i.severity == AttentionSeverity::Critical
            && matches!(i.action, AttentionAction::OpenTarget(_))),
        "missing failed local target: {items:?}"
    );
    assert!(
        !items.iter().any(|i| i.text.contains("other-broken")),
        "other project's target leaked into attention: {items:?}"
    );
    assert!(
        items.iter().any(|i| i.text.contains("Start dev failed")
            && matches!(i.action, AttentionAction::OpenJob(id) if id == job_id)),
        "missing failed job: {items:?}"
    );
    assert!(
        items
            .iter()
            .any(|i| i.text.contains("Cloud API rate-limited")
                && i.severity == AttentionSeverity::Warning
                && i.action == AttentionAction::RetryRateLimit),
        "missing rate-limit notice: {items:?}"
    );
    assert!(
        items.iter().any(|i| {
            i.text
                .contains("Agent command `clickhousectl cloud service scale svc-1` exited 1")
                && i.severity == AttentionSeverity::Warning
        }),
        "missing non-zero agent marker: {items:?}"
    );
    assert!(
        items.iter().any(
            |i| i.text == "Agent ran `clickhousectl local clickhouse start dev`"
                && i.severity == AttentionSeverity::Info
        ),
        "missing ok agent marker: {items:?}"
    );
    assert!(
        !items.iter().any(|i| i.text.contains("radar-db")),
        "other project's agent marker leaked: {items:?}"
    );
}

#[test]
fn cloud_access_classification_tracks_org_pin_and_credentials() {
    let tmp = tempfile::tempdir().unwrap();
    let pinned_dir = tmp.path().join("pinned-proj");
    let unpinned_dir = tmp.path().join("unpinned-proj");
    std::fs::create_dir_all(pinned_dir.join(".clickhouse")).unwrap();
    std::fs::create_dir_all(&unpinned_dir).unwrap();
    std::fs::write(
        pinned_dir.join(".clickhouse").join("context.json"),
        r#"{"org":{"id":"org-pinned","name":"Pinned Org"}}"#,
    )
    .unwrap();

    // Signed out => always LocalOnly, even if context.json has a pin.
    let mut s = AppState::default();
    s.cloud_auth.check = Check::Known(AuthState::SignedOut);
    assert_eq!(
        cloud_access::classify_cloud_access(&s, &pinned_dir),
        CloudAccessLevel::LocalOnly
    );
    assert_eq!(
        cloud_access::classify_cloud_access(&s, &unpinned_dir),
        CloudAccessLevel::LocalOnly
    );

    // OAuth read-only => CloudReadOnly when pinned, LocalOnly when unpinned and no active org.
    s.cloud_auth.check = Check::Known(oauth_active_state());
    assert_eq!(
        cloud_access::classify_cloud_access(&s, &pinned_dir),
        CloudAccessLevel::CloudReadOnly
    );
    assert_eq!(
        cloud_access::classify_cloud_access(&s, &unpinned_dir),
        CloudAccessLevel::LocalOnly
    );

    // With an active org fallback, unpinned OAuth also resolves to CloudReadOnly.
    s.inventory.set_active_org("org-active");
    assert_eq!(
        cloud_access::classify_cloud_access(&s, &unpinned_dir),
        CloudAccessLevel::CloudReadOnly
    );

    // Project API key => CloudReadWrite.
    s.cloud_auth.check = Check::Known(api_key_active_state());
    assert_eq!(
        cloud_access::classify_cloud_access(&s, &pinned_dir),
        CloudAccessLevel::CloudReadWrite
    );
    assert_eq!(
        cloud_access::classify_cloud_access(&s, &unpinned_dir),
        CloudAccessLevel::CloudReadWrite
    );
}

#[test]
fn env_paste_validation_accepts_valid_inputs_and_surfaces_errors() {
    assert!(cloud_access::validate_paste("").is_err());
    assert!(cloud_access::validate_paste("   \n  ").is_err());
    assert!(cloud_access::validate_paste("CLICKHOUSE_CLOUD_API_KEY=only-key").is_err());

    let (k, sec) = cloud_access::validate_paste(
        "CLICKHOUSE_CLOUD_API_KEY=key-123\nCLICKHOUSE_CLOUD_API_SECRET=sec-456\n",
    )
    .expect("valid .env");
    assert_eq!(k, "key-123");
    assert_eq!(sec.expose(), "sec-456");

    let (k2, sec2) = cloud_access::validate_paste("my-key:my-secret").expect("valid pair");
    assert_eq!(k2, "my-key");
    assert_eq!(sec2.expose(), "my-secret");

    // Submitting invalid paste sets inline Feedback::Error on page.paste_status.
    let mut s = AppState::default();
    open(&mut s, &acme());
    let pid = project_id(&acme());
    s.project_home.page_mut(&pid).unwrap().paste_draft = TextEdit::new("not-a-key").secure();
    cloud_access::submit_key_paste(&mut s, &pid, &acme());
    assert!(matches!(
        s.project_home.pages.get(&pid).unwrap().paste_status,
        Some(Feedback::Error(_))
    ));
}

#[test]
fn headless_runtime_renders_overview_saved_queries_and_cloud_access_sections() {
    let org_id = "org-acme";
    let svc_id = "svc-analytics";
    let svc_tid = TargetId::CloudService {
        org: org_id.to_owned(),
        id: svc_id.to_owned(),
    };

    let mut rt = runtime_with(|s| {
        crate::features::projects::fixture(s, "/fixture/acme");
        s.cloud_auth.check = Check::Known(oauth_active_state());
        s.inventory.orgs = vec![Org {
            id: org_id.to_owned(),
            name: "Acme Cloud".to_owned(),
            ..Org::default()
        }];
        s.inventory.set_active_org(org_id);
        s.inventory.store.apply(Update {
            scope: Scope::LocalProject {
                project: acme(),
                engine: Engine::ClickHouse,
            },
            targets: vec![local_ch_target(&acme(), "default", Status::Running)],
            at: 1.0,
        });
        s.inventory.store.apply(Update {
            scope: Scope::LocalProject {
                project: acme(),
                engine: Engine::Postgres,
            },
            targets: vec![local_pg_target(&acme(), "appdb", Status::Stopped)],
            at: 1.0,
        });
        s.inventory.store.apply(Update {
            scope: Scope::CloudOrg(org_id.to_owned()),
            targets: vec![cloud_svc_target(
                org_id,
                svc_id,
                "Analytics Prod",
                Status::Running,
            )],
            at: 1.0,
        });

        // Cloud saved query with a published Query API endpoint.
        s.history.saved.lists.insert(
            svc_id.to_owned(),
            ListState::Ready {
                items: vec![SavedQueryItem {
                    id: "sq-orders".to_owned(),
                    name: "Daily orders".to_owned(),
                    database: Some("shop".to_owned()),
                    ..SavedQueryItem::default()
                }],
                at: 1.0,
            },
        );
        let mut conn_view = connections::View::default();
        conn_view.cloud.saved = Some(Ok(QueryApiEndpointList::Bare(vec![QueryApiEndpoint {
            id: Some("sq-orders".to_owned()),
            name: "Daily orders".to_owned(),
            ..QueryApiEndpoint::default()
        }])));
        s.connections.views.insert(svc_tid.clone(), conn_view);

        // Pinned local history entry.
        let mut entry = HistoryEntry::run(
            TargetId::LocalClickHouse {
                project: acme(),
                name: "default".to_owned(),
            },
            "default",
            SystemTime::UNIX_EPOCH,
            "SELECT count() FROM shop.orders",
        );
        entry.pinned = true;
        s.history.entries = Arc::new(vec![entry]);

        // Recent agent clickhousectl change marker so attention banner renders.
        s.bridge.hook_activity.insert(
            wb_bridge::SessionId("agent-1".to_owned()),
            HookActivity {
                recent_chctl_changes: vec![AgentChangeMarker {
                    command: "clickhousectl local clickhouse start default".to_owned(),
                    chctl_args: vec!["local".into(), "clickhouse".into(), "start".into()],
                    exit_status: Some(0),
                    cwd: Some(acme()),
                    timestamp_ms: 42_000,
                }],
                seq: 1,
                ..HookActivity::default()
            },
        );

        open(s, &acme());
    });

    // Overview section elements.
    assert!(rt.find("project-home/tab").is_some());
    assert!(rt.find("project-home/header").is_some());
    assert!(rt.find("project-home/cloud-pill").is_some());
    assert!(rt.find("project-home/action/promote-to-cloud").is_some());
    assert!(rt.find("project-home/action/new-agent").is_some());
    assert!(rt.find("project-home/action/open-map").is_some());
    assert!(rt.find("project-home/attention").is_some());
    assert!(rt.find("project-home/sections").is_some());
    assert!(rt.find("project-home/overview").is_some());
    assert!(rt.find("live/indicator").is_some());
    assert!(rt.find("project-home/overview/local").is_some());
    assert!(rt.find("project-home/overview/cloud").is_some());

    // Switch to SavedQueries section and verify Cloud saved query + API badge + pinned query.
    rt.update(|s, _| {
        open_section(s, &acme(), Section::SavedQueries);
    });
    for _ in 0..6 {
        rt.frame(DT);
    }
    assert!(rt.find("project-home/saved-queries").is_some());
    let sq_key = format!("project-home/saved/cloud/{}/sq-orders", part(svc_id));
    assert!(rt.find(&sq_key).is_some(), "missing {sq_key}");
    assert!(
        rt.find(&format!("{sq_key}/api-badge")).is_some(),
        "missing API badge"
    );
    assert!(rt.find("project-home/saved-queries/pinned").is_some());

    // Switch to CloudAccess section by clicking the header Cloud access pill.
    click(&mut rt, "project-home/cloud-pill");
    assert!(rt.find("project-home/cloud-access").is_some());
    assert!(rt.find("project-home/cloud-access/credentials").is_some());
    assert!(rt.find("project-home/cloud-access/org-pin").is_some());
    assert!(rt.find("project-home/cloud-access/api-key").is_some());
    assert!(rt.find("project-home/cloud-access/d19-note").is_some());
    assert!(rt.find("project-home/cloud-access/paste-input").is_some());
    assert!(rt.find("project-home/cloud-access/paste-save").is_some());
    assert!(rt.find("project-home/cloud-access/paste-clear").is_some());

    // Signed-out state redirects to the single top-right Cloud menu rather than duplicating auth buttons.
    rt.update(|s, _| {
        s.cloud_auth.check = Check::Known(AuthState::SignedOut);
    });
    for _ in 0..6 {
        rt.frame(DT);
    }
    assert!(rt.find("project-home/cloud-access/open-auth").is_some());
    assert!(rt.find("project-home/cloud-access/sign-in").is_none());
    click(&mut rt, "project-home/cloud-access/open-auth");
    assert!(rt.state.cloud_auth.popover_open);
    rt.update(|s, _| {
        s.cloud_auth.popover_open = false;
    });
    for _ in 0..6 {
        rt.frame(DT);
    }

    // Clicking "Open Map" opens the infrastructure map tab.
    click(&mut rt, "project-home/action/open-map");
    assert!(crate::features::map::active(&rt.state).is_some());
}
