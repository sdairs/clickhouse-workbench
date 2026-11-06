//! Projects (WB-011): the directories the app runs project-scoped clickhousectl commands in.
//!
//! chctl's local commands use the exact current directory and never search parents, so the app
//! keeps a list of open projects, exactly one of them *active*: the `cwd` of every local chctl
//! invocation made on its behalf, of Cloud invocations (WB-016's `cloud_cwd()`) and of `.env`
//! writes. Recents are most-recent-first, capped at [`MAX_RECENTS`], de-duplicated by
//! [`ProjectId`], persisted, and never deleted because their directory went missing.
//!
//! Paths are canonical (`std::fs::canonicalize`, through a [`ProjectFs`] so tests and headless
//! runs can use [`FakeFs`]). When chctl reports a different spelling of the same directory in
//! `project_scope.path`, [`Projects::adopt_scope_path`] re-keys the project to chctl's form, so
//! `local clickhouse list --global`'s `project` paths match it.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use wb_chctl::models::local_servers::ServerEntry;

use crate::persist::WorkspaceFile;

/// Recents kept, most recent first.
pub const MAX_RECENTS: usize = 10;
/// The `workspace.json` key holding the active project and the recents (`extra.projects`).
pub const WORKSPACE_KEY: &str = "projects";
/// The directory whose presence makes a project *initialized*.
pub const DOT_CLICKHOUSE: &str = ".clickhouse";

/// The first 12 hex characters of SHA-256 of the canonical path: a short, stable id for element
/// keys (never contains `/`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ProjectId(pub String);

impl fmt::Display for ProjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// An open project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Project {
    pub id: ProjectId,
    /// Canonical.
    pub path: PathBuf,
    /// `~/acme` under the home directory, else the full path.
    pub display: String,
    /// `<path>/.clickhouse/` exists (checked on open and after `local init`).
    pub initialized: bool,
}

/// A recently opened project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentProject {
    pub path: PathBuf,
    pub last_opened: SystemTime,
    /// The directory no longer exists: shown disabled, never auto-deleted.
    pub missing: bool,
}

impl RecentProject {
    pub fn id(&self) -> ProjectId {
        project_id(&self.path)
    }

    pub fn display(&self) -> String {
        abbreviate_home(&self.path)
    }
}

/// Why a folder can't be opened as a project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectError {
    NotFound(PathBuf),
    NotADirectory(PathBuf),
    Unreadable { path: PathBuf, error: String },
    Relative(PathBuf),
}

impl fmt::Display for ProjectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(p) => write!(f, "{} doesn't exist", abbreviate_home(p)),
            Self::NotADirectory(p) => write!(f, "{} is not a folder", abbreviate_home(p)),
            Self::Unreadable { path, error } => {
                write!(f, "{} can't be read: {error}", abbreviate_home(path))
            }
            Self::Relative(p) => write!(f, "{} is not an absolute path", p.display()),
        }
    }
}

impl std::error::Error for ProjectError {}

/// The filesystem checks projects need: the real one, or [`FakeFs`] for tests and headless runs.
pub trait ProjectFs: Send + Sync {
    /// The canonical form of a readable directory.
    fn canonicalize(&self, p: &Path) -> Result<PathBuf, ProjectError>;
    /// `<p>/.clickhouse/` exists.
    fn is_initialized(&self, p: &Path) -> bool;
    /// The directory still exists (recents).
    fn exists(&self, p: &Path) -> bool;
    fn is_fake(&self) -> bool {
        false
    }
}

/// `std::fs`.
#[derive(Clone, Copy, Debug, Default)]
pub struct RealFs;

impl ProjectFs for RealFs {
    fn canonicalize(&self, p: &Path) -> Result<PathBuf, ProjectError> {
        let canonical = std::fs::canonicalize(p).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => ProjectError::NotFound(p.to_owned()),
            _ => ProjectError::Unreadable {
                path: p.to_owned(),
                error: e.to_string(),
            },
        })?;
        if !canonical.is_dir() {
            return Err(ProjectError::NotADirectory(p.to_owned()));
        }
        std::fs::read_dir(&canonical).map_err(|e| ProjectError::Unreadable {
            path: p.to_owned(),
            error: e.to_string(),
        })?;
        Ok(canonical)
    }

    fn is_initialized(&self, p: &Path) -> bool {
        p.join(DOT_CLICKHOUSE).is_dir()
    }

    fn exists(&self, p: &Path) -> bool {
        p.is_dir()
    }
}

/// A lenient fake: every absolute path is a readable directory (canonical = lexically
/// normalised, through `links`), except those marked missing or files. Headless runs, scenes and
/// tests use it, so `/fixture/acme` opens without existing on disk.
#[derive(Debug, Default)]
pub struct FakeFs {
    inner: Mutex<FakeInner>,
}

#[derive(Debug, Default)]
struct FakeInner {
    initialized: BTreeSet<PathBuf>,
    missing: BTreeSet<PathBuf>,
    files: BTreeSet<PathBuf>,
    /// Symlink → target.
    links: BTreeMap<PathBuf, PathBuf>,
}

impl FakeFs {
    pub fn new() -> Arc<FakeFs> {
        Arc::new(FakeFs::default())
    }

    fn with<R>(&self, f: impl FnOnce(&mut FakeInner) -> R) -> R {
        f(&mut self.inner.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub fn mark_initialized(&self, p: impl Into<PathBuf>) {
        self.with(|i| i.initialized.insert(p.into()));
    }

    pub fn mark_missing(&self, p: impl Into<PathBuf>) {
        self.with(|i| i.missing.insert(p.into()));
    }

    pub fn mark_file(&self, p: impl Into<PathBuf>) {
        self.with(|i| i.files.insert(p.into()));
    }

    /// `from` is a symlink to `to`.
    pub fn link(&self, from: impl Into<PathBuf>, to: impl Into<PathBuf>) {
        self.with(|i| i.links.insert(from.into(), to.into()));
    }
}

impl ProjectFs for FakeFs {
    fn canonicalize(&self, p: &Path) -> Result<PathBuf, ProjectError> {
        if !p.is_absolute() {
            return Err(ProjectError::Relative(p.to_owned()));
        }
        let mut c = normalise(p);
        self.with(|i| {
            if let Some(to) = i.links.get(&c) {
                c = normalise(to);
            }
            if i.missing.contains(&c) {
                Err(ProjectError::NotFound(p.to_owned()))
            } else if i.files.contains(&c) {
                Err(ProjectError::NotADirectory(p.to_owned()))
            } else {
                Ok(c)
            }
        })
    }

    fn is_initialized(&self, p: &Path) -> bool {
        self.with(|i| i.initialized.contains(p))
    }

    fn exists(&self, p: &Path) -> bool {
        self.with(|i| !i.missing.contains(p))
    }

    fn is_fake(&self) -> bool {
        true
    }
}

/// `.` and `..` resolved lexically.
fn normalise(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// [`ProjectId`] of a canonical path.
pub fn project_id(canonical: &Path) -> ProjectId {
    let digest = Sha256::digest(canonical.to_string_lossy().as_bytes());
    let hex: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
    ProjectId(hex)
}

/// `~/acme` for a path under `$HOME`, else the path as it is.
pub fn abbreviate_home(path: &Path) -> String {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    abbreviate(path, home.as_deref())
}

/// [`abbreviate_home`] with the home directory given.
pub fn abbreviate(path: &Path, home: Option<&Path>) -> String {
    match home.filter(|h| h.components().count() > 1) {
        Some(h) if path == h => "~".to_owned(),
        Some(h) => match path.strip_prefix(h) {
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => path.display().to_string(),
        },
        None => path.display().to_string(),
    }
}

/// `local clickhouse list --global` entries split by project.
#[derive(Debug, Default, PartialEq)]
pub struct GlobalGrouping<'a> {
    /// Entries whose `project` is an open project, by that project's id (open order).
    pub open: Vec<(ProjectId, Vec<&'a ServerEntry>)>,
    /// Every other project, by path (sorted).
    pub elsewhere: Vec<(PathBuf, Vec<&'a ServerEntry>)>,
    /// Entries with no `project`.
    pub unknown: Vec<&'a ServerEntry>,
}

/// The open projects, the active one and the recents.
pub struct Projects {
    open: Vec<Project>,
    active: Option<ProjectId>,
    recents: Vec<RecentProject>,
    fs: Arc<dyn ProjectFs>,
    generation: u64,
}

impl Default for Projects {
    fn default() -> Self {
        Self::new(Arc::new(RealFs))
    }
}

impl fmt::Debug for Projects {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Projects")
            .field("open", &self.open)
            .field("active", &self.active)
            .field("recents", &self.recents)
            .field("fake_fs", &self.fs.is_fake())
            .finish()
    }
}

impl Projects {
    pub fn new(fs: Arc<dyn ProjectFs>) -> Self {
        Self {
            open: Vec::new(),
            active: None,
            recents: Vec::new(),
            fs,
            generation: 0,
        }
    }

    pub fn fs(&self) -> &Arc<dyn ProjectFs> {
        &self.fs
    }

    /// Swaps the filesystem (headless runs move to [`FakeFs`]).
    pub fn set_fs(&mut self, fs: Arc<dyn ProjectFs>) {
        self.fs = fs;
        self.refresh_missing();
    }

    /// Increments on every change worth saving or drawing.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    fn changed(&mut self) {
        self.generation += 1;
    }

    /// Opens `path` (canonicalised; an open one is just activated), makes it active and puts it
    /// at the top of the recents.
    pub fn open(&mut self, path: &Path) -> Result<&Project, ProjectError> {
        self.open_at(path, SystemTime::now())
    }

    /// [`open`](Self::open) at a given wall-clock time (tests).
    pub fn open_at(&mut self, path: &Path, when: SystemTime) -> Result<&Project, ProjectError> {
        let canonical = self.fs.canonicalize(path)?;
        let i = self.insert(canonical);
        let id = self.open[i].id.clone();
        self.active = Some(id);
        self.touch(&self.open[i].path.clone(), when);
        self.changed();
        Ok(&self.open[i])
    }

    /// Adds an open project without touching recents or the active one; its index.
    fn insert(&mut self, canonical: PathBuf) -> usize {
        if let Some(i) = self.open.iter().position(|p| p.path == canonical) {
            return i;
        }
        let initialized = self.fs.is_initialized(&canonical);
        self.open.push(Project {
            id: project_id(&canonical),
            display: abbreviate_home(&canonical),
            path: canonical,
            initialized,
        });
        self.open.len() - 1
    }

    /// Moves `path` to the top of the recents.
    fn touch(&mut self, path: &Path, when: SystemTime) {
        let id = project_id(path);
        self.recents.retain(|r| r.id() != id);
        self.recents.insert(
            0,
            RecentProject {
                path: path.to_owned(),
                last_opened: when,
                missing: false,
            },
        );
        self.recents.truncate(MAX_RECENTS);
    }

    /// Makes the open project `id` active (and the most recent). False when it isn't open.
    pub fn activate(&mut self, id: &ProjectId) -> bool {
        let Some(p) = self.get(id).map(|p| p.path.clone()) else {
            return false;
        };
        if self.active.as_ref() != Some(id) {
            self.active = Some(id.clone());
        }
        self.touch(&p, SystemTime::now());
        self.changed();
        true
    }

    /// Closes `id`. Closing the active project activates the next open one (or the previous),
    /// or leaves none active.
    pub fn close(&mut self, id: &ProjectId) {
        let Some(i) = self.open.iter().position(|p| &p.id == id) else {
            return;
        };
        self.open.remove(i);
        if self.active.as_ref() == Some(id) {
            let next = self.open.get(i).or_else(|| self.open.last());
            self.active = next.map(|p| p.id.clone());
        }
        self.changed();
    }

    pub fn active(&self) -> Option<&Project> {
        let id = self.active.as_ref()?;
        self.get(id)
    }

    /// The active project's path: the `cwd` of every project-scoped chctl invocation.
    pub fn active_path(&self) -> Option<&Path> {
        self.active().map(|p| p.path.as_path())
    }

    pub fn get(&self, id: &ProjectId) -> Option<&Project> {
        self.open.iter().find(|p| &p.id == id)
    }

    /// The open project at `path` (canonical).
    pub fn by_path(&self, path: &Path) -> Option<&Project> {
        self.open.iter().find(|p| p.path == path)
    }

    /// Open projects in the order they were opened.
    pub fn open_projects(&self) -> &[Project] {
        &self.open
    }

    /// Open projects with the active one first (the sidebar's order).
    pub fn ordered(&self) -> Vec<&Project> {
        let mut v: Vec<&Project> = self.active().into_iter().collect();
        v.extend(
            self.open
                .iter()
                .filter(|p| Some(&p.id) != self.active.as_ref()),
        );
        v
    }

    pub fn is_empty(&self) -> bool {
        self.open.is_empty()
    }

    /// Most recent first.
    pub fn recents(&self) -> &[RecentProject] {
        &self.recents
    }

    /// Recents that aren't open now (the picker's second group).
    pub fn closed_recents(&self) -> impl Iterator<Item = &RecentProject> {
        self.recents
            .iter()
            .filter(|r| self.by_path(&r.path).is_none())
    }

    /// "Remove from recents". True when it was there.
    pub fn remove_recent(&mut self, id: &ProjectId) -> bool {
        let n = self.recents.len();
        self.recents.retain(|r| &r.id() != id);
        let removed = self.recents.len() != n;
        if removed {
            self.changed();
        }
        removed
    }

    /// Re-checks which recents' directories are gone.
    pub fn refresh_missing(&mut self) {
        let fs = self.fs.clone();
        let mut changed = false;
        for r in &mut self.recents {
            let missing = !fs.exists(&r.path);
            changed |= r.missing != missing;
            r.missing = missing;
        }
        if changed {
            self.changed();
        }
    }

    /// Records whether `id` is initialized (after `local init`).
    pub fn set_initialized(&mut self, id: &ProjectId, initialized: bool) {
        if let Some(p) = self.open.iter_mut().find(|p| &p.id == id)
            && p.initialized != initialized
        {
            p.initialized = initialized;
            self.changed();
        }
    }

    /// Re-checks `<path>/.clickhouse/` for `id`.
    pub fn recheck_initialized(&mut self, id: &ProjectId) {
        if let Some(path) = self.get(id).map(|p| p.path.clone()) {
            let initialized = self.fs.is_initialized(&path);
            self.set_initialized(id, initialized);
        }
    }

    /// chctl reported `scope_path` (`project_scope.path`) for the project at `path`. When it is
    /// another spelling of the same directory (a symlinked folder), re-keys the project to it
    /// and returns `(old, new)`.
    pub fn adopt_scope_path(
        &mut self,
        path: &Path,
        scope_path: &Path,
    ) -> Option<(Project, Project)> {
        if path == scope_path || self.by_path(scope_path).is_some() {
            return None;
        }
        let same = match (self.fs.canonicalize(scope_path), self.fs.canonicalize(path)) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        };
        if !same {
            return None;
        }
        let i = self.open.iter().position(|p| p.path == path)?;
        let old = self.open[i].clone();
        let new = Project {
            id: project_id(scope_path),
            path: scope_path.to_owned(),
            display: abbreviate_home(scope_path),
            initialized: old.initialized,
        };
        self.open[i] = new.clone();
        if self.active.as_ref() == Some(&old.id) {
            self.active = Some(new.id.clone());
        }
        for r in &mut self.recents {
            if r.path == old.path {
                r.path = new.path.clone();
            }
        }
        self.changed();
        Some((old, new))
    }

    /// Splits `--global` entries: those whose `project` is an open project go to that project,
    /// the rest into one group per path.
    pub fn group_global<'a>(&self, servers: &'a [ServerEntry]) -> GlobalGrouping<'a> {
        let mut open: Vec<(ProjectId, Vec<&'a ServerEntry>)> = self
            .open
            .iter()
            .map(|p| (p.id.clone(), Vec::new()))
            .collect();
        let mut elsewhere: BTreeMap<PathBuf, Vec<&'a ServerEntry>> = BTreeMap::new();
        let mut unknown = Vec::new();
        for s in servers {
            let Some(p) = s.project.as_deref().map(Path::new) else {
                unknown.push(s);
                continue;
            };
            match self.open.iter().position(|o| o.path == p) {
                Some(i) => open[i].1.push(s),
                None => elsewhere.entry(p.to_owned()).or_default().push(s),
            }
        }
        open.retain(|(_, v)| !v.is_empty());
        GlobalGrouping {
            open,
            elsewhere: elsewhere.into_iter().collect(),
            unknown,
        }
    }

    /// Writes the open projects to `ws.open_projects` and the active project and recents to
    /// `ws.extra["projects"]`.
    pub fn save_to(&self, ws: &mut WorkspaceFile) {
        ws.open_projects = self.open.iter().map(|p| p.path.clone()).collect();
        let saved = SavedProjects {
            active: self.active().map(|p| p.path.clone()),
            recents: self
                .recents
                .iter()
                .map(|r| SavedRecent {
                    path: r.path.clone(),
                    last_opened: r
                        .last_opened
                        .duration_since(UNIX_EPOCH)
                        .map_or(0, |d| d.as_secs()),
                })
                .collect(),
        };
        // Plain paths, strings and integers: encoding can't fail.
        if let Ok(v) = serde_json::to_value(saved) {
            ws.extra.insert(WORKSPACE_KEY.to_owned(), v);
        }
    }

    /// Restores what [`save_to`](Self::save_to) wrote. Open projects whose folder is gone are
    /// left closed (they stay in the recents, marked missing).
    pub fn restore(&mut self, ws: &WorkspaceFile) {
        let saved: SavedProjects = ws
            .extra
            .get(WORKSPACE_KEY)
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        self.recents = saved
            .recents
            .into_iter()
            .map(|r| RecentProject {
                last_opened: UNIX_EPOCH + Duration::from_secs(r.last_opened),
                missing: false,
                path: r.path,
            })
            .collect();
        let mut seen = BTreeSet::new();
        self.recents.retain(|r| seen.insert(r.id()));
        self.recents.truncate(MAX_RECENTS);
        self.open.clear();
        for p in &ws.open_projects {
            if let Ok(c) = self.fs.canonicalize(p) {
                self.insert(c);
            }
        }
        self.active = saved
            .active
            .as_deref()
            .and_then(|a| self.by_path(a))
            .or_else(|| self.open.first())
            .map(|p| p.id.clone());
        self.refresh_missing();
        self.changed();
    }
}

#[derive(Default, Serialize, Deserialize)]
struct SavedProjects {
    #[serde(default)]
    active: Option<PathBuf>,
    #[serde(default)]
    recents: Vec<SavedRecent>,
}

#[derive(Serialize, Deserialize)]
struct SavedRecent {
    path: PathBuf,
    /// Unix seconds.
    #[serde(default)]
    last_opened: u64,
}

#[cfg(test)]
#[path = "projects_tests.rs"]
mod tests;
