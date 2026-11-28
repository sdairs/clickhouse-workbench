//! The app's persistence wiring (WB-007): restores the shell and the palette's recent picks from
//! `workspace.json` at start, saves them [`SAVE_DELAY`] after the last change and on close,
//! takes the polling intervals from `settings.toml`, and puts the job runner on the store
//! (`jobs.json`, WB-010).
//!
//! - `main` builds the initial state with [`initial`] (the store from `wb_core::persist::open_store`:
//!   `$WB_HOME`, else memory when headless, else `~/.clickhouse/workbench/`), and [`install`]
//!   adds the `on_close` save.
//! - [`FEATURE`]'s `poll` watches `ShellState::generation` and the palette's MRU; it asks for a
//!   frame only to land a pending save.
//! - Recovery and read-only notices (`persist/recovered`, `persist/read-only`) of every file read
//!   at start (`settings.toml`, `workspace.json`, `jobs.json`) are logged, then shown by the first
//!   `poll` as toasts (`Toasts::push`) that stay until closed.
//! - Other owners take the store from [`Persist::store`] (`env_tags` reads `env-tags.toml` from it).

use std::sync::Arc;
use std::time::Duration;

use rune::{App, Tx};
use wb_core::persist::{
    self, FileKind, Loaded, MemoryStore, RawStore, Recovery, Settings, Versioned, WorkspaceFile,
};
use wb_core::{JobRunner, Scheduler};

use crate::feature::Feature;
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::features::palette::MAX_RECENT;
use crate::shell::ShellState;
use crate::shell::state::ShellSnapshot;
use crate::state::AppState;

/// Registered in `features::FEATURES`: the save-on-change `poll`.
pub static FEATURE: Feature = Feature {
    id: "persist",
    poll: Some(poll),
    ..Feature::NONE
};

/// `workspace.json` is saved this long (seconds) after the last shell change.
pub const SAVE_DELAY: f64 = 0.5;

/// The `workspace.json` key holding the palette's recent picks (`<provider>:<id>`, newest first).
pub const PALETTE_MRU: &str = "palette_mru";

/// A notice for the toast region.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    /// A corrupt file was moved aside and defaults loaded (`persist/recovered`).
    Recovered(Recovery),
    /// A newer Workbench wrote this file; changes to it won't be saved (`persist/read-only`).
    ReadOnly(&'static str),
}

impl Notice {
    /// The notice's id.
    pub fn key(&self) -> &'static str {
        match self {
            Notice::Recovered(_) => "persist/recovered",
            Notice::ReadOnly(_) => "persist/read-only",
        }
    }

    pub fn message(&self) -> String {
        match self {
            Notice::Recovered(r) => {
                let name = |p: &std::path::Path| {
                    p.file_name()
                        .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
                };
                format!(
                    "{} couldn't be read and was moved to {}; started from defaults",
                    name(&r.file),
                    name(&r.moved_to)
                )
            }
            Notice::ReadOnly(file) => {
                format!("{file} was written by a newer Workbench; changes won't be saved")
            }
        }
    }

    fn file(&self) -> String {
        match self {
            Notice::Recovered(r) => r
                .file
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
            Notice::ReadOnly(file) => (*file).to_owned(),
        }
    }

    /// The toast that shows it: keyed `persist-recovered-<file>` / `persist-read-only-<file>`
    /// (toast keys never contain `/`), staying until closed.
    pub fn toast(&self) -> ToastSpec {
        let file = self.file();
        let (kind, title) = match self {
            Notice::Recovered(_) => (ToastKind::Failure, format!("{file} was reset")),
            Notice::ReadOnly(_) => (ToastKind::Unknown, format!("{file} is read-only")),
        };
        ToastSpec {
            key: format!("{}-{file}", self.key().replace('/', "-")),
            title,
            body: Some(self.message()),
            kind,
            action: None,
        }
    }
}

/// `AppState::store`: the store, the loaded files and the save timer.
pub struct Persist {
    store: Arc<dyn RawStore>,
    pub settings: Settings,
    pub settings_read_only: bool,
    workspace: WorkspaceFile,
    workspace_read_only: bool,
    /// The shell generation last saved or restored.
    saved: u64,
    /// The palette MRU last saved or restored.
    saved_mru: Vec<String>,
    /// The generation and MRU last seen, and when either moved.
    seen: u64,
    seen_mru: Vec<String>,
    changed_at: Option<f64>,
    pub notices: Vec<Notice>,
}

impl Default for Persist {
    /// A memory store with default files: tests and anything built from `AppState::default`.
    fn default() -> Self {
        Persist {
            store: Arc::new(MemoryStore::default()),
            settings: Settings::default(),
            settings_read_only: false,
            workspace: WorkspaceFile::default(),
            workspace_read_only: false,
            saved: 0,
            saved_mru: Vec::new(),
            seen: 0,
            seen_mru: Vec::new(),
            changed_at: None,
            notices: Vec::new(),
        }
    }
}

impl Persist {
    /// The store, for owners of other files (`env-tags.toml`; later WB-008, WB-028).
    pub fn store(&self) -> &Arc<dyn RawStore> {
        &self.store
    }

    /// Drains the notices (`poll` turns them into toasts).
    pub fn take_notices(&mut self) -> Vec<Notice> {
        std::mem::take(&mut self.notices)
    }

    /// Queues `settings.toml` (a no-op when a newer Workbench wrote it).
    #[allow(dead_code, reason = "the settings tab (WB-050) calls it")]
    pub fn save_settings(&self) {
        persist::save(&*self.store, &self.settings, self.settings_read_only);
    }

    /// Blocks until everything queued is on disk.
    pub fn flush(&self) {
        self.store.flush();
    }

    fn note<T: Versioned>(&mut self, l: &Loaded<T>) {
        self.note_file(T::KIND.name(), l.recovery.clone(), l.read_only);
    }

    fn note_file(&mut self, name: &'static str, recovery: Option<Recovery>, read_only: bool) {
        let notice = match (recovery, read_only) {
            (Some(r), _) => Notice::Recovered(r),
            (None, true) => Notice::ReadOnly(name),
            (None, false) => return,
        };
        log::warn!("{}: {}", notice.key(), notice.message());
        self.notices.push(notice);
    }
}

/// `AppSpec`'s initial state: [`AppState::default`] on the app's store, restored.
pub fn initial() -> AppState {
    let mut s = AppState::default();
    start(&mut s, persist::open_store(rune::is_headless()));
    s
}

/// Puts `s` on `store`: reads `settings.toml` and `workspace.json` (synchronously, once),
/// applies the polling intervals, restores the shell and the palette's recent picks, and loads
/// the job runner from `jobs.json` (resuming what was pending).
pub fn start(s: &mut AppState, store: Arc<dyn RawStore>) {
    let settings = persist::load::<Settings>(&*store);
    let workspace = persist::load::<WorkspaceFile>(&*store);
    let mut runner = JobRunner::new(Some(store.clone()));
    let mut p = Persist {
        store,
        ..Persist::default()
    };
    p.note(&settings);
    p.note(&workspace);
    let jobs_read_only = runner.file_read_only();
    p.note_file(
        FileKind::Jobs.name(),
        runner.take_recovery(),
        jobs_read_only,
    );
    s.jobs.runner = runner;
    p.settings = settings.value;
    p.settings_read_only = settings.read_only;
    p.workspace_read_only = workspace.read_only;
    // Nothing is watched yet (services start in setup), so the scheduler can be replaced.
    s.inventory.scheduler = Scheduler::new(p.settings.polling.cadence());
    if let Ok(snap) = serde_json::from_value::<ShellSnapshot>(workspace.value.shell.clone()) {
        ShellState::restore(s, snap);
    }
    if let Some(mru) = workspace
        .value
        .extra
        .get(PALETTE_MRU)
        .and_then(|v| serde_json::from_value::<Vec<String>>(v.clone()).ok())
    {
        s.palette.mru = mru.into_iter().take(MAX_RECENT).collect();
    }
    crate::features::projects::restore(s, &workspace.value);
    crate::features::local_lifecycle::restore(s, &workspace.value);
    crate::features::local_servers::restore(s, &workspace.value);
    crate::features::cloud_services::restore(s, &workspace.value);
    crate::features::sidebar_v2::restore(s, &workspace.value);
    crate::features::fleet::filters::restore(s, &workspace.value);
    crate::features::terminal::persist::restore(s, &workspace.value, &p.settings);
    p.workspace = workspace.value;
    p.saved = s.shell.generation;
    p.seen = s.shell.generation;
    p.saved_mru = s.palette.mru.clone();
    p.seen_mru = s.palette.mru.clone();
    s.store = p;
}

/// Adds the `on_close` save.
pub fn install(app: App<AppState>) -> App<AppState> {
    app.on_close(on_close)
}

/// `App::on_close`: saves the workspace now and waits for the disk.
pub fn on_close(s: &mut AppState, _tx: &mut Tx) {
    s.shell.sync();
    if s.shell.generation != s.store.saved || s.palette.mru != s.store.saved_mru {
        save_workspace(s);
    }
    s.store.flush();
}

/// Queues `workspace.json` with the shell as it is now.
pub fn save_workspace(s: &mut AppState) {
    let snap = ShellState::snapshot(s);
    s.projects.projects.save_to(&mut s.store.workspace);
    crate::features::local_lifecycle::save_to(&s.local_lifecycle, &mut s.store.workspace);
    crate::features::local_servers::save_to(&s.local_servers, &mut s.store.workspace);
    crate::features::cloud_services::save_to(&s.cloud_services, &mut s.store.workspace);
    crate::features::sidebar_v2::save_to(&s.sidebar_v2, &mut s.store.workspace);
    crate::features::fleet::filters::save_to(&s.fleet, &mut s.store.workspace);
    crate::features::terminal::persist::save_to(&s.terminal, &mut s.store.workspace);
    let p = &mut s.store;
    match serde_json::to_value(&snap) {
        Ok(v) => p.workspace.shell = v,
        Err(e) => {
            log::warn!("persist: can't encode the shell: {e}");
            return;
        }
    }
    p.workspace
        .extra
        .insert(PALETTE_MRU.to_owned(), serde_json::json!(s.palette.mru));
    persist::save(&*p.store, &p.workspace, p.workspace_read_only);
    p.saved_mru = s.palette.mru.clone();
    p.saved = s.shell.generation;
    p.changed_at = None;
}

/// The `FEATURE` poll: start-up notices become toasts; a shell or MRU change starts (or
/// restarts) the save timer, and the save lands [`SAVE_DELAY`] after the last one. True only
/// when it raised toasts.
pub fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    let notices = s.store.take_notices();
    let raised = !notices.is_empty();
    for n in notices {
        s.toasts.push(n.toast());
    }
    // The shell syncs after every feature's poll; syncing first sees this frame's changes.
    s.shell.sync();
    let g = s.shell.generation;
    let p = &mut s.store;
    if g != p.seen || s.palette.mru != p.seen_mru {
        p.seen = g;
        p.seen_mru.clone_from(&s.palette.mru);
        let dirty = g != p.saved || p.seen_mru != p.saved_mru;
        p.changed_at = dirty.then_some(now);
    }
    let Some(at) = p.changed_at else {
        return raised;
    };
    let left = at + SAVE_DELAY - now;
    if left > 0.0 {
        tx.wake_after(Duration::from_secs_f64(left));
    } else {
        save_workspace(s);
    }
    raised
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};
    use wb_core::persist::{FileKind, open_store_from};

    use super::*;
    use crate::features::demo;

    const DT: f64 = 1.0 / 60.0;

    fn runtime(s: AppState) -> Runtime<AppState> {
        let env = Env {
            system_dark: true,
            scale: 2.0,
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

    /// The app's state on a store at `WB_HOME` = `home`.
    fn at_home(home: &std::path::Path) -> AppState {
        // Headless, as every test is: `WB_HOME` still picks the disk.
        let store = open_store_from(Some(home.as_os_str().to_owned()), None, true);
        assert_eq!(store.root(), Some(home));
        let mut s = AppState::default();
        start(&mut s, store);
        s
    }

    #[test]
    fn tabs_and_dock_height_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
        let home = dir.path().join("wb");
        let file = home.join(FileKind::Workspace.name());

        let mut rt = runtime(at_home(&home));
        rt.update(|s, _| {
            demo::open(s, "Fleet", false, None);
            let b = demo::open(s, "orders.sql", true, None);
            demo::open(s, "events", false, None);
            s.shell.tabs.activate(b);
            s.shell.dock.open = true;
            s.shell.dock.set_height(300.0, 560.0);
        });
        frames(&mut rt, 0.2);
        rt.state.store.flush();
        assert!(!file.exists(), "saved before {SAVE_DELAY} s passed");
        frames(&mut rt, 0.5);
        rt.state.store.flush();
        assert!(file.exists(), "not saved after {SAVE_DELAY} s");
        drop(rt);

        let rt = runtime(at_home(&home));
        let s = &rt.state;
        let titles: Vec<String> = s
            .shell
            .tabs
            .iter()
            .map(|t| demo::title_of(s, t.id))
            .collect();
        assert_eq!(titles, ["Fleet", "orders.sql", "events"]);
        let active = s
            .shell
            .tabs
            .active()
            .unwrap_or_else(|| panic!("no active tab"));
        assert_eq!(demo::title_of(s, active), "orders.sql");
        assert!(s.shell.dock.open);
        assert_eq!(s.shell.dock.height, 300.0);
        assert!(rt.find(&format!("shell/tab/{}", active.key())).is_some());
        assert!(s.store.notices.is_empty());
    }

    #[test]
    fn closing_saves_at_once() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
        let home = dir.path().join("wb");
        let mut rt = runtime(at_home(&home));
        rt.update(|s, tx| {
            demo::open(s, "only", false, None);
            on_close(s, tx);
        });
        assert!(home.join(FileKind::Workspace.name()).exists());
        drop(rt);
        let s = at_home(&home);
        assert_eq!(s.shell.tabs.len(), 1);
    }

    #[test]
    fn an_unchanged_shell_writes_nothing() {
        let store = Arc::new(MemoryStore::default());
        let mut s = AppState::default();
        start(&mut s, store.clone());
        let mut rt = runtime(s);
        frames(&mut rt, 1.0);
        assert_eq!(store.writes(), 0);
        rt.update(|s, _| s.shell.sidebar.toggle());
        frames(&mut rt, 1.0);
        assert_eq!(store.writes(), 1, "one save per burst of changes");
    }

    #[test]
    fn bad_files_raise_notices_and_settings_load() {
        let store = Arc::new(MemoryStore::with(
            FileKind::Settings,
            "version = 1\n[polling]\nlocal_secs = 2.0\n",
        ));
        store.write(FileKind::Workspace, b"{ not json".to_vec());
        let mut s = AppState::default();
        start(&mut s, store.clone());
        assert_eq!(s.store.settings.polling.local_secs, 2.0);
        let keys: Vec<_> = s.store.notices.iter().map(Notice::key).collect();
        assert_eq!(keys, ["persist/recovered"]);
        assert!(s.store.notices[0].message().starts_with("workspace.json"));

        let store = Arc::new(MemoryStore::with(FileKind::Settings, "version = 7\n"));
        let mut s = AppState::default();
        start(&mut s, store);
        assert!(s.store.settings_read_only);
        let n = s.store.take_notices();
        assert_eq!(n, [Notice::ReadOnly("settings.toml")]);
        assert!(n[0].message().contains("newer Workbench"));
    }

    #[test]
    fn notices_show_as_toasts_that_stay() {
        let store = Arc::new(MemoryStore::with(FileKind::Workspace, "{ not json"));
        store.write(FileKind::Jobs, br#"{"version": 9, "jobs": []}"#.to_vec());
        let mut s = AppState::default();
        start(&mut s, store);
        let mut rt = runtime(s);
        frames(&mut rt, 0.1);
        assert!(rt.state.store.notices.is_empty(), "notices were not taken");
        let recovered = "toast/persist-recovered-workspace.json";
        let read_only = "toast/persist-read-only-jobs.json";
        assert!(rt.find(recovered).is_some(), "no {recovered}");
        assert!(rt.find(read_only).is_some(), "no {read_only}");
        frames(&mut rt, 7.0);
        assert!(rt.find(recovered).is_some(), "it went by itself");
        assert_eq!(rt.state.toasts.len(), 2);
    }

    #[test]
    fn a_pending_job_is_listed_again_after_a_restart() {
        use wb_core::JobState;

        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
        let home = dir.path().join("wb");
        let mut s = at_home(&home);
        crate::services::prime(&mut s, "m0-demo.toml", "/fixture/acme")
            .unwrap_or_else(|e| panic!("m0-demo: {e}"));
        let mut rt = runtime(s);
        rt.update(crate::features::jobs::demo);
        frames(&mut rt, 1.0);
        let job = |s: &AppState| {
            let all: Vec<_> = s
                .jobs
                .runner
                .jobs()
                .map(|j| (j.id, j.state.clone()))
                .collect();
            assert_eq!(all.len(), 1, "{all:?}");
            all[0].clone()
        };
        let (id, state) = job(&rt.state);
        assert!(
            matches!(state, JobState::Running { step: 1, .. }),
            "not polling: {state:?}"
        );
        rt.state.store.flush();
        drop(rt);

        let s = at_home(&home);
        let (again, state) = job(&s);
        assert_eq!(again, id);
        assert!(
            matches!(state, JobState::Running { step: 1, .. }),
            "not resumed: {state:?}"
        );
        assert_eq!(s.jobs.runner.running(), 1);
        assert!(s.store.notices.is_empty());
    }

    #[test]
    fn palette_recent_picks_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
        let home = dir.path().join("wb");
        let mut rt = runtime(at_home(&home));
        rt.update(|s, _| {
            s.palette.mru = vec![
                "actions:shell.toggle-dock".to_owned(),
                "targets:cloud-service:o:i".to_owned(),
            ];
        });
        frames(&mut rt, 1.0);
        rt.state.store.flush();
        drop(rt);
        let s = at_home(&home);
        assert_eq!(
            s.palette.mru,
            ["actions:shell.toggle-dock", "targets:cloud-service:o:i"]
        );
    }
}
