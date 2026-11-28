#![allow(clippy::expect_used, clippy::unwrap_used)]
//! `rune::Runtime` tests of the projects feature on the inline fake.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rune::{Env, FileDialogKind, Runtime};
use wb_chctl::fake::{Scenario, scenarios_dir};
use wb_chctl::{FakeChctl, VecSink};
use wb_core::projects::{FakeFs, project_id};

use super::scenes::{ACME, BILLING, INIT, TWO};
use super::*;

const DT: f64 = 1.0 / 60.0;

fn state(scenario: &str, fs: Arc<FakeFs>) -> (AppState, Arc<FakeChctl>) {
    let sc = Scenario::load(&scenarios_dir().join(scenario)).expect("scenario");
    let fake = Arc::new(FakeChctl::new(sc, VecSink::new()));
    let mut s = AppState::default();
    s.projects.projects.set_fs(fs);
    crate::services::start_inline(&mut s, fake.clone());
    (s, fake)
}

fn runtime(s: AppState) -> Runtime<AppState> {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    rt
}

fn frames(rt: &mut Runtime<AppState>, secs: f64) {
    for _ in 0..(secs / DT).ceil() as usize {
        rt.frame(DT);
    }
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

fn click(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(DT);
}

fn section(path: &str) -> String {
    format!("projects/section/{}", project_id(Path::new(path)))
}

/// WB-012's row of server `name` in project `path`.
fn server_row(path: &str, name: &str) -> String {
    crate::features::local_servers::rows::row_key(&wb_core::TargetId::LocalClickHouse {
        project: path.into(),
        name: name.into(),
    })
}

/// ⇧⌘O through the action registry, as the shortcut dispatches it.
fn open_shortcut(rt: &mut Runtime<AppState>) {
    rt.update(|s, tx| (OPEN.run)(s, tx));
    rt.frame(DT);
}

#[test]
fn the_folder_dialog_opens_a_project_and_cancel_changes_nothing() {
    let (s, _) = state(TWO, FakeFs::new());
    let mut rt = runtime(s);
    assert!(rt.find("projects/empty/open").is_some());
    assert_eq!(label(&rt, "projects/picker").as_deref(), Some("Project"));

    open_shortcut(&mut rt);
    let (kind, options) = rt.file_dialog().expect("a folder dialog");
    assert_eq!(kind, FileDialogKind::Folder);
    assert_eq!(options.title, "Open project");
    rt.resolve_file_dialog(None).unwrap();
    frames(&mut rt, 0.1);
    assert!(
        rt.state.projects.projects.is_empty(),
        "cancel opened something"
    );
    assert!(rt.find("projects/empty/open").is_some());

    // The sidebar's empty row asks too.
    click(&mut rt, "projects/empty/open");
    assert!(rt.file_dialog().is_some());
    rt.resolve_file_dialog(Some(PathBuf::from(ACME))).unwrap();
    frames(&mut rt, 0.1);
    assert_eq!(rt.state.projects.active_path(), Some(Path::new(ACME)));
    assert_eq!(
        label(&rt, &section(ACME)).as_deref(),
        Some("Local · /fixture/acme")
    );
    assert!(rt.find(&format!("{}/active", section(ACME))).is_some());
    // WB-012's rows replace the summary line.
    assert!(rt.find(&server_row(ACME, "default")).is_some());
    assert!(rt.find(&server_row(ACME, "dev")).is_some());
    assert!(rt.find("projects/empty/open").is_none());
}

#[test]
fn a_file_shows_an_inline_error_in_the_picker() {
    let fs = FakeFs::new();
    fs.mark_file("/fixture/notes.txt");
    let (s, _) = state(TWO, fs);
    let mut rt = runtime(s);
    open_shortcut(&mut rt);
    rt.resolve_file_dialog(Some(PathBuf::from("/fixture/notes.txt")))
        .unwrap();
    frames(&mut rt, 0.1);
    let err = label(&rt, "projects/picker/error").expect("an inline error");
    assert!(err.contains("not a folder"), "{err}");
    assert!(rt.state.projects.projects.is_empty());
}

#[test]
fn every_local_invocation_runs_in_the_active_project() {
    let (mut s, fake) = state(INIT, FakeFs::new());
    fixture(&mut s, ACME);
    let mut rt = runtime(s);
    frames(&mut rt, 6.0);
    rt.update(|s, _| init(s));
    frames(&mut rt, 0.2);
    let calls = fake.calls();
    let local: Vec<_> = calls
        .iter()
        .filter(|c| c.args.first().map(String::as_str) == Some("local"))
        .filter(|c| !c.args.iter().any(|a| a == "--global"))
        .collect();
    assert!(local.len() >= 5, "{calls:?}");
    assert!(local.iter().any(|c| c.args == ["local", "init", "--json"]));
    for c in local {
        assert_eq!(c.cwd.as_deref(), Some(Path::new(ACME)), "{c:?}");
    }
    // "all projects" is collapsed: no `--global` (WB-012).
    assert!(!calls.iter().any(|c| c.args.iter().any(|a| a == "--global")));
}

#[test]
fn init_lists_the_created_paths_and_hides_the_item() {
    let (mut s, fake) = state(INIT, FakeFs::new());
    fixture(&mut s, ACME);
    let mut rt = runtime(s);
    click(&mut rt, "projects/picker");
    assert!(rt.find("projects/picker/init").is_some());
    click(&mut rt, "projects/picker/init");
    frames(&mut rt, 0.2);
    let n = fake
        .calls()
        .iter()
        .filter(|c| c.args == ["local", "init", "--json"])
        .count();
    assert_eq!(n, 1);
    let job = rt.state.jobs.runner.jobs().next().expect("a job");
    assert_eq!(job.spec.title, "Initialize /fixture/acme");
    assert!(rt.find(&format!("toast/job-{}", job.id.0)).is_some());
    let texts: Vec<String> = rt
        .elements()
        .iter()
        .filter_map(|e| e.text.clone())
        .collect();
    let all = texts.join(" | ");
    assert!(
        all.contains("Created .clickhouse/, clickhouse/, postgres/"),
        "{all}"
    );
    assert!(rt.state.projects.active().unwrap().initialized);
    click(&mut rt, "projects/picker");
    assert!(rt.find("projects/picker/list").is_some());
    assert!(rt.find("projects/picker/init").is_none(), "still offered");

    // Again (the action stays available): nothing new, "Already initialized".
    rt.update(|s, _| init(s));
    frames(&mut rt, 0.2);
    let already = rt
        .elements()
        .iter()
        .any(|e| e.text.as_deref() == Some("Already initialized"));
    assert!(already);
}

#[test]
fn a_failed_init_shows_the_message_and_copies_the_command() {
    let (mut s, _) = state(INIT, FakeFs::new());
    fixture(&mut s, "/fixture/readonly");
    let mut rt = runtime(s);
    rt.update(|s, _| init(s));
    frames(&mut rt, 0.2);
    let st = &rt.state;
    assert!(!st.projects.active().unwrap().initialized);
    assert_eq!(
        st.projects.failed_command.as_deref(),
        Some("cd /fixture/readonly && clickhousectl local init --json")
    );
    let els = rt.elements();
    assert!(
        els.iter()
            .any(|e| e.text.as_deref() == Some("Local I/O operation failed"))
    );
    assert!(els.iter().any(|e| {
        e.label.as_deref() == Some("Copy command") || e.text.as_deref() == Some("Copy command")
    }));
    assert!((COPY_INIT_COMMAND.enabled)(&rt.state).is_ok());
}

#[test]
fn switching_refreshes_the_new_project_at_once_and_close_drops_its_rows() {
    let (mut s, fake) = state(TWO, FakeFs::new());
    fixture(&mut s, BILLING);
    fixture(&mut s, ACME);
    let mut rt = runtime(s);
    frames(&mut rt, 1.0);
    // Billing's first list has `billing` only; its second adds `reports`.
    assert!(rt.find(&server_row(BILLING, "billing")).is_some());
    assert!(rt.find(&server_row(BILLING, "reports")).is_none());
    let billing_calls = |f: &FakeChctl| {
        f.calls()
            .iter()
            .filter(|c| {
                c.args == ["local", "clickhouse", "list", "--json"]
                    && c.cwd.as_deref() == Some(Path::new(BILLING))
            })
            .count()
    };
    assert_eq!(billing_calls(&fake), 1);
    click(&mut rt, "projects/picker");
    click(
        &mut rt,
        &format!("projects/picker/item/{}", project_id(Path::new(BILLING))),
    );
    frames(&mut rt, 0.1);
    assert_eq!(billing_calls(&fake), 2, "no refresh on switch");
    assert_eq!(rt.state.projects.active_path(), Some(Path::new(BILLING)));
    assert!(rt.find(&server_row(BILLING, "reports")).is_some());
    // The active section is first: billing's header sits above acme's.
    let y = |rt: &Runtime<AppState>, k: &str| rt.find(k).unwrap().1;
    assert!(y(&rt, &section(BILLING)) < y(&rt, &section(ACME)));

    // Closing billing: its section and rows go, acme becomes active and refreshes.
    rt.update(|s, tx| (CLOSE.run)(s, tx));
    frames(&mut rt, 0.1);
    assert!(rt.find(&section(BILLING)).is_none());
    assert_eq!(rt.state.projects.active_path(), Some(Path::new(ACME)));
    let stray = rt
        .state
        .inventory
        .store
        .iter()
        .filter(|t| super::listed_project(t) == Some(Path::new(BILLING)))
        .count();
    assert_eq!(stray, 0);
    assert!(
        !rt.state
            .inventory
            .scheduler
            .is_watched(&RefreshKind::LocalProject(BILLING.into()))
    );
    assert_eq!(require_project(&rt.state), Ok(()));
    rt.update(|s, tx| (CLOSE.run)(s, tx));
    frames(&mut rt, 0.1);
    assert_eq!(require_project(&rt.state), Err(NO_PROJECT));
    assert!(rt.find("projects/empty/open").is_some());
}

#[test]
fn projects_survive_a_restart_through_workspace_json() {
    use wb_core::persist::open_store_from;

    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join(".clickhouse").join("workbench");
    let real = dir.path().join("acme");
    std::fs::create_dir_all(&real).unwrap();
    let real = std::fs::canonicalize(&real).unwrap();
    let store = open_store_from(Some(home.as_os_str().to_owned()), None, true);
    let mut s = AppState::default();
    crate::persist::start(&mut s, store);
    open(&mut s, &real).unwrap();
    s.store.flush();
    drop(s);

    let store = open_store_from(Some(home.as_os_str().to_owned()), None, true);
    let mut s = AppState::default();
    crate::persist::start(&mut s, store);
    assert_eq!(s.projects.active_path(), Some(real.as_path()));
    assert_eq!(s.projects.projects.recents().len(), 1);
    assert!(
        s.inventory
            .scheduler
            .is_watched(&RefreshKind::LocalProject(real.clone()))
    );
}

#[test]
fn create_managed_project_creates_watches_and_opens_project_home() {
    use wb_core::persist::open_store_from;
    use wb_core::projects::ProjectSource;

    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("wb-home");
    let store = open_store_from(Some(home.as_os_str().to_owned()), None, true);
    let mut s = AppState::default();
    crate::persist::start(&mut s, store);

    assert_eq!(managed_projects_root(&s), home.join("projects"));

    let path = create_managed_project(&mut s, "acme-shop").expect("managed project");
    let expected = std::fs::canonicalize(home.join("projects").join("acme-shop")).unwrap();
    assert_eq!(path, expected);
    assert!(path.is_dir());

    let project = s.projects.projects.by_path(&path).expect("open project");
    assert_eq!(project.source, ProjectSource::Managed);
    assert_eq!(project.name, "acme-shop");
    assert!(
        s.inventory
            .scheduler
            .is_watched(&RefreshKind::LocalProject(path.clone()))
    );

    let active_tab = s.shell.tabs.active().expect("Project Home tab opened");
    assert_eq!(
        s.shell.tabs.get(active_tab).map(|t| t.kind),
        Some(crate::features::project_home::KIND)
    );
    let (_, page) = s
        .project_home
        .page_for_tab(active_tab)
        .expect("project home page");
    assert_eq!(page.path, path);

    assert!(create_managed_project(&mut s, "../escape").is_err());
    assert!(create_managed_project(&mut s, "").is_err());
}
