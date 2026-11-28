//! Unit and headless `rune::Runtime` tests for `sidebar_v2`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rune::{Cx, El, Env, Runtime, TextEdit, Tx};
use wb_chctl::fake::Scenario;
use wb_chctl::models::cloud_auth::{
    Active, AuthScope, AuthSource, AuthState, Verification, Whoami, WhoamiApiKey, WhoamiUser,
};
use wb_chctl::models::cloud_orgs::Org;
use wb_chctl::{FakeChctl, VecSink};
use wb_core::persist::open_store_from;
use wb_core::projects::{FakeFs, ProjectSource, project_id};
use wb_core::{
    Endpoint, Engine, EnvTag, Location, Protocol, Scope, Source, Status, Target, TargetFacts,
    TargetId, Update,
};

use super::account::{
    self, CONSOLE_KEY, CREATE_ACCOUNT_KEY, IDENTITY_KEY, SIGN_IN_KEY, SIGN_OUT_KEY,
};
use super::projects_section::{
    ADD_KEY, SECTION_KEY as PROJECTS_SECTION_KEY, cloud_row_key, cloud_tooltip, local_row_key,
    local_tooltip, project_access_key, project_row_key, project_toggle_key,
};
use super::scope::{focused_cloud_org, focused_project};
use super::unassigned::{
    MOVE_MENU_KEY, SECTION_KEY as UNASSIGNED_SECTION_KEY, attach_org_to_project,
    create_project_for_org, move_button_key, move_project_item_key, org_row_key, unassigned_orgs,
};
use super::{FEATURE, NEW_MANAGED_PROJECT};
use crate::feature::Feature;
use crate::features::cloud_auth::state::Check;
use crate::features::project_home::{self, Section};
use crate::features::projects;
use crate::features::{cloud_services, connections, lineage, query, table};
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

static TEST_FEATURES: &[&Feature] = &[
    &FEATURE,
    &account::FEATURE,
    &crate::features::project_home::FEATURE,
];

fn test_view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    crate::shell::view_with(s, cx, TEST_FEATURES)
}

fn test_poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    crate::shell::poll_with(s, now, tx, TEST_FEATURES)
}

fn runtime_with(setup: impl FnOnce(&mut AppState)) -> Runtime<AppState> {
    let mut s = AppState::default();
    setup(&mut s);
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, test_view, (1280.0, 900.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(test_poll);
    rt.frame(0.0);
    for _ in 0..6 {
        rt.frame(DT);
    }
    rt
}

fn click(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no element {key}"));
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    for _ in 0..6 {
        rt.frame(DT);
    }
}

fn element_label(rt: &Runtime<AppState>, key: &str) -> Option<String> {
    rt.elements()
        .iter()
        .find(|e| e.key.as_deref() == Some(key))
        .map(|e| {
            e.label
                .clone()
                .or_else(|| e.text.clone())
                .unwrap_or_default()
        })
}

fn acme() -> PathBuf {
    PathBuf::from("/fixture/acme")
}

fn radar() -> PathBuf {
    PathBuf::from("/fixture/radar")
}

fn local_only_dir() -> PathBuf {
    PathBuf::from("/fixture/local-only")
}

fn oauth_active(email: &str) -> AuthState {
    AuthState::Active(Active {
        source: AuthSource::OAuth,
        scope: AuthScope::ReadOnly,
        identity: Some(Whoami::User(WhoamiUser {
            email: Some(email.to_owned()),
            ..WhoamiUser::default()
        })),
        verification: Verification::Verified,
        warning: None,
    })
}

fn local_ch(project: &Path, name: &str, status: Status, env: Option<EnvTag>) -> Target {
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
        env,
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

fn local_pg(project: &Path, name: &str, status: Status) -> Target {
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

fn cloud_svc(org: &str, id: &str, name: &str, status: Status, env: Option<EnvTag>) -> Target {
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
        env,
        status,
        version: Some("25.8.1.42".to_owned()),
        endpoints: Vec::new(),
        facts: TargetFacts {
            memory_gb: Some((16.0, 64.0)),
            cloud_tags: vec![("env".to_owned(), "staging".to_owned())],
            ..TargetFacts::default()
        },
        last_refreshed: 0.0,
        source: Source::CloudServiceList,
    }
}

#[test]
fn feature_orders_place_projects_at_top_and_account_at_bottom() {
    assert_eq!(FEATURE.sidebar.as_ref().map(|s| s.order), Some(50));
    assert_eq!(
        account::FEATURE.sidebar.as_ref().map(|s| s.order),
        Some(900)
    );
    assert_eq!(NEW_MANAGED_PROJECT.id, "projects.new-managed");
    assert_eq!(NEW_MANAGED_PROJECT.section, "Projects");
}

#[test]
fn focused_project_and_cloud_org_resolve_across_tab_kinds_and_fallbacks() {
    let mut s = AppState::default();
    projects::fixture(&mut s, "/fixture/acme");
    projects::fixture(&mut s, "/fixture/radar");
    // radar is active because it was opened last.
    assert_eq!(s.projects.active_path(), Some(radar().as_path()));

    let acme_id = project_id(&acme());
    let radar_id = project_id(&radar());
    s.projects
        .projects
        .attach_cloud_org(&acme_id, "org-acme")
        .unwrap();
    s.projects
        .projects
        .attach_cloud_org(&radar_id, "org-radar")
        .unwrap();

    // 1. No active tab => falls back to active project (`radar`) and its org (`org-radar`).
    assert_eq!(focused_project(&s), Some(radar()));
    assert_eq!(focused_cloud_org(&s).as_deref(), Some("org-radar"));

    // 2. Project Home tab for `acme` => resolves to `acme` and `org-acme` even while `radar` is active.
    let home_tab = project_home::open(&mut s, &acme());
    assert_eq!(s.shell.tabs.active(), Some(home_tab));
    assert_eq!(focused_project(&s), Some(acme()));
    assert_eq!(focused_cloud_org(&s).as_deref(), Some("org-acme"));

    // 3. Query tab on a Local target in `acme`.
    let q_local = s.shell.tabs.open_as(query::KIND, false);
    s.query.tabs.insert(
        q_local,
        query::state::QueryTab {
            target: Some(TargetId::LocalClickHouse {
                project: acme(),
                name: "default".to_owned(),
            }),
            ..query::state::QueryTab::default()
        },
    );
    assert_eq!(focused_project(&s), Some(acme()));
    assert_eq!(focused_cloud_org(&s).as_deref(), Some("org-acme"));

    // 4. Table tab on a Local target in `acme`.
    let tbl_tab = s.shell.tabs.open_as(table::KIND, false);
    s.table.pages.insert(
        tbl_tab,
        table::TablePage::new(
            TargetId::LocalClickHouse {
                project: acme(),
                name: "default".to_owned(),
            },
            "default",
            "events",
        ),
    );
    assert_eq!(focused_project(&s), Some(acme()));
    assert_eq!(focused_cloud_org(&s).as_deref(), Some("org-acme"));

    // 5. Lineage tab on a Local target in `acme`.
    let lin_tab = s.shell.tabs.open_as(lineage::KIND, false);
    s.lineage.tabs.insert(
        lin_tab,
        lineage::LineageTab::new(TargetId::LocalClickHouse {
            project: acme(),
            name: "default".to_owned(),
        }),
    );
    assert_eq!(focused_project(&s), Some(acme()));
    assert_eq!(focused_cloud_org(&s).as_deref(), Some("org-acme"));

    // 6. Connections tab on a Local target in `acme`.
    let conn_tab = s.shell.tabs.open_as(connections::KIND, false);
    s.connections.tabs.insert(
        conn_tab,
        TargetId::LocalClickHouse {
            project: acme(),
            name: "default".to_owned(),
        },
    );
    assert_eq!(focused_project(&s), Some(acme()));
    assert_eq!(focused_cloud_org(&s).as_deref(), Some("org-acme"));

    // 7. Cloud service tab (Service page) in `org-acme` => resolves back to `acme` via project_for_org.
    let svc_id = TargetId::CloudService {
        org: "org-acme".to_owned(),
        id: "svc-1".to_owned(),
    };
    let svc_tab = cloud_services::page::open(&mut s, &svc_id);
    assert_eq!(s.shell.tabs.active(), Some(svc_tab));
    assert_eq!(focused_project(&s), Some(acme()));
    assert_eq!(focused_cloud_org(&s).as_deref(), Some("org-acme"));

    // 8. Query tab on a Cloud service in an unassigned org `org-free`:
    //    focused_cloud_org returns `org-free`; focused_project falls back to active (`radar`).
    let q_unassigned = s.shell.tabs.open_as(query::KIND, false);
    s.query.tabs.insert(
        q_unassigned,
        query::state::QueryTab {
            target: Some(TargetId::CloudService {
                org: "org-free".to_owned(),
                id: "svc-free".to_owned(),
            }),
            ..query::state::QueryTab::default()
        },
    );
    assert_eq!(focused_cloud_org(&s).as_deref(), Some("org-free"));
    assert_eq!(focused_project(&s), Some(radar()));

    // 9. Fallback to `s.inventory.active_org` / `s.cloud_services.choice.active` when project has no org.
    s.projects.projects.detach_cloud_org(&radar_id);
    s.shell.tabs.close(q_unassigned);
    s.shell.tabs.close(svc_tab);
    s.shell.tabs.close(conn_tab);
    s.shell.tabs.close(lin_tab);
    s.shell.tabs.close(tbl_tab);
    s.shell.tabs.close(q_local);
    s.shell.tabs.close(home_tab);
    assert_eq!(s.shell.tabs.active(), None);

    s.cloud_services.choice.active = Some("org-saved".to_owned());
    assert_eq!(focused_cloud_org(&s).as_deref(), Some("org-saved"));

    s.inventory.set_active_org("org-live");
    assert_eq!(focused_cloud_org(&s).as_deref(), Some("org-live"));
}

#[test]
fn projects_section_renders_expanded_collapsed_access_badges_and_confirmed_prod_only() {
    let acme_id = project_id(&acme());
    let radar_id = project_id(&radar());
    let local_only_id = project_id(&local_only_dir());

    let local_prod = local_ch(&acme(), "primary", Status::Running, Some(EnvTag::Prod));
    let local_dev = local_ch(&acme(), "devbox", Status::Running, Some(EnvTag::Dev));
    let local_untagged = local_ch(&acme(), "scratch", Status::Stopped, None);
    let local_pg_srv = local_pg(&acme(), "appdb", Status::Running);
    let cloud_prod = cloud_svc(
        "org-acme",
        "svc-prod",
        "Analytics Prod",
        Status::Running,
        Some(EnvTag::Prod),
    );
    let cloud_staging = cloud_svc(
        "org-acme",
        "svc-stage",
        "Staging Warehouse",
        Status::Idle,
        Some(EnvTag::Staging),
    );
    let cloud_untagged = cloud_svc("org-acme", "svc-raw", "Raw Ingest", Status::Running, None);

    let mut rt = runtime_with(|s| {
        let fs = FakeFs::new();
        fs.set_api_key(radar(), true);
        s.projects.projects.set_fs(fs);
        projects::open(s, &acme()).unwrap();
        projects::open(s, &radar()).unwrap();
        projects::open(s, &local_only_dir()).unwrap();
        s.projects
            .projects
            .attach_cloud_org(&acme_id, "org-acme")
            .unwrap();
        s.projects
            .projects
            .attach_cloud_org(&radar_id, "org-radar")
            .unwrap();

        s.cloud_auth.check = Check::Known(oauth_active("dev@example.com"));
        s.inventory.orgs = vec![
            Org {
                id: "org-acme".to_owned(),
                name: "Acme Cloud".to_owned(),
                ..Org::default()
            },
            Org {
                id: "org-radar".to_owned(),
                name: "Radar Cloud".to_owned(),
                ..Org::default()
            },
        ];

        s.inventory.store.apply(Update {
            scope: Scope::LocalProject {
                project: acme(),
                engine: Engine::ClickHouse,
            },
            targets: vec![
                local_prod.clone(),
                local_dev.clone(),
                local_untagged.clone(),
            ],
            at: 1.0,
        });
        s.inventory.store.apply(Update {
            scope: Scope::LocalProject {
                project: acme(),
                engine: Engine::Postgres,
            },
            targets: vec![local_pg_srv.clone()],
            at: 1.0,
        });
        s.inventory.store.apply(Update {
            scope: Scope::CloudOrg("org-acme".to_owned()),
            targets: vec![
                cloud_prod.clone(),
                cloud_staging.clone(),
                cloud_untagged.clone(),
            ],
            at: 1.0,
        });
        s.env_tags.tags.set(&local_prod.id, EnvTag::Prod);
        s.env_tags.tags.set(&cloud_prod.id, EnvTag::Prod);
        s.env_tags.tags.set(&cloud_staging.id, EnvTag::Staging);
        s.inventory.store.set_env_tags(&s.env_tags.tags);
    });

    // Projects header, + action, and project rows exist.
    assert!(rt.find(PROJECTS_SECTION_KEY).is_some());
    assert!(rt.find(ADD_KEY).is_some());
    assert!(rt.find(&project_row_key(&acme_id)).is_some());
    assert!(rt.find(&project_row_key(&radar_id)).is_some());
    assert!(rt.find(&project_row_key(&local_only_id)).is_some());

    // Cloud access indicators reflect ReadOnly (lock), ReadWrite (key), and LocalOnly (dot).
    assert_eq!(
        element_label(&rt, &project_access_key(&acme_id)).as_deref(),
        Some("Cloud · read-only")
    );
    assert_eq!(
        element_label(&rt, &project_access_key(&radar_id)).as_deref(),
        Some("Cloud · read/write")
    );
    assert_eq!(
        element_label(&rt, &project_access_key(&local_only_id)).as_deref(),
        Some("Local only")
    );

    // Local ClickHouse, Local Postgres, and Cloud services are rendered while expanded.
    let lp_key = local_row_key(&local_prod.id);
    let ld_key = local_row_key(&local_dev.id);
    let lu_key = local_row_key(&local_untagged.id);
    let pg_key = local_row_key(&local_pg_srv.id);
    let cp_key = cloud_row_key(&cloud_prod.id);
    let cs_key = cloud_row_key(&cloud_staging.id);
    let cu_key = cloud_row_key(&cloud_untagged.id);

    for k in [
        &lp_key, &ld_key, &lu_key, &pg_key, &cp_key, &cs_key, &cu_key,
    ] {
        assert!(rt.find(k).is_some(), "missing expanded row {k}");
    }

    // Confirmed `prod` tag ONLY on rows — no `dev`/`staging` chips, no unconfirmed suggestions!
    assert!(
        rt.find(&format!("{lp_key}/env")).is_some(),
        "missing local prod badge"
    );
    assert!(
        rt.find(&format!("{cp_key}/env")).is_some(),
        "missing cloud prod badge"
    );
    assert!(
        rt.find(&format!("{ld_key}/env")).is_none(),
        "dev badge must not show on row"
    );
    assert!(
        rt.find(&format!("{cs_key}/env")).is_none(),
        "staging badge must not show on row"
    );
    assert!(rt.find(&format!("{cu_key}/env")).is_none());
    assert!(
        rt.find(&format!("{cu_key}/env-suggest")).is_none(),
        "unconfirmed suggested tag must not show on row"
    );

    // Version & size moved to hover tooltips.
    let lt = local_tooltip(&rt.state, &local_prod);
    assert!(lt.contains("26.9") && lt.contains(":8123"), "{lt}");
    let ct = cloud_tooltip(&cloud_prod);
    assert!(
        ct.contains("25.8") && ct.contains("aws us-east-1") && ct.contains("16–64 GB"),
        "{ct}"
    );

    // Collapsing `acme` hides its Local and Cloud child rows and pauses D-18 org polling.
    click(&mut rt, &project_toggle_key(&acme_id));
    assert!(rt.state.sidebar_v2.is_collapsed(&acme_id));
    assert!(!rt.state.inventory.is_expanded("org-acme"));
    assert!(rt.find(&lp_key).is_none());
    assert!(rt.find(&cp_key).is_none());

    // Re-expanding `acme` restores children and triggers D-18 lazy Cloud org expansion.
    click(&mut rt, &project_toggle_key(&acme_id));
    assert!(!rt.state.sidebar_v2.is_collapsed(&acme_id));
    assert!(rt.state.inventory.is_expanded("org-acme"));
    assert!(rt.find(&lp_key).is_some());
    assert!(rt.find(&cp_key).is_some());

    // Clicking the Cloud access indicator opens Project Home directly on Section::CloudAccess.
    click(&mut rt, &project_access_key(&acme_id));
    let tab = rt.state.shell.tabs.active().expect("active project tab");
    let (_, page) = rt
        .state
        .project_home
        .page_for_tab(tab)
        .expect("project home page");
    assert_eq!(page.path, acme());
    assert_eq!(page.section, Section::CloudAccess);

    // Clicking another project row opens its Project Home tab.
    click(&mut rt, &project_row_key(&radar_id));
    let tab2 = rt.state.shell.tabs.active().expect("radar project tab");
    let (_, page2) = rt
        .state
        .project_home
        .page_for_tab(tab2)
        .expect("radar page");
    assert_eq!(page2.path, radar());
}

#[test]
fn new_managed_project_dialog_validates_and_creates_project() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("wb-home");
    let store = open_store_from(Some(home.as_os_str().to_owned()), None, true);

    let mut rt = runtime_with(|s| {
        crate::persist::start(s, store);
    });

    click(&mut rt, ADD_KEY);
    assert!(rt.state.sidebar_v2.new_project.open);
    assert!(rt.find("sidebar-v2/new-project/name").is_some());

    // Submitting empty name surfaces inline error.
    click(&mut rt, "sidebar-v2/new-project/create");
    assert!(rt.find("sidebar-v2/new-project/error").is_some());
    assert!(rt.state.projects.projects.is_empty());

    // Submitting valid name creates managed project and opens Project Home.
    rt.update(|s, _| {
        s.sidebar_v2.new_project.name_edit = TextEdit::new("analytics-hub");
    });
    rt.frame(DT);
    click(&mut rt, "sidebar-v2/new-project/create");

    assert!(!rt.state.sidebar_v2.new_project.open);
    let created = std::fs::canonicalize(home.join("projects").join("analytics-hub")).unwrap();
    let proj = rt
        .state
        .projects
        .projects
        .by_path(&created)
        .expect("managed project opened");
    assert_eq!(proj.source, ProjectSource::Managed);
    assert_eq!(proj.name, "analytics-hub");
    assert_eq!(focused_project(&rt.state), Some(created));
}

#[test]
fn unassigned_orgs_list_move_to_project_and_enforce_one_to_one_invariant() {
    let acme_id = project_id(&acme());
    let local_id = project_id(&local_only_dir());

    let toml = r#"
name = "sidebar-v2-move"
chctl_version = "0.6.1"

[[rule]]
argv = ["cloud", "use", "--org-id", "org-free", "--json"]
stdout_inline = '{"version":1,"org":{"id":"org-free","name":"Free Org"}}'
"#;
    let sc = Scenario::parse(toml, Path::new(".")).expect("scenario");
    let fake = Arc::new(FakeChctl::new(sc, VecSink::new()));

    let mut rt = runtime_with(|s| {
        s.projects.projects.set_fs(FakeFs::new());
        crate::services::start_inline(s, fake.clone());
        projects::open(s, &acme()).unwrap();
        projects::open(s, &local_only_dir()).unwrap();
        s.projects
            .projects
            .attach_cloud_org(&acme_id, "org-acme")
            .unwrap();
        s.inventory.orgs = vec![
            Org {
                id: "org-acme".to_owned(),
                name: "Acme Org".to_owned(),
                ..Org::default()
            },
            Org {
                id: "org-free".to_owned(),
                name: "Free Org".to_owned(),
                ..Org::default()
            },
        ];
        // Signed out initially => unassigned section must be hidden.
        s.cloud_auth.check = Check::Known(AuthState::SignedOut);
    });

    assert!(unassigned_orgs(&rt.state).is_empty());
    assert!(rt.find(UNASSIGNED_SECTION_KEY).is_none());

    // Sign in => only `org-free` appears in Unassigned organizations.
    rt.update(|s, _| {
        s.cloud_auth.check = Check::Known(oauth_active("dev@example.com"));
    });
    for _ in 0..4 {
        rt.frame(DT);
    }
    assert!(rt.find(UNASSIGNED_SECTION_KEY).is_some());
    assert!(rt.find(&org_row_key("org-free")).is_some());
    assert!(rt.find(&org_row_key("org-acme")).is_none());
    assert!(rt.find(&move_button_key("org-free")).is_some());

    // Open Move-to-project menu: only `local_only` (no org yet) is listed, not `acme`.
    click(&mut rt, &move_button_key("org-free"));
    assert!(rt.find(MOVE_MENU_KEY).is_some());
    assert!(rt.find(&move_project_item_key(&local_id)).is_some());
    assert!(rt.find(&move_project_item_key(&acme_id)).is_none());
    assert!(rt.find(&format!("{MOVE_MENU_KEY}/new-project")).is_some());

    // 1:1 invariant: attaching `org-free` to `acme` (which already has `org-acme`) fails.
    assert!(attach_org_to_project(&mut rt.state, &acme_id, "org-free").is_err());

    // Clicking `local_only` attaches `org-free` and runs `cloud use --org-id org-free --json`.
    click(&mut rt, &move_project_item_key(&local_id));
    assert_eq!(
        rt.state
            .projects
            .projects
            .get(&local_id)
            .and_then(|p| p.cloud_org_id.as_deref()),
        Some("org-free")
    );
    assert!(rt.find(UNASSIGNED_SECTION_KEY).is_none());

    // Verify `cloud use --org-id org-free --json` ran in `local_only_dir`.
    let calls = fake.calls();
    assert!(
        calls.iter().any(|c| {
            c.args == ["cloud", "use", "--org-id", "org-free", "--json"]
                && c.cwd.as_deref() == Some(local_only_dir().as_path())
        }),
        "expected cloud use call, got: {calls:?}"
    );

    // 1:1 invariant: attaching already-assigned `org-free` to a fresh project fails.
    projects::open(&mut rt.state, Path::new("/fixture/third")).unwrap();
    let third_id = project_id(Path::new("/fixture/third"));
    assert!(attach_org_to_project(&mut rt.state, &third_id, "org-free").is_err());
}

#[test]
fn move_to_project_can_create_new_managed_project_for_unassigned_org() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("wb-home");
    let store = open_store_from(Some(home.as_os_str().to_owned()), None, true);

    let mut s = AppState::default();
    crate::persist::start(&mut s, store);
    s.cloud_auth.check = Check::Known(oauth_active("dev@example.com"));
    s.inventory.orgs = vec![Org {
        id: "org-new".to_owned(),
        name: "Northwind Analytics".to_owned(),
        ..Org::default()
    }];

    assert_eq!(unassigned_orgs(&s).len(), 1);
    let path = create_project_for_org(&mut s, "org-new").expect("managed project for org");
    let proj = s.projects.projects.by_path(&path).expect("project open");
    assert_eq!(proj.source, ProjectSource::Managed);
    assert_eq!(proj.name, "northwind-analytics");
    assert_eq!(proj.cloud_org_id.as_deref(), Some("org-new"));
    assert!(unassigned_orgs(&s).is_empty());
    assert_eq!(focused_project(&s), Some(path));
    assert_eq!(focused_cloud_org(&s).as_deref(), Some("org-new"));
}

#[test]
fn account_section_renders_signed_out_and_signed_in_states_at_bottom() {
    let mut rt = runtime_with(|s| {
        projects::fixture(s, "/fixture/acme");
        s.cloud_auth.check = Check::Known(AuthState::SignedOut);
    });

    // Signed out: Sign in + Create account.
    assert!(rt.find(account::SECTION_KEY).is_some());
    assert!(rt.find(SIGN_IN_KEY).is_some());
    assert!(rt.find(CREATE_ACCOUNT_KEY).is_some());
    assert!(rt.find(IDENTITY_KEY).is_none());
    assert!(rt.find(CONSOLE_KEY).is_none());
    assert!(rt.find(SIGN_OUT_KEY).is_none());

    // Account sits below Projects in the sidebar (order 900 > order 50).
    let (_, proj_y) = rt.find(PROJECTS_SECTION_KEY).expect("projects section");
    let (_, acct_y) = rt.find(account::SECTION_KEY).expect("account section");
    assert!(
        acct_y > proj_y,
        "account ({acct_y}) must be below projects ({proj_y})"
    );

    // Signed in: identity label + Open Cloud console + Sign out.
    rt.update(|s, _| {
        s.cloud_auth.check = Check::Known(oauth_active("alice@clickhouse.com"));
    });
    for _ in 0..4 {
        rt.frame(DT);
    }
    assert!(rt.find(SIGN_IN_KEY).is_none());
    assert!(rt.find(CREATE_ACCOUNT_KEY).is_none());
    assert_eq!(
        element_label(&rt, IDENTITY_KEY).as_deref(),
        Some("alice@clickhouse.com")
    );
    assert_eq!(
        element_label(&rt, CONSOLE_KEY).as_deref(),
        Some("Open Cloud console")
    );
    assert_eq!(
        element_label(&rt, SIGN_OUT_KEY).as_deref(),
        Some("Sign out")
    );

    // Clicking Sign out triggers confirmation dialog.
    click(&mut rt, SIGN_OUT_KEY);
    assert!(rt.state.env_tags.confirm.is_open());

    // API-key identity falls back cleanly to key name / key_id.
    let api_active = Active {
        source: AuthSource::ApiKey,
        scope: AuthScope::ReadWrite,
        identity: Some(Whoami::ApiKey(WhoamiApiKey {
            name: Some("ci-deploy-key".to_owned()),
            key_id: Some("key-123".to_owned()),
            ..WhoamiApiKey::default()
        })),
        verification: Verification::Verified,
        warning: None,
    };
    assert_eq!(account::identity_label(&api_active), "ci-deploy-key");
}
