//! Filesystem watchers for live refresh (WB-047, D-22).
//!
//! Uses `notify::RecommendedWatcher` in strictly non-recursive mode on:
//! - the journal file's parent directory (filtered to the exact journal filename),
//! - `<project>/.clickhouse/` (`credentials.json`, `context.json`, `servers/` creation),
//! - `<project>/.clickhouse/servers/` (`*.json` only — strictly ignoring `.metadata.lock`,
//!   `.metadata-*`, `<name>/` data subdirs, and `server.log`),
//! - `~/.clickhouse/` (`default`, `versions`, `tokens.json`, `credentials.json`).
//!
//! Any watcher startup failure, runtime error, or rescan flag switches the affected path(s) to
//! [`WatchMode::Polling`] and emits [`LiveEvent::Rescan`].

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, mpsc};

use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use super::journal::JournalTail;
use super::{GlobalChange, LiveEvent, WatchMode, WatchStatus};
use crate::activity::JournalEntry;
use crate::driver::Wake;

/// Returns `true` iff `path` is a direct `*.json` metadata file under `servers_dir`
/// (e.g. `<project>/.clickhouse/servers/test.json`).
///
/// Strictly ignores:
/// - anything nested under a subdirectory (e.g. `<name>/data/...`, MergeTree parts),
/// - dotfiles / lockfiles / temp files (`.metadata.lock`, `.metadata-*`, `.*`),
/// - non-JSON files (`server.log`, directories).
pub fn is_server_metadata_file(servers_dir: &Path, path: &Path) -> bool {
    if path.parent() != Some(servers_dir) {
        return false;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if name.starts_with('.') || !name.ends_with(".json") {
        return false;
    }
    !path.is_dir()
}

#[derive(Clone, Debug)]
enum WatchRole {
    Journal {
        journal_path: PathBuf,
        filename: OsString,
    },
    ProjectDotClickhouse {
        project: PathBuf,
    },
    ProjectServers {
        project: PathBuf,
    },
    HomeDotClickhouse,
}

#[derive(Clone, Debug)]
struct WatchedEntry {
    /// Logical key in `statuses` (and emitted in `Rescan`).
    status_key: PathBuf,
    raw_dir: PathBuf,
    canonical_dir: PathBuf,
    role: WatchRole,
}

impl WatchedEntry {
    fn is_direct_child(&self, path: &Path) -> bool {
        path.parent() == Some(self.canonical_dir.as_path())
            || path.parent() == Some(self.raw_dir.as_path())
    }

    fn matches_error_path(&self, path: &Path) -> bool {
        path == self.status_key
            || path == self.raw_dir
            || path == self.canonical_dir
            || path.starts_with(&self.canonical_dir)
            || path.starts_with(&self.raw_dir)
    }
}

struct WatchInner {
    entries: Vec<WatchedEntry>,
    statuses: BTreeMap<PathBuf, WatchMode>,
    journal_tail: Option<JournalTail>,
    /// Projects whose `<project>/.clickhouse/servers/` directory appeared after startup and
    /// needs a non-recursive watch attached on the next `sync_watches` / `status` call.
    pending_servers_watch: BTreeSet<PathBuf>,
}

impl WatchInner {
    fn new() -> Self {
        Self {
            entries: Vec::new(),
            statuses: BTreeMap::new(),
            journal_tail: None,
            pending_servers_watch: BTreeSet::new(),
        }
    }

    fn handle_notify(&mut self, res: notify::Result<Event>) -> Vec<LiveEvent> {
        match res {
            Err(err) => self.handle_error(&err.paths, err.to_string()),
            Ok(event) => {
                if event.need_rescan() {
                    return self.handle_error(
                        &event.paths,
                        "rescan requested: events may have been dropped".to_owned(),
                    );
                }
                if matches!(event.kind, EventKind::Access(_) | EventKind::Other) {
                    return Vec::new();
                }
                self.handle_paths(&event.kind, &event.paths)
            }
        }
    }

    fn handle_error(&mut self, paths: &[PathBuf], reason: String) -> Vec<LiveEvent> {
        let mut affected: BTreeSet<PathBuf> = BTreeSet::new();
        for p in paths {
            for entry in &self.entries {
                if entry.matches_error_path(p) {
                    affected.insert(entry.status_key.clone());
                }
            }
        }
        if affected.is_empty() {
            for (k, mode) in &self.statuses {
                if matches!(mode, WatchMode::Events) {
                    affected.insert(k.clone());
                }
            }
        }
        let mut events = Vec::with_capacity(affected.len());
        for key in affected {
            self.statuses
                .insert(key.clone(), WatchMode::Polling(reason.clone()));
            events.push(LiveEvent::Rescan(key));
        }
        events
    }

    fn handle_paths(&mut self, kind: &EventKind, paths: &[PathBuf]) -> Vec<LiveEvent> {
        let mut out = Vec::new();
        let mut poll_journal_for: Option<PathBuf> = None;
        let mut new_servers_projects: Vec<PathBuf> = Vec::new();

        for path in paths {
            for entry in &self.entries {
                if !entry.is_direct_child(path) {
                    continue;
                }
                match &entry.role {
                    WatchRole::Journal {
                        journal_path,
                        filename,
                    } => {
                        if path.file_name() == Some(filename.as_os_str()) {
                            poll_journal_for = Some(journal_path.clone());
                        }
                    }
                    WatchRole::ProjectDotClickhouse { project } => {
                        match path.file_name().and_then(|n| n.to_str()) {
                            Some("credentials.json") => push_unique(&mut out, LiveEvent::Auth),
                            Some("context.json") => {
                                push_unique(&mut out, LiveEvent::ProjectContext(project.clone()));
                            }
                            Some("servers") if matches!(kind, EventKind::Create(_)) => {
                                let already_watched = self.entries.iter().any(|e| {
                                    matches!(
                                        &e.role,
                                        WatchRole::ProjectServers { project: p } if p == project
                                    )
                                });
                                if !already_watched {
                                    new_servers_projects.push(project.clone());
                                    push_unique(&mut out, LiveEvent::ProjectMeta(project.clone()));
                                }
                            }
                            _ => {}
                        }
                    }
                    WatchRole::ProjectServers { project } => {
                        if is_server_metadata_file(&entry.canonical_dir, path)
                            || is_server_metadata_file(&entry.raw_dir, path)
                        {
                            push_unique(&mut out, LiveEvent::ProjectMeta(project.clone()));
                        }
                    }
                    WatchRole::HomeDotClickhouse => {
                        match path.file_name().and_then(|n| n.to_str()) {
                            Some("default" | "versions") => {
                                push_unique(
                                    &mut out,
                                    LiveEvent::GlobalMeta(GlobalChange::Versions),
                                );
                            }
                            Some("tokens.json" | "credentials.json") => {
                                push_unique(&mut out, LiveEvent::Auth);
                            }
                            _ => {}
                        }
                    }
                }
            }
        }

        for project in new_servers_projects {
            self.pending_servers_watch.insert(project);
        }

        if let Some(journal_path) = poll_journal_for {
            if matches!(
                self.statuses.get(&journal_path),
                Some(WatchMode::NotAvailable)
            ) && journal_path.exists()
            {
                self.statuses
                    .insert(journal_path.clone(), WatchMode::Events);
            }
            if let Some(tail) = self.journal_tail.as_mut() {
                match tail.poll() {
                    Ok(entries) if !entries.is_empty() => {
                        out.push(LiveEvent::Journal(entries));
                    }
                    Ok(_) => {}
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => {
                        self.statuses
                            .insert(journal_path.clone(), WatchMode::Polling(e.to_string()));
                        push_unique(&mut out, LiveEvent::Rescan(journal_path));
                    }
                }
            }
        }

        out
    }
}

/// Manages OS filesystem watches and incremental journal tailing for live refresh.
pub struct LiveRefresh {
    watcher: Option<RecommendedWatcher>,
    watcher_init_error: Option<String>,
    inner: Arc<Mutex<WatchInner>>,
    /// Reference counts for currently watched canonical directories so overlapping roles share
    /// one OS watch cleanly.
    os_watches: BTreeMap<PathBuf, usize>,
    projects: Vec<PathBuf>,
    home: PathBuf,
    journal: Option<PathBuf>,
}

impl LiveRefresh {
    /// Starts watching `projects`, optional `journal`, and `home/.clickhouse/`, sending
    /// [`LiveEvent`]s on `tx`.
    pub fn start(
        projects: &[PathBuf],
        journal: Option<PathBuf>,
        home: PathBuf,
        tx: mpsc::Sender<LiveEvent>,
    ) -> Self {
        Self::start_with_wake(projects, journal, home, tx, None)
    }

    /// Like [`Self::start`], also invoking `wake` whenever one or more [`LiveEvent`]s are sent.
    pub fn start_with_wake(
        projects: &[PathBuf],
        journal: Option<PathBuf>,
        home: PathBuf,
        tx: mpsc::Sender<LiveEvent>,
        wake: Option<Wake>,
    ) -> Self {
        let inner = Arc::new(Mutex::new(WatchInner::new()));
        let cb_inner = Arc::clone(&inner);
        let (watcher, watcher_init_error) = match notify::recommended_watcher(move |res| {
            let events = {
                let mut guard = cb_inner.lock().unwrap_or_else(PoisonError::into_inner);
                guard.handle_notify(res)
            };
            if events.is_empty() {
                return;
            }
            let mut sent_any = false;
            for ev in events {
                if tx.send(ev).is_ok() {
                    sent_any = true;
                }
            }
            if sent_any && let Some(w) = &wake {
                w();
            }
        }) {
            Ok(w) => (Some(w), None),
            Err(e) => (None, Some(e.to_string())),
        };

        let mut live = Self {
            watcher,
            watcher_init_error,
            inner,
            os_watches: BTreeMap::new(),
            projects: Vec::new(),
            home,
            journal,
        };
        live.setup_home();
        live.setup_journal();
        live.set_projects(projects);
        live
    }

    /// Updates the watched project list, adding watches for new projects and removing watches for
    /// closed projects.
    pub fn set_projects(&mut self, projects: &[PathBuf]) {
        let mut desired: Vec<PathBuf> = Vec::with_capacity(projects.len());
        for p in projects {
            if !desired.contains(p) {
                desired.push(p.clone());
            }
        }

        // Remove watches for projects that were closed.
        let removed: Vec<PathBuf> = self
            .projects
            .iter()
            .filter(|p| !desired.contains(p))
            .cloned()
            .collect();
        for project in removed {
            self.remove_project(&project);
        }

        // Add or refresh watches for desired projects.
        for project in &desired {
            if !self.projects.contains(project) {
                self.add_project(project);
            } else {
                // Attach `.clickhouse/` or `servers/` if they appeared since last call.
                self.ensure_project_watches(project);
            }
        }

        self.projects = desired;
        self.sync_watches();
    }

    /// Attaches watches for any `<project>/.clickhouse/servers/` directories created since startup.
    pub fn sync_watches(&mut self) {
        let pending: Vec<PathBuf> = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            std::mem::take(&mut guard.pending_servers_watch)
                .into_iter()
                .collect()
        };
        for project in pending {
            if self.projects.contains(&project) {
                self.ensure_project_watches(&project);
            }
        }
    }

    /// Current status of every configured watch path, sorted by path.
    pub fn status(&self) -> Vec<WatchStatus> {
        let guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        guard
            .statuses
            .iter()
            .map(|(path, mode)| WatchStatus {
                path: path.clone(),
                mode: mode.clone(),
            })
            .collect()
    }

    /// Polls the underlying [`JournalTail`] directly (used by fallback polling when the journal
    /// watcher is in [`WatchMode::Polling`]).
    pub fn poll_journal(&mut self) -> io::Result<Vec<JournalEntry>> {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        match guard.journal_tail.as_mut() {
            Some(tail) => tail.poll(),
            None => Err(io::Error::from(io::ErrorKind::NotFound)),
        }
    }

    /// Explicitly marks `path` as falling back to [`WatchMode::Polling`].
    pub fn mark_polling(&mut self, path: &Path, reason: impl Into<String>) {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        guard
            .statuses
            .insert(path.to_path_buf(), WatchMode::Polling(reason.into()));
    }

    fn setup_home(&mut self) {
        let dot_ch = self.home.join(".clickhouse");
        if !dot_ch.is_dir() {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            guard.statuses.insert(dot_ch, WatchMode::NotAvailable);
            return;
        }
        self.attach_entry(dot_ch.clone(), dot_ch, WatchRole::HomeDotClickhouse, true);
    }

    fn setup_journal(&mut self) {
        let Some(journal_path) = self.journal.clone() else {
            return;
        };
        let Some(filename) = journal_path.file_name().map(OsString::from) else {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            guard.statuses.insert(journal_path, WatchMode::NotAvailable);
            return;
        };
        let Some(parent) = journal_path.parent().map(Path::to_path_buf) else {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            guard.statuses.insert(journal_path, WatchMode::NotAvailable);
            return;
        };

        {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            guard.journal_tail = Some(JournalTail::open_at_eof(journal_path.clone()));
        }

        if !parent.is_dir() {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            guard.statuses.insert(journal_path, WatchMode::NotAvailable);
            return;
        }
        let exists = journal_path.exists();
        self.attach_entry(
            journal_path.clone(),
            parent,
            WatchRole::Journal {
                journal_path,
                filename,
            },
            exists,
        );
    }

    fn add_project(&mut self, project: &Path) {
        self.ensure_project_watches(project);
    }

    fn ensure_project_watches(&mut self, project: &Path) {
        let dot_ch = project.join(".clickhouse");
        let servers = dot_ch.join("servers");

        let has_dot = self.has_entry_key(&dot_ch);
        if dot_ch.is_dir() && !has_dot {
            self.attach_entry(
                dot_ch.clone(),
                dot_ch.clone(),
                WatchRole::ProjectDotClickhouse {
                    project: project.to_path_buf(),
                },
                true,
            );
        } else if !dot_ch.is_dir() && !has_dot {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            guard.statuses.insert(dot_ch, WatchMode::NotAvailable);
        }

        let has_servers = self.has_entry_key(&servers);
        if servers.is_dir() && !has_servers {
            self.attach_entry(
                servers.clone(),
                servers,
                WatchRole::ProjectServers {
                    project: project.to_path_buf(),
                },
                true,
            );
        } else if !servers.is_dir() && !has_servers {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            guard.statuses.insert(servers, WatchMode::NotAvailable);
        }
    }

    fn remove_project(&mut self, project: &Path) {
        let dot_ch = project.join(".clickhouse");
        let servers = dot_ch.join("servers");
        let removed_dirs: Vec<PathBuf> = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            guard.statuses.remove(&dot_ch);
            guard.statuses.remove(&servers);
            guard.pending_servers_watch.remove(project);
            let mut dirs = Vec::new();
            guard.entries.retain(|e| {
                let drop_it = e.status_key == dot_ch || e.status_key == servers;
                if drop_it {
                    dirs.push(e.canonical_dir.clone());
                }
                !drop_it
            });
            dirs
        };
        for dir in removed_dirs {
            self.release_os_watch(&dir);
        }
    }

    fn has_entry_key(&self, key: &Path) -> bool {
        let guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        guard.entries.iter().any(|e| e.status_key == key)
    }

    fn attach_entry(
        &mut self,
        status_key: PathBuf,
        raw_dir: PathBuf,
        role: WatchRole,
        mark_events_if_ok: bool,
    ) {
        let canonical_dir = std::fs::canonicalize(&raw_dir).unwrap_or_else(|_| raw_dir.clone());
        let mode = match self.acquire_os_watch(&canonical_dir) {
            Ok(()) if mark_events_if_ok => WatchMode::Events,
            Ok(()) => WatchMode::NotAvailable,
            Err(reason) => WatchMode::Polling(reason),
        };
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        guard.statuses.insert(status_key.clone(), mode);
        guard.entries.push(WatchedEntry {
            status_key,
            raw_dir,
            canonical_dir,
            role,
        });
    }

    fn acquire_os_watch(&mut self, canonical_dir: &Path) -> Result<(), String> {
        if let Some(err) = &self.watcher_init_error {
            return Err(err.clone());
        }
        if let Some(count) = self.os_watches.get_mut(canonical_dir) {
            *count += 1;
            return Ok(());
        }
        let Some(watcher) = self.watcher.as_mut() else {
            return Err("filesystem watcher unavailable".to_owned());
        };
        watcher
            .watch(canonical_dir, RecursiveMode::NonRecursive)
            .map_err(|e| e.to_string())?;
        self.os_watches.insert(canonical_dir.to_path_buf(), 1);
        Ok(())
    }

    fn release_os_watch(&mut self, canonical_dir: &Path) {
        let remove = match self.os_watches.get_mut(canonical_dir) {
            Some(count) if *count > 1 => {
                *count -= 1;
                false
            }
            Some(_) => true,
            None => false,
        };
        if remove {
            self.os_watches.remove(canonical_dir);
            if let Some(watcher) = self.watcher.as_mut() {
                let _ = watcher.unwatch(canonical_dir);
            }
        }
    }
}

fn push_unique(out: &mut Vec<LiveEvent>, ev: LiveEvent) {
    if !out.contains(&ev) {
        out.push(ev);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::io::Write;
    use std::time::{Duration, Instant};

    use notify::event::Flag;

    use super::*;

    #[test]
    fn server_metadata_filter_strictly_allows_direct_json_only() {
        let servers = Path::new("/fixture/acme/.clickhouse/servers");
        assert!(is_server_metadata_file(servers, &servers.join("test.json")));
        assert!(is_server_metadata_file(
            servers,
            &servers.join("default-pg18.json")
        ));
        // Dotfiles / locks / temp files strictly ignored.
        assert!(!is_server_metadata_file(
            servers,
            &servers.join(".metadata.lock")
        ));
        assert!(!is_server_metadata_file(
            servers,
            &servers.join(".metadata-1234.tmp")
        ));
        assert!(!is_server_metadata_file(
            servers,
            &servers.join(".metadata-1234.json")
        ));
        assert!(!is_server_metadata_file(
            servers,
            &servers.join("server.log")
        ));
        // Nested data directories strictly ignored (even .json inside them).
        assert!(!is_server_metadata_file(
            servers,
            &servers.join("test/data/part_001.bin")
        ));
        assert!(!is_server_metadata_file(
            servers,
            &servers.join("test/data/meta.json")
        ));
        assert!(!is_server_metadata_file(
            servers,
            &servers.join("test/server.log")
        ));
    }

    #[test]
    fn rescan_and_watcher_errors_switch_path_to_polling() {
        let mut inner = WatchInner::new();
        let proj = PathBuf::from("/fixture/acme");
        let servers = proj.join(".clickhouse/servers");
        inner.statuses.insert(servers.clone(), WatchMode::Events);
        inner.entries.push(WatchedEntry {
            status_key: servers.clone(),
            raw_dir: servers.clone(),
            canonical_dir: servers.clone(),
            role: WatchRole::ProjectServers {
                project: proj.clone(),
            },
        });

        let rescan = Event::new(EventKind::Other)
            .add_path(servers.clone())
            .set_flag(Flag::Rescan);
        let events = inner.handle_notify(Ok(rescan));
        assert_eq!(events, vec![LiveEvent::Rescan(servers.clone())]);
        assert!(matches!(
            inner.statuses.get(&servers),
            Some(WatchMode::Polling(reason)) if reason.contains("rescan")
        ));

        // Reset to Events and verify watcher error also flips to Polling.
        inner.statuses.insert(servers.clone(), WatchMode::Events);
        let err = notify::Error::generic("inotify limit reached").add_path(servers.clone());
        let events = inner.handle_notify(Err(err));
        assert_eq!(events, vec![LiveEvent::Rescan(servers.clone())]);
        assert!(matches!(
            inner.statuses.get(&servers),
            Some(WatchMode::Polling(reason)) if reason.contains("inotify")
        ));
    }

    #[test]
    fn watcher_detects_server_json_and_ignores_data_dir_churn() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let project = tmp.path().join("proj");
        let dot_ch = project.join(".clickhouse");
        let servers_dir = dot_ch.join("servers");
        let data_dir = servers_dir.join("test").join("data");
        std::fs::create_dir_all(home.join(".clickhouse")).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();

        let (tx, rx) = mpsc::channel();
        let live = LiveRefresh::start(std::slice::from_ref(&project), None, home.clone(), tx);

        // Verify watches started in Events mode.
        let statuses = live.status();
        assert!(
            statuses
                .iter()
                .any(|s| s.path == servers_dir && s.mode == WatchMode::Events),
            "{statuses:?}"
        );

        // Give the OS watcher a brief moment to settle before writing.
        std::thread::sleep(Duration::from_millis(50));

        // 1. Write 1 000 files inside `.clickhouse/servers/test/data/` plus ignored metadata files.
        for i in 0..1000 {
            std::fs::write(data_dir.join(format!("part_{i:04}.bin")), b"x").unwrap();
        }
        std::fs::write(servers_dir.join(".metadata.lock"), b"").unwrap();
        std::fs::write(servers_dir.join(".metadata-tmp123"), b"{}").unwrap();
        std::fs::write(servers_dir.join("server.log"), b"started\n").unwrap();
        std::fs::write(home.join(".clickhouse/telemetry.json"), b"{}").unwrap();

        // Wait briefly and assert ZERO events arrived from data-dir churn or ignored files.
        let quiet_deadline = Instant::now() + Duration::from_millis(250);
        while Instant::now() < quiet_deadline {
            if let Ok(ev) = rx.try_recv() {
                panic!("unexpected event from ignored writes: {ev:?}");
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        // 2. Write `.clickhouse/servers/test.json` -> MUST yield ProjectMeta(project) within 1 s.
        std::fs::write(servers_dir.join("test.json"), r#"{"name":"test"}"#).unwrap();
        let ev = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("expected ProjectMeta for test.json");
        assert_eq!(ev, LiveEvent::ProjectMeta(project.clone()));

        // 3. Write `.clickhouse/context.json` -> ProjectContext(project).
        std::fs::write(dot_ch.join("context.json"), r#"{"org":{"id":"o1"}}"#).unwrap();
        let mut saw_context = false;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(LiveEvent::ProjectContext(p)) if p == project => {
                    saw_context = true;
                    break;
                }
                Ok(_) => {}
                Err(_) => {}
            }
        }
        assert!(saw_context, "expected ProjectContext for context.json");

        // 4. Write `~/.clickhouse/default` -> GlobalMeta(Versions).
        std::fs::write(home.join(".clickhouse/default"), "25.8.1.1").unwrap();
        let mut saw_versions = false;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(LiveEvent::GlobalMeta(GlobalChange::Versions)) => {
                    saw_versions = true;
                    break;
                }
                Ok(_) => {}
                Err(_) => {}
            }
        }
        assert!(saw_versions, "expected GlobalMeta(Versions) for default");
    }

    #[test]
    fn watcher_tails_appended_journal_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let journal_dir = home.join(".clickhouse/journal");
        std::fs::create_dir_all(&journal_dir).unwrap();
        let journal = journal_dir.join("journal.jsonl");
        std::fs::write(
            &journal,
            "{\"v\":1,\"id\":\"old\",\"command\":\"local clickhouse stop\",\"actor\":{\"id\":\"human\"}}\n",
        )
        .unwrap();

        let (tx, rx) = mpsc::channel();
        let _live = LiveRefresh::start(&[], Some(journal.clone()), home, tx);
        std::thread::sleep(Duration::from_millis(50));

        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&journal)
            .unwrap();
        writeln!(
            f,
            r#"{{"v":1,"id":"new1","command":"local clickhouse start","actor":{{"id":"agent:claude-code"}},"project":"/fixture/acme"}}"#
        )
        .unwrap();
        f.flush().unwrap();

        let mut saw_new = false;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if let Ok(LiveEvent::Journal(entries)) = rx.recv_timeout(Duration::from_millis(100))
                && entries.iter().any(|e| e.id == "new1")
            {
                assert!(
                    !entries.iter().any(|e| e.id == "old"),
                    "historical entry must not be emitted"
                );
                saw_new = true;
                break;
            }
        }
        assert!(saw_new, "expected LiveEvent::Journal for appended line");
    }
}
