//! The app's persistence wiring (WB-007): restores the shell from `workspace.json` at start,
//! saves it [`SAVE_DELAY`] after the last shell change and on close, and takes the polling
//! intervals from `settings.toml`.
//!
//! - `main` builds the initial state with [`initial`] (the store from `wb_core::persist::open_store`:
//!   `$WB_HOME`, else memory when headless, else `~/.clickhouse/workbench/`), and [`install`]
//!   adds the `on_close` save.
//! - [`FEATURE`]'s `poll` watches `ShellState::generation`; it never asks for a frame.
//! - Recovery and read-only notices (`persist/recovered`, `persist/read-only`) wait in
//!   [`Persist::notices`] for the toast region (WB-010), and go to `log::warn!` meanwhile.

use std::sync::Arc;
use std::time::Duration;

use rune::{App, Tx};
use wb_core::Scheduler;
use wb_core::persist::{
    self, Loaded, MemoryStore, RawStore, Recovery, Settings, Versioned, WorkspaceFile,
};

use crate::feature::Feature;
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

/// A notice for the toast region.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    /// A corrupt file was moved aside and defaults loaded (`persist/recovered`).
    Recovered(Recovery),
    /// A newer Workbench wrote this file; changes to it won't be saved (`persist/read-only`).
    ReadOnly(&'static str),
}

impl Notice {
    /// The toast's element key.
    #[allow(dead_code, reason = "read by the toast region (WB-010)")]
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
    /// The generation last seen, and when it moved.
    seen: u64,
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
            seen: 0,
            changed_at: None,
            notices: Vec::new(),
        }
    }
}

impl Persist {
    #[allow(
        dead_code,
        reason = "for owners of other files (WB-008, WB-010, WB-028)"
    )]
    pub fn store(&self) -> &Arc<dyn RawStore> {
        &self.store
    }

    /// Drains the notices (the toast region calls it).
    #[allow(dead_code, reason = "read by the toast region (WB-010)")]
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
        let notice = match (&l.recovery, l.read_only) {
            (Some(r), _) => Notice::Recovered(r.clone()),
            (None, true) => Notice::ReadOnly(T::KIND.name()),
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
/// applies the polling intervals and restores the shell.
pub fn start(s: &mut AppState, store: Arc<dyn RawStore>) {
    let settings = persist::load::<Settings>(&*store);
    let workspace = persist::load::<WorkspaceFile>(&*store);
    let mut p = Persist {
        store,
        ..Persist::default()
    };
    p.note(&settings);
    p.note(&workspace);
    p.settings = settings.value;
    p.settings_read_only = settings.read_only;
    p.workspace_read_only = workspace.read_only;
    // Nothing is watched yet (services start in setup), so the scheduler can be replaced.
    s.inventory.scheduler = Scheduler::new(p.settings.polling.cadence());
    if let Ok(snap) = serde_json::from_value::<ShellSnapshot>(workspace.value.shell.clone()) {
        ShellState::restore(s, snap);
    }
    p.workspace = workspace.value;
    p.saved = s.shell.generation;
    p.seen = s.shell.generation;
    s.store = p;
}

/// Adds the `on_close` save.
pub fn install(app: App<AppState>) -> App<AppState> {
    app.on_close(on_close)
}

/// `App::on_close`: saves the workspace now and waits for the disk.
pub fn on_close(s: &mut AppState, _tx: &mut Tx) {
    s.shell.sync();
    if s.shell.generation != s.store.saved {
        save_workspace(s);
    }
    s.store.flush();
}

/// Queues `workspace.json` with the shell as it is now.
pub fn save_workspace(s: &mut AppState) {
    let snap = ShellState::snapshot(s);
    let p = &mut s.store;
    match serde_json::to_value(&snap) {
        Ok(v) => p.workspace.shell = v,
        Err(e) => {
            log::warn!("persist: can't encode the shell: {e}");
            return;
        }
    }
    persist::save(&*p.store, &p.workspace, p.workspace_read_only);
    p.saved = s.shell.generation;
    p.changed_at = None;
}

/// The `FEATURE` poll: a shell change starts (or restarts) the save timer; the save lands
/// [`SAVE_DELAY`] after the last one. Never asks for a frame.
pub fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    // The shell syncs after every feature's poll; syncing first sees this frame's changes.
    s.shell.sync();
    let g = s.shell.generation;
    let p = &mut s.store;
    if g != p.seen {
        p.seen = g;
        p.changed_at = (g != p.saved).then_some(now);
    }
    let Some(at) = p.changed_at else {
        return false;
    };
    let left = at + SAVE_DELAY - now;
    if left > 0.0 {
        tx.wake_after(Duration::from_secs_f64(left));
    } else {
        save_workspace(s);
    }
    false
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
}
