//! Unit & runtime tests for UX v2 Projects Sidebar, noise-free Cloud org UX, top-right auth
//! consolidation, collapsed-by-default empty Remote/Agents sections, and focused-tab scope.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rune::{ElementInfo, Env, Runtime};
use wb_chctl::VecSink;
use wb_chctl::fake::{FakeChctl, Scenario};
use wb_chctl::models::cloud_auth::{
    Active, AuthScope, AuthSource, AuthState, Verification, Whoami, WhoamiUser,
};
use wb_chctl::models::cloud_orgs::Org;
use wb_core::projects::{FakeFs, ProjectCloudAccess};
use wb_core::{
    Endpoint, Engine, EnvTag, Location, Protocol, Scope, Source, Status, Target, TargetFacts,
    TargetId, Update,
};

use super::projects_section::{
    ADD_KEY, PROJECT_MENU_KEY, SECTION_KEY as PROJECTS_SECTION_KEY, cloud_row_key, local_row_key,
    open_new_project_dialog, project_access_key, project_toggle_key, select_new_project_org,
    submit_new_project_dialog, toggle_project_collapsed,
};
use super::scope::{focused_cloud_org, focused_project};
use super::unassigned::{attach_org_to_project, create_project_for_org, unassigned_orgs};
use crate::features::cloud_auth::state::Check;
use crate::features::{cloud_services, project_home, projects, query};
use crate::shell::{on_key, poll};
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

fn runtime(s: AppState) -> Runtime<AppState> {
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(on_key);
    rt.poll = Some(poll);
    rt.frame(0.0);
    settle(&mut rt);
    rt
}

fn settle(rt: &mut Runtime<AppState>) {
    for _ in 0..24 {
        rt.frame(DT);
    }
}

fn el(rt: &Runtime<AppState>, key: &str) -> Option<ElementInfo> {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
}

fn has(rt: &Runtime<AppState>, key: &str) -> bool {
    el(rt, key).is_some()
}

fn under_text(rt: &Runtime<AppState>, key: &str) -> String {
    let els = rt.elements();
    let Some(root) = els
        .iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
    else {
        return String::new();
    };
    let path = root.path.clone();
    els.iter()
        .filter(|e| !e.exiting && (e.path == path || e.path.starts_with(&format!("{path}/"))))
        .flat_map(|e| [e.label.clone(), e.text.clone()])
        .flatten()
        .collect::<Vec<_>>()
        .join(" ")
}

fn click(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(rt);
}

fn app_with_fake_fs() -> (AppState, Arc<FakeFs>) {
    let fs = FakeFs::new();
    let mut s = AppState::default();
    s.env_tags.use_store(None);
    s.projects.projects.set_fs(fs.clone());
    (s, fs)
}

fn set_signed_in(s: &mut AppState, email: &str, scope: AuthScope) {
    s.cloud_auth.check = Check::Known(AuthState::Active(Active {
        source: AuthSource::OAuth,
        scope,
        verification: Verification::Verified,
        identity: Some(Whoami::User(WhoamiUser {
            name: Some("Ada Lovelace".into()),
            email: Some(email.into()),
            ..WhoamiUser::default()
        })),
        warning: None,
    }));
}

fn set_signed_out(s: &mut AppState) {
    s.cloud_auth.check = Check::Known(AuthState::SignedOut);
}

fn local_target(project: &str, name: &str, env: Option<EnvTag>) -> Target {
    let id = TargetId::LocalClickHouse {
        project: PathBuf::from(project),
        name: name.into(),
    };
    Target {
        id,
        display_name: name.into(),
        kind: Engine::ClickHouse,
        location: Location::Local {
            project: PathBuf::from(project),
        },
        status: Status::Running,
        version: Some("25.3.1.1234".into()),
        endpoints: vec![Endpoint {
            protocol: Protocol::Http,
            host: "localhost".into(),
            port: 8123,
            tls: false,
            username: None,
        }],
        env,
        facts: TargetFacts::default(),
        source: Source::LocalClickHouseList,
        last_refreshed: 1.0,
    }
}

fn cloud_target(org: &str, id: &str, name: &str, env: Option<EnvTag>) -> Target {
    let tid = TargetId::CloudService {
        org: org.into(),
        id: id.into(),
    };
    Target {
        id: tid,
        display_name: name.into(),
        kind: Engine::ClickHouse,
        location: Location::Cloud {
            provider: "aws".into(),
            region: "us-east-1".into(),
        },
        status: Status::Running,
        version: Some("25.3.1.9999".into()),
        endpoints: Vec::new(),
        env,
        facts: TargetFacts {
            memory_gb: Some((8.0, 32.0)),
            ..TargetFacts::default()
        },
        source: Source::CloudServiceList,
        last_refreshed: 1.0,
    }
}

fn add_org(s: &mut AppState, id: &str, name: &str) {
    s.inventory.orgs.push(Org {
        id: id.into(),
        name: name.into(),
        ..Org::default()
    });
}

#[test]
fn v1_sidebar_sections_and_duplicate_auth_are_removed() {
    let (mut s, _fs) = app_with_fake_fs();
    projects::open(&mut s, Path::new("/work/acme")).unwrap();
    set_signed_in(&mut s, "ada@clickhouse.com", AuthScope::ReadOnly);
    add_org(&mut s, "org-1", "Org One");
    add_org(&mut s, "org-2", "Org Two");
    add_org(&mut s, "org-3", "Org Three");

    let rt = runtime(s);

    // v2 Projects section is present.
    assert!(has(&rt, PROJECTS_SECTION_KEY));
    // Top-right auth chip is present.
    assert!(has(&rt, "cloud_auth/chip"));

    // All v1 sidebar sections, v1 toolbar project picker, bottom Account section, and
    // Unassigned organizations noise are completely gone.
    for removed in [
        "projects/picker",
        "local_servers/section/global",
        "cloud_auth/section",
        "cloud_services/section",
        "sidebar-v2/account",
        "sidebar-v2/unassigned",
    ] {
        assert!(!has(&rt, removed), "{removed} should not be rendered");
    }

    // Remote and Agents sections exist, collapsed by default when empty.
    assert!(has(&rt, "remotes/section"));
    assert!(
        !has(&rt, "remotes/empty"),
        "Remote should start collapsed when empty"
    );
    assert!(has(&rt, "agents/section"));
    assert!(
        !has(&rt, "agents/empty"),
        "Agents should start collapsed when empty"
    );

    // Signing in with multiple unassigned orgs adds ZERO sidebar rows.
    let sidebar_text = under_text(&rt, "shell/sidebar");
    assert!(!sidebar_text.contains("Org One"), "{sidebar_text}");
    assert!(!sidebar_text.contains("Org Two"), "{sidebar_text}");
    assert!(!sidebar_text.contains("Org Three"), "{sidebar_text}");
}

#[test]
fn projects_section_renders_clean_hierarchy_and_confirmed_prod_only() {
    let (mut s, fs) = app_with_fake_fs();
    fs.set_api_key(PathBuf::from("/work/cloud-only"), true);

    let acme_id = s
        .projects
        .projects
        .open(Path::new("/work/acme"))
        .unwrap()
        .id
        .clone();
    let local_only_id = s
        .projects
        .projects
        .open(Path::new("/work/local-only"))
        .unwrap()
        .id
        .clone();
    let cloud_only_id = s
        .projects
        .projects
        .open(Path::new("/work/cloud-only"))
        .unwrap()
        .id
        .clone();
    let empty_id = s
        .projects
        .projects
        .open(Path::new("/work/empty-proj"))
        .unwrap()
        .id
        .clone();

    set_signed_in(&mut s, "ada@clickhouse.com", AuthScope::ReadOnly);
    add_org(&mut s, "org-acme", "Acme Cloud");
    add_org(&mut s, "org-cloud", "Cloud Only Org");
    s.projects
        .projects
        .attach_cloud_org(&acme_id, "org-acme")
        .unwrap();
    s.projects
        .projects
        .attach_cloud_org(&cloud_only_id, "org-cloud")
        .unwrap();

    let local_dev = local_target("/work/acme", "dev-ch", Some(EnvTag::Dev));
    let local_only_ch = local_target("/work/local-only", "solo-ch", None);
    let cloud_prod = cloud_target("org-acme", "svc-1", "prod-analytics", Some(EnvTag::Prod));
    let cloud_only_svc = cloud_target("org-cloud", "svc-2", "warehouse", None);

    s.inventory.store.apply(Update {
        scope: Scope::LocalProject {
            project: PathBuf::from("/work/acme"),
            engine: Engine::ClickHouse,
        },
        targets: vec![local_dev.clone()],
        at: 1.0,
    });
    s.inventory.store.apply(Update {
        scope: Scope::LocalProject {
            project: PathBuf::from("/work/local-only"),
            engine: Engine::ClickHouse,
        },
        targets: vec![local_only_ch.clone()],
        at: 1.0,
    });
    s.env_tags.tags.set(&cloud_prod.id, EnvTag::Prod);
    s.env_tags.tags.set(&local_dev.id, EnvTag::Dev);
    s.inventory.store.apply(Update {
        scope: Scope::CloudOrg("org-acme".into()),
        targets: vec![cloud_prod.clone()],
        at: 1.0,
    });
    s.inventory.store.apply(Update {
        scope: Scope::CloudOrg("org-cloud".into()),
        targets: vec![cloud_only_svc.clone()],
        at: 1.0,
    });
    s.inventory.set_expanded("org-acme", true);
    s.inventory.set_expanded("org-cloud", true);

    let mut rt = runtime(s);

    // Project with BOTH local and Cloud shows both sub-headings.
    assert!(has(&rt, &format!("sidebar-v2/project/{acme_id}/local")));
    assert!(has(&rt, &format!("sidebar-v2/project/{acme_id}/cloud")));
    assert!(has(&rt, &local_row_key(&local_dev.id)));
    assert!(has(&rt, &cloud_row_key(&cloud_prod.id)));

    // Local-only project omits redundant "Local" sub-heading and Cloud access icon.
    assert!(!has(
        &rt,
        &format!("sidebar-v2/project/{local_only_id}/local")
    ));
    assert!(!has(&rt, &project_access_key(&local_only_id)));
    assert!(has(&rt, &local_row_key(&local_only_ch.id)));

    // Cloud-only project omits "Local" / "No local servers" clutter.
    assert!(!has(
        &rt,
        &format!("sidebar-v2/project/{cloud_only_id}/local")
    ));
    assert!(has(
        &rt,
        &format!("sidebar-v2/project/{cloud_only_id}/cloud")
    ));
    assert!(has(&rt, &cloud_row_key(&cloud_only_svc.id)));

    // Empty project shows a single quiet "No servers yet" row.
    assert!(has(&rt, &format!("sidebar-v2/project/{empty_id}/empty")));

    // Confirmed `prod` tag appears on prod Cloud row, NOT `dev` tag or version on rows.
    assert!(has(&rt, &format!("{}/env", cloud_row_key(&cloud_prod.id))));
    assert!(!has(&rt, &format!("{}/env", local_row_key(&local_dev.id))));
    let local_text = under_text(&rt, &local_row_key(&local_dev.id));
    assert!(
        !local_text.contains("25.3"),
        "version moves to tooltip: {local_text}"
    );

    // Access badges show lock (read-only) vs key (read/write).
    assert_eq!(
        el(&rt, &project_access_key(&acme_id))
            .and_then(|e| e.label)
            .as_deref(),
        Some(ProjectCloudAccess::CloudReadOnly.label())
    );
    assert_eq!(
        el(&rt, &project_access_key(&cloud_only_id))
            .and_then(|e| e.label)
            .as_deref(),
        Some(ProjectCloudAccess::CloudReadWrite.label())
    );

    // Collapsing acme hides its children and stops polling its Cloud org.
    click(&mut rt, &project_toggle_key(&acme_id));
    assert!(!has(&rt, &local_row_key(&local_dev.id)));
    assert!(!has(&rt, &cloud_row_key(&cloud_prod.id)));
    assert!(!rt.state.inventory.is_expanded("org-acme"));

    // Expanding again re-expands the Cloud org (D-18 lazy trigger).
    rt.update(|s, _| toggle_project_collapsed(s, &acme_id));
    settle(&mut rt);
    assert!(rt.state.inventory.is_expanded("org-acme"));
    assert!(has(&rt, &cloud_row_key(&cloud_prod.id)));

    // Clicking the access badge opens Project Home on Cloud access.
    click(&mut rt, &project_access_key(&acme_id));
    let tab = rt.state.shell.tabs.active().expect("project home tab");
    let (_, page) = rt.state.project_home.page_for_tab(tab).expect("page");
    assert_eq!(page.section, project_home::Section::CloudAccess);
}

#[test]
fn new_project_dialog_can_attach_cloud_org_and_redirects_signed_out_to_top_right() {
    let (mut s, _fs) = app_with_fake_fs();
    set_signed_out(&mut s);

    let mut rt = runtime(s);

    // Signed out: clicking "+" opens dialog with "Sign in (top right)" button that opens the
    // top-right Cloud popover instead of duplicating sign-in controls.
    click(&mut rt, ADD_KEY);
    assert!(has(&rt, "sidebar-v2/new-project"));
    assert!(has(&rt, "sidebar-v2/new-project/sign-in"));
    click(&mut rt, "sidebar-v2/new-project/sign-in");
    assert!(!rt.state.sidebar_v2.new_project.open);
    assert!(rt.state.cloud_auth.popover_open);
    assert!(has(&rt, "cloud_auth/popover"));

    // Sign in and add an unassigned org + fake chctl backend for `cloud use`.
    let sc = Scenario::parse(
        r#"
        name = "test"
        chctl_version = "0.6.1"
        [[rule]]
        argv = ["cloud", "auth", "status", "--json"]
        stdout = "chctl/cloud-auth-status.oauth.json"
        [[rule]]
        argv = ["cloud", "org", "list", "--json"]
        stdout_inline = '[{"id":"org-beta","name":"Beta Analytics"}]'
        [[rule]]
        argv = ["cloud", "use", "--org-id", "org-beta", "--json"]
        stdout_inline = '{"org":{"id":"org-beta","name":"Beta Analytics"}}'
        "#,
        &wb_chctl::fake::fixtures_dir(),
    )
    .unwrap();
    let fake = Arc::new(FakeChctl::new(sc, Arc::new(VecSink::default())));
    rt.update(|s, _| {
        s.cloud_auth.popover_open = false;
        crate::services::start_inline(s, fake.clone());
        set_signed_in(s, "ada@clickhouse.com", AuthScope::ReadOnly);
        add_org(s, "org-beta", "Beta Analytics");
        open_new_project_dialog(s);
    });
    settle(&mut rt);

    // Dialog shows the unassigned org; picking it auto-fills the project name slug.
    assert!(has(&rt, "sidebar-v2/new-project/org/org-beta"));
    rt.update(|s, _| select_new_project_org(s, Some("org-beta".into())));
    settle(&mut rt);
    assert_eq!(
        rt.state.sidebar_v2.new_project.name_edit.text,
        "beta-analytics"
    );

    // Submitting creates the managed project AND attaches/pins the org.
    rt.update(|s, _| {
        let _ = submit_new_project_dialog(s).expect("create project with org");
    });
    settle(&mut rt);

    let proj = rt
        .state
        .projects
        .projects
        .project_for_org("org-beta")
        .expect("org-beta attached");
    assert_eq!(proj.name, "beta-analytics");
    assert!(unassigned_orgs(&rt.state).is_empty());
    assert!(
        fake.calls()
            .iter()
            .any(|c| c.args == ["cloud", "use", "--org-id", "org-beta", "--json"]),
        "expected cloud use --org-id call"
    );
}

#[test]
fn org_attachment_enforces_one_to_one_invariant() {
    let (mut s, _fs) = app_with_fake_fs();
    let alpha_id = s
        .projects
        .projects
        .open(Path::new("/work/alpha"))
        .unwrap()
        .id
        .clone();
    let beta_id = s
        .projects
        .projects
        .open(Path::new("/work/beta"))
        .unwrap()
        .id
        .clone();

    set_signed_in(&mut s, "ada@clickhouse.com", AuthScope::ReadOnly);
    add_org(&mut s, "org-1", "Org One");
    add_org(&mut s, "org-2", "Org Two");

    attach_org_to_project(&mut s, &alpha_id, "org-1").unwrap();
    // Same org cannot be attached to a second project.
    assert!(attach_org_to_project(&mut s, &beta_id, "org-1").is_err());
    // Project already having an org cannot take a second org.
    assert!(attach_org_to_project(&mut s, &alpha_id, "org-2").is_err());

    // Creating a new managed project for an unassigned org works and attaches it.
    let path = create_project_for_org(&mut s, "org-2").unwrap();
    let proj = s.projects.projects.by_path(&path).unwrap();
    assert_eq!(proj.cloud_org_id.as_deref(), Some("org-2"));
}

#[test]
fn project_row_context_menu_and_top_right_console_work() {
    let (mut s, _fs) = app_with_fake_fs();
    let acme_id = s
        .projects
        .projects
        .open(Path::new("/work/acme"))
        .unwrap()
        .id
        .clone();
    set_signed_in(&mut s, "ada@clickhouse.com", AuthScope::ReadOnly);

    let mut rt = runtime(s);

    // Open project context menu via state (equivalent to right-click).
    rt.update(|s, _| {
        s.sidebar_v2.project_menu =
            Some((acme_id.clone(), rune::PointerPress { x: 80.0, y: 120.0 }));
        s.sidebar_v2.changed();
    });
    settle(&mut rt);
    assert!(has(&rt, PROJECT_MENU_KEY));

    // Top-right Cloud popover carries "Open Cloud console" when signed in.
    rt.update(|s, _| {
        s.sidebar_v2.project_menu = None;
        crate::features::cloud_auth::open_popover(s);
    });
    settle(&mut rt);
    assert!(has(&rt, "cloud_auth/popover"));
    assert!(has(&rt, "cloud_auth/popover/console"));
    assert!(has(&rt, "cloud_auth/logout"));
}

#[test]
fn focused_project_and_cloud_org_resolve_across_tab_kinds_and_fallbacks() {
    let (mut s, _fs) = app_with_fake_fs();
    let alpha_id = s
        .projects
        .projects
        .open(Path::new("/work/alpha"))
        .unwrap()
        .id
        .clone();
    let beta_id = s
        .projects
        .projects
        .open(Path::new("/work/beta"))
        .unwrap()
        .id
        .clone();
    s.projects
        .projects
        .attach_cloud_org(&alpha_id, "org-alpha")
        .unwrap();
    s.projects
        .projects
        .attach_cloud_org(&beta_id, "org-beta")
        .unwrap();
    s.projects.projects.activate(&alpha_id);

    // No open tab -> falls back to active project.
    assert_eq!(focused_project(&s), Some(PathBuf::from("/work/alpha")));
    assert_eq!(focused_cloud_org(&s).as_deref(), Some("org-alpha"));

    // Focused Project Home tab overrides active project.
    project_home::open(&mut s, Path::new("/work/beta"));
    assert_eq!(focused_project(&s), Some(PathBuf::from("/work/beta")));
    assert_eq!(focused_cloud_org(&s).as_deref(), Some("org-beta"));

    // Focused Query tab on a Local target resolves that target's project and attached org.
    let qtab = s.shell.tabs.open_as(query::KIND, false);
    s.query.tabs.insert(
        qtab,
        query::state::QueryTab {
            target: Some(TargetId::LocalClickHouse {
                project: PathBuf::from("/work/alpha"),
                name: "dev".into(),
            }),
            ..query::state::QueryTab::default()
        },
    );
    s.shell.tabs.activate(qtab);
    assert_eq!(focused_project(&s), Some(PathBuf::from("/work/alpha")));
    assert_eq!(focused_cloud_org(&s).as_deref(), Some("org-alpha"));

    // Focused Cloud service tab resolves the org directly and maps back to its owning project.
    let svc_tid = TargetId::CloudService {
        org: "org-beta".into(),
        id: "svc-9".into(),
    };
    cloud_services::page::open(&mut s, &svc_tid);
    assert_eq!(focused_cloud_org(&s).as_deref(), Some("org-beta"));
    assert_eq!(focused_project(&s), Some(PathBuf::from("/work/beta")));
}
