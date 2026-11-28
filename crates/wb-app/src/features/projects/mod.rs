//! `projects` (WB-011): the directories the app runs project-scoped clickhousectl commands in.
//!
//! - [`State::active_path`] is *the* active project: the `cwd` of every local chctl invocation
//!   the app makes on its behalf, of Cloud invocations (WB-016's `cloud_cwd()` reads it) and of
//!   `.env` writes. `wb_core::projects::Projects` holds the open projects, the active one and the
//!   recents.
//! - Opening a project `watch`es its `RefreshKind::LocalProject(path)`; closing `unwatch`es it
//!   and drops its rows from the inventory (its servers keep running: chctl owns them).
//!   Activating one refreshes it at once.
//! - The toolbar picker ([`picker`]) lists open projects, recents, "Open folder…" (a folder
//!   dialog), "Initialize this project" and "Close project". "Initialize" runs `local init
//!   --json` as a WB-010 job; [`tap`] keeps its output so the toast lists the created paths.
//! - Persistence: open projects in `workspace.json`'s `open_projects`, the active project and
//!   the recents in `extra.projects` (WB-007's store; `persist.rs` calls `restore`/`save_to`).
//! - Sidebar: one "Local · <display>" section per open project, the active one first and marked,
//!   its rows WB-012's (`local_servers::sections::fill`), or one "Open a project folder…" row
//!   when none is open. "Local · all projects" is WB-012's, from
//!   `local clickhouse list --global` ([`wb_core::projects::Projects::group_global`]).
//! - Fake chctl, fake folders: on a fake chctl (headless runs, scenes, tests) projects use
//!   `wb_core::projects::FakeFs`, so `/fixture/acme` opens without existing.
//!
//! Keys: `projects/picker`, `projects/picker/list`, `projects/picker/item/<id>`,
//! `projects/picker/recent/<id>` (`…/remove`), `projects/picker/open-folder`,
//! `projects/picker/init`, `projects/picker/close`, `projects/picker/error`,
//! `projects/section/<id>` (`…/active`), `projects/empty/open`.

pub mod picker;
pub mod scenes;
pub mod tap;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use rune::{FileDialogOptions, Tx};
use rune_kit::{SidebarRow, SidebarSection};
use wb_chctl::models::local_init::LocalInit;
use wb_chctl::models::local_servers::ServerList;
use wb_core::jobs::{InvocationSpec, StepSpec};
use wb_core::projects::{FakeFs, Project, ProjectError, ProjectId, Projects};
use wb_core::{Engine, JobId, JobSpec, JobState, RefreshKind, Scope, Source, TargetId, Update};

use crate::action::Action;
use crate::feature::{Feature, SidebarSpec, ToolbarSlot, ToolbarSpec, ViewCtx};
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::state::AppState;

pub use tap::Tap;

pub static FEATURE: Feature = Feature {
    id: "projects",
    toolbar: &[ToolbarSpec {
        slot: ToolbarSlot::Leading,
        order: 100,
        build: picker::build,
    }],
    sidebar: Some(SidebarSpec {
        order: 100,
        sections,
    }),
    overlays: Some(picker::overlay),
    poll: Some(poll),
    ..Feature::NONE
};

/// Why a local lifecycle action is disabled with no project open (its tooltip).
pub const NO_PROJECT: &str = "Open a project first";

/// `AppState::projects`.
#[derive(Default)]
pub struct State {
    pub projects: Projects,
    /// The toolbar picker is open.
    pub picker_open: bool,
    /// Why the last folder couldn't be opened, shown inline in the picker.
    pub error: Option<String>,
    /// The `local init` job in flight.
    pub init: Option<InitRun>,
    /// The command behind the last failed `local init`, for "Copy command".
    pub failed_command: Option<String>,
    /// Output tapped from the drivers ([`tap`]).
    pub tap: Tap,
    /// The last `local init` output per project folder, until its job's end lands.
    init_out: Vec<(PathBuf, LocalInit)>,
    /// `projects.generation()` last saved to `workspace.json`.
    saved: u64,
    /// `inventory.store.generation()` last checked for rows of closed projects.
    checked_store: u64,
}

/// A `local init` job and the project it initializes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InitRun {
    pub job: JobId,
    pub project: ProjectId,
    pub path: PathBuf,
    pub display: String,
}

impl State {
    /// The active project's path: the `cwd` of every project-scoped chctl invocation.
    pub fn active_path(&self) -> Option<&Path> {
        self.projects.active_path()
    }

    pub fn active(&self) -> Option<&Project> {
        self.projects.active()
    }
}

/// `enabled` for local lifecycle actions (WB-013, WB-015): a project must be open.
pub fn require_project(s: &AppState) -> Result<(), &'static str> {
    s.projects.active().map(|_| ()).ok_or(NO_PROJECT)
}

/// `projects.open` (⇧⌘O): the folder dialog.
pub static OPEN: Action = Action {
    id: "projects.open",
    title: "Open project folder…",
    section: "Projects",
    keywords: &["project", "folder", "directory", "cwd"],
    shortcut: Some("shift+cmd+o"),
    run: open_folder,
    ..Action::BASE
};

/// `projects.switch`: the picker.
pub static SWITCH: Action = Action {
    id: "projects.switch",
    title: "Switch project…",
    section: "Projects",
    keywords: &["project", "folder", "recent"],
    run: |s, _| {
        s.projects.picker_open = true;
        s.projects.projects.refresh_missing();
    },
    ..Action::BASE
};

/// `projects.init`: `local init --json` in the active project.
pub static INIT: Action = Action {
    id: "projects.init",
    title: "Initialize this project",
    section: "Projects",
    keywords: &["project", "init", ".clickhouse", "scaffold"],
    command_preview: Some(|_| Some(init_spec(None).display())),
    enabled: init_enabled,
    run: |s, _| init(s),
    ..Action::BASE
};

/// `projects.close`.
pub static CLOSE: Action = Action {
    id: "projects.close",
    title: "Close project",
    section: "Projects",
    keywords: &["project", "folder"],
    enabled: require_project,
    run: |s, _| {
        if let Some(id) = s.projects.active().map(|p| p.id.clone()) {
            close(s, &id);
        }
    },
    ..Action::BASE
};

/// `projects.copy-init-command`: the failed-init toast's "Copy command".
pub static COPY_INIT_COMMAND: Action = Action {
    id: "projects.copy-init-command",
    title: "Copy the project initialization command",
    section: "Projects",
    keywords: &["project", "init", "copy"],
    enabled: |s| {
        s.projects
            .failed_command
            .as_ref()
            .map(|_| ())
            .ok_or("No failed initialization")
    },
    run: |s, tx| {
        if let Some(c) = &s.projects.failed_command {
            tx.copy(c.clone());
        }
    },
    ..Action::BASE
};

fn init_enabled(s: &AppState) -> Result<(), &'static str> {
    require_project(s)?;
    if s.projects.init.is_some() {
        return Err("Already initializing");
    }
    Ok(())
}

/// Asks for a folder and opens it. Cancel does nothing.
pub fn open_folder(s: &mut AppState, tx: &mut Tx) {
    s.projects.picker_open = false;
    let options = FileDialogOptions {
        title: "Open project".into(),
        ..FileDialogOptions::default()
    };
    tx.open_folder(options, |s: &mut AppState, result, _tx| match result {
        Ok(Some(path)) => {
            if let Err(e) = open(s, &path) {
                s.projects.error = Some(e.to_string());
                s.projects.picker_open = true;
            }
        }
        Ok(None) => {}
        Err(e) => {
            s.projects.error = Some(format!("The folder dialog failed: {e}"));
            s.projects.picker_open = true;
        }
    });
}

/// Opens (or re-activates) the folder at `path` and refreshes it at once.
pub fn open(s: &mut AppState, path: &Path) -> Result<(), ProjectError> {
    let p = s.projects.projects.open(path)?.path.clone();
    s.projects.error = None;
    s.projects.picker_open = false;
    sync_watch(s);
    s.inventory
        .scheduler
        .refresh_now(&RefreshKind::LocalProject(p));
    save(s);
    Ok(())
}

/// Root directory for Workbench-managed project folders (`<WB_HOME>/projects` or
/// `~/.clickhouse/workbench/projects`).
pub fn managed_projects_root(s: &AppState) -> PathBuf {
    let base = s
        .store
        .store()
        .root()
        .map(Path::to_path_buf)
        .or_else(|| s.cloud_auth.dirs.as_ref().and_then(|d| d.wb_root.clone()))
        .or_else(|| wb_core::persist::Paths::from_env().map(|p| p.root))
        .unwrap_or_else(|| std::env::temp_dir().join("clickhouse-workbench"));
    base.join("projects")
}

/// Creates a new Workbench-managed project folder under [`managed_projects_root`], opens its
/// Project Home tab, watches and schedules a local refresh, and saves the workspace.
pub fn create_managed_project(s: &mut AppState, name: &str) -> Result<PathBuf, String> {
    let root = managed_projects_root(s);
    let path = s
        .projects
        .projects
        .create_managed(name, &root)
        .map_err(|e| e.to_string())?
        .path
        .clone();
    s.projects.error = None;
    s.projects.picker_open = false;
    sync_watch(s);
    s.inventory
        .scheduler
        .refresh_now(&RefreshKind::LocalProject(path.clone()));
    crate::features::project_home::open(s, &path);
    save(s);
    Ok(path)
}

/// Activates the open project `id`; the inventory is re-scoped, not cleared, and its refresh
/// runs at once.
pub fn activate(s: &mut AppState, id: &ProjectId) {
    s.projects.picker_open = false;
    if !s.projects.projects.activate(id) {
        return;
    }
    if let Some(p) = s.projects.active_path().map(Path::to_owned) {
        s.inventory
            .scheduler
            .refresh_now(&RefreshKind::LocalProject(p));
    }
    save(s);
}

/// Closes `id`: its section and rows go; its servers keep running.
pub fn close(s: &mut AppState, id: &ProjectId) {
    s.projects.picker_open = false;
    s.projects.projects.close(id);
    sync_watch(s);
    if let Some(p) = s.projects.active_path().map(Path::to_owned) {
        s.inventory
            .scheduler
            .refresh_now(&RefreshKind::LocalProject(p));
    }
    save(s);
}

/// "Remove from recents".
pub fn remove_recent(s: &mut AppState, id: &ProjectId) {
    if s.projects.projects.remove_recent(id) {
        save(s);
    }
}

/// For scenes and tests: fake folders (if not already), then opens `path`.
pub fn fixture(s: &mut AppState, path: &str) {
    use_fake_fs(s);
    if let Err(e) = open(s, Path::new(path)) {
        s.projects.error = Some(e.to_string());
    }
}

/// Fake chctl, fake folders: keeps a fake that a scene already set up.
pub fn use_fake_fs(s: &mut AppState) {
    if !s.projects.projects.fs().is_fake() {
        s.projects.projects.set_fs(FakeFs::new());
    }
}

/// The `local init` job for `path`.
fn init_spec(path: Option<&Path>) -> InvocationSpec {
    InvocationSpec::mutating(tap::INIT.iter().copied()).cwd(path.map(Path::to_owned))
}

/// `projects.init`: `local init --json` as a short job in the active project.
pub fn init(s: &mut AppState) {
    if init_enabled(s).is_err() {
        return;
    }
    let Some(p) = s.projects.active().cloned() else {
        return;
    };
    s.projects.picker_open = false;
    let spec = JobSpec {
        title: format!("Initialize {}", p.display),
        target: None,
        steps: vec![StepSpec::Run {
            label: "Initialize the project".into(),
            inv: init_spec(Some(&p.path)),
        }],
    };
    let job = s.jobs.runner.start(spec);
    s.projects.init = Some(InitRun {
        job,
        project: p.id,
        path: p.path,
        display: p.display,
    });
}

/// `cd <path> && clickhousectl local init --json`.
pub fn init_command(path: &Path) -> String {
    format!(
        "cd {} && {}",
        wb_chctl::invocation::shell_quote(&path.to_string_lossy()),
        init_spec(None).display()
    )
}

/// Restores the projects from `workspace.json` at start (`persist::start`) and watches them.
pub fn restore(s: &mut AppState, ws: &wb_core::persist::WorkspaceFile) {
    s.projects.projects.restore(ws);
    s.projects.saved = s.projects.projects.generation();
    sync_watch(s);
}

/// Saves `workspace.json` now (projects change rarely; the writer coalesces).
fn save(s: &mut AppState) {
    s.projects.saved = s.projects.projects.generation();
    crate::persist::save_workspace(s);
}

/// Watches exactly the open projects: a newly open one is due at once; a closed one is
/// unwatched and its rows leave the inventory.
pub fn sync_watch(s: &mut AppState) {
    let open: BTreeSet<PathBuf> = s
        .projects
        .projects
        .open_projects()
        .iter()
        .map(|p| p.path.clone())
        .collect();
    let sched = &mut s.inventory.scheduler;
    for k in sched.kinds() {
        if let RefreshKind::LocalProject(p) = &k
            && !open.contains(p)
        {
            sched.unwatch(&k);
            purge(&mut s.inventory.store, p);
        }
    }
    let sched = &mut s.inventory.scheduler;
    for p in open {
        let k = RefreshKind::LocalProject(p);
        if !sched.is_watched(&k) {
            sched.watch(k);
        }
    }
}

/// Drops a closed project's rows (both engines' scopes).
fn purge(store: &mut wb_core::InventoryStore, p: &Path) {
    for engine in [Engine::ClickHouse, Engine::Postgres] {
        store.apply(Update {
            scope: Scope::LocalProject {
                project: p.to_owned(),
                engine,
            },
            targets: Vec::new(),
            at: 0.0,
        });
    }
}

/// The project a target belongs to, if it is a local one from a project list.
fn listed_project(t: &wb_core::Target) -> Option<&Path> {
    if !matches!(
        t.source,
        Source::LocalClickHouseList | Source::LocalPostgresList
    ) {
        return None;
    }
    match &t.id {
        TargetId::LocalClickHouse { project, .. } | TargetId::LocalPostgres { project, .. } => {
            Some(project)
        }
        _ => None,
    }
}

/// A refresh that was in flight when its project closed can still land: drop its rows.
fn drop_closed_rows(s: &mut AppState) -> bool {
    let g = s.inventory.store.generation();
    if g == s.projects.checked_store {
        return false;
    }
    let stray: BTreeSet<PathBuf> = s
        .inventory
        .store
        .iter()
        .filter_map(listed_project)
        .filter(|p| s.projects.projects.by_path(p).is_none())
        .map(Path::to_owned)
        .collect();
    for p in &stray {
        purge(&mut s.inventory.store, p);
    }
    s.projects.checked_store = s.inventory.store.generation();
    !stray.is_empty()
}

/// Lands what the drivers tapped: chctl's spelling of a project (re-key) and `local init`'s
/// created paths (kept for [`land_init`]).
pub(super) fn land_tapped(s: &mut AppState) {
    for t in s.projects.tap.take() {
        let Some(cwd) = t.cwd else { continue };
        if t.args.iter().eq(tap::INIT.iter()) {
            if let Ok(l) = wb_chctl::decode::<LocalInit>(&t.stdout) {
                s.projects.init_out.retain(|(p, _)| p != &cwd);
                s.projects.init_out.push((cwd, l));
            }
            continue;
        }
        let Ok(list) = wb_chctl::decode::<ServerList>(&t.stdout) else {
            continue;
        };
        let Some(scope) = list.project_scope.and_then(|p| p.path) else {
            continue;
        };
        if s.projects
            .projects
            .adopt_scope_path(&cwd, Path::new(&scope))
            .is_some()
        {
            sync_watch(s);
            save(s);
        }
    }
}

/// The init job's end: mark the project initialized and replace the job's toast with one that
/// lists what was created, or the error with "Copy command".
pub(super) fn land_init(s: &mut AppState) -> bool {
    let Some(run) = s.projects.init.clone() else {
        return false;
    };
    let Some(job) = s.jobs.runner.job(run.job) else {
        s.projects.init = None;
        return true;
    };
    let state = job.state.clone();
    if !state.is_finished() {
        return false;
    }
    s.projects.init = None;
    // The job's own toast (`toast/job-<id>`), replaced.
    let key = format!("job-{}", run.job.0);
    let toast = match state {
        JobState::Succeeded => {
            s.projects.projects.set_initialized(&run.project, true);
            let out = s.projects.init_out.iter().position(|(p, _)| p == &run.path);
            let paths = out
                .map(|i| s.projects.init_out.remove(i).1.paths)
                .unwrap_or_default();
            let body = if paths.is_empty() {
                "Already initialized".to_owned()
            } else {
                format!("Created {}", paths.join(", "))
            };
            ToastSpec {
                key,
                title: format!("Initialized {}", run.display),
                body: Some(body),
                kind: ToastKind::Success,
                action: None,
            }
        }
        JobState::Failed { error, .. } => {
            s.projects.projects.recheck_initialized(&run.project);
            s.projects.failed_command = Some(init_command(&run.path));
            ToastSpec {
                key,
                title: format!("Initialize {} failed", run.display),
                body: Some(error.message),
                kind: ToastKind::Failure,
                action: Some(("Copy command", COPY_INIT_COMMAND.id)),
            }
        }
        // Cancelled or unknown: the job's own toast says so.
        _ => {
            s.projects.projects.recheck_initialized(&run.project);
            return true;
        }
    };
    s.toasts.push(toast);
    true
}

/// The `FEATURE` poll: tapped output, the init job, watched kinds, stray rows, saving.
fn poll(s: &mut AppState, _now: f64, _tx: &mut Tx) -> bool {
    let before = s.projects.projects.generation();
    land_tapped(s);
    let mut changed = land_init(s);
    changed |= drop_closed_rows(s);
    if s.projects.projects.generation() != s.projects.saved {
        sync_watch(s);
        save(s);
    }
    changed || before != s.projects.projects.generation()
}

/// The sidebar's Local sections: one per open project (active first), or the "Open a project
/// folder…" row.
fn sections(s: &AppState, vcx: &mut ViewCtx<'_>) -> Vec<SidebarSection> {
    let th = vcx.th;
    let k = th.kit;
    if s.projects.projects.is_empty() {
        let row = SidebarRow::new("Open a project folder…")
            .detail("⇧⌘O")
            .on_select(|s: &mut AppState, tx: &mut Tx| open_folder(s, tx))
            .build(k)
            .key("projects/empty/open")
            .help("Choose the folder clickhousectl's local commands run in");
        return vec![SidebarSection::new("Local").key("projects/empty").row(row)];
    }
    let active = s.projects.active().map(|p| p.id.clone());
    s.projects
        .projects
        .ordered()
        .into_iter()
        .map(|p| {
            let key = format!("projects/section/{}", p.id);
            let mut section =
                SidebarSection::new(format!("Local · {}", p.display)).key(key.clone());
            if active.as_ref() == Some(&p.id) {
                section = section.action(picker::active_mark(th, &format!("{key}/active")));
            }
            crate::features::local_servers::sections::fill(s, p, section, vcx)
        })
        .collect()
}

#[cfg(test)]
mod tests;
