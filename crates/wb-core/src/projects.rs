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
use std::io::{BufRead, BufReader};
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

const CONTEXT_FILE: &str = "context.json";
const CREDENTIALS_FILE: &str = "credentials.json";
const DOT_ENV: &str = ".env";

/// The first 12 hex characters of SHA-256 of the canonical path: a short, stable id for element
/// keys (never contains `/`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ProjectId(pub String);

impl fmt::Display for ProjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// How a project folder was created or attached (UX v2, D-19).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProjectSource {
    /// An existing folder linked by the user.
    #[default]
    Linked,
    /// A folder created and managed by Workbench under its managed root.
    Managed,
}

/// Effective ClickHouse Cloud access level for a project (UX v2, D-19).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProjectCloudAccess {
    #[default]
    LocalOnly,
    CloudReadOnly,
    CloudReadWrite,
}

impl ProjectCloudAccess {
    pub fn label(self) -> &'static str {
        match self {
            Self::LocalOnly => "Local only",
            Self::CloudReadOnly => "Cloud · read-only",
            Self::CloudReadWrite => "Cloud · read/write",
        }
    }
}

/// Why attaching a ClickHouse Cloud organization to a project failed (D-19 1:1 invariant).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OrgAttachError {
    ProjectNotFound(ProjectId),
    OrgAlreadyAssigned {
        org_id: String,
        project_name: String,
    },
    ProjectAlreadyHasOrg {
        project_name: String,
        existing_org_id: String,
    },
}

impl fmt::Display for OrgAttachError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ProjectNotFound(id) => write!(f, "project {id} is not open"),
            Self::OrgAlreadyAssigned {
                org_id,
                project_name,
            } => write!(
                f,
                "organization {org_id} is already attached to project {project_name}"
            ),
            Self::ProjectAlreadyHasOrg {
                project_name,
                existing_org_id,
            } => write!(
                f,
                "project {project_name} already has organization {existing_org_id} attached"
            ),
        }
    }
}

impl std::error::Error for OrgAttachError {}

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
    /// Display name (defaults to folder basename, falling back to `display`).
    pub name: String,
    /// Whether the folder was linked by the user or created under Workbench's managed root.
    pub source: ProjectSource,
    /// At most one ClickHouse Cloud organization pinned to this project (D-19).
    pub cloud_org_id: Option<String>,
    /// Whether the project has a local API key configured (presence only; secret is never stored).
    pub has_api_key: bool,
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
    InvalidName(String),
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
            Self::InvalidName(name) => write!(f, "invalid project name: {name:?}"),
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
    /// Creates `p` and any missing parent directories (used by [`Projects::create_managed`]).
    fn create_dir_all(&self, p: &Path) -> Result<(), ProjectError>;
    /// Reads the pinned Cloud organization id from `<p>/.clickhouse/context.json`, if present.
    fn read_context_org_id(&self, p: &Path) -> Option<String> {
        let _ = p;
        None
    }
    /// Whether `<p>` has a local Cloud API key configured (`<p>/.clickhouse/credentials.json` or
    /// `<p>/.env`), without reading or storing any secret.
    fn has_api_key(&self, p: &Path) -> bool {
        let _ = p;
        false
    }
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

    fn create_dir_all(&self, p: &Path) -> Result<(), ProjectError> {
        if p.exists() && !p.is_dir() {
            return Err(ProjectError::NotADirectory(p.to_owned()));
        }
        std::fs::create_dir_all(p).map_err(|e| ProjectError::Unreadable {
            path: p.to_owned(),
            error: e.to_string(),
        })
    }

    fn read_context_org_id(&self, p: &Path) -> Option<String> {
        read_context_org_id_from(&p.join(DOT_CLICKHOUSE).join(CONTEXT_FILE))
    }

    fn has_api_key(&self, p: &Path) -> bool {
        credentials_has_api_key(&p.join(DOT_CLICKHOUSE).join(CREDENTIALS_FILE))
            || dotenv_has_api_key(&p.join(DOT_ENV))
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
    /// `<path>/.clickhouse/context.json` org pins.
    context_orgs: BTreeMap<PathBuf, String>,
    /// Projects with a local Cloud API key configured.
    api_keys: BTreeSet<PathBuf>,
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

    /// Configures the `.clickhouse/context.json` org pin returned for `p`.
    pub fn set_context_org(&self, p: impl Into<PathBuf>, org_id: Option<String>) {
        let p = normalise(&p.into());
        let org_id = org_id.and_then(|s| {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        });
        self.with(|i| match org_id {
            Some(id) => {
                i.context_orgs.insert(p, id);
            }
            None => {
                i.context_orgs.remove(&p);
            }
        });
    }

    /// Configures whether `p` reports a local Cloud API key.
    pub fn set_api_key(&self, p: impl Into<PathBuf>, present: bool) {
        let p = normalise(&p.into());
        self.with(|i| {
            if present {
                i.api_keys.insert(p);
            } else {
                i.api_keys.remove(&p);
            }
        });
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

    fn create_dir_all(&self, p: &Path) -> Result<(), ProjectError> {
        if !p.is_absolute() {
            return Err(ProjectError::Relative(p.to_owned()));
        }
        let c = normalise(p);
        self.with(|i| {
            if i.files.contains(&c) {
                return Err(ProjectError::NotADirectory(p.to_owned()));
            }
            i.missing.remove(&c);
            Ok(())
        })
    }

    fn read_context_org_id(&self, p: &Path) -> Option<String> {
        let c = normalise(p);
        self.with(|i| i.context_orgs.get(&c).cloned())
    }

    fn has_api_key(&self, p: &Path) -> bool {
        let c = normalise(p);
        self.with(|i| i.api_keys.contains(&c))
    }

    fn is_fake(&self) -> bool {
        true
    }
}

#[derive(Deserialize)]
struct ContextFile {
    #[serde(default)]
    org: Option<ContextOrg>,
}

#[derive(Deserialize)]
struct ContextOrg {
    #[serde(default)]
    id: String,
}

fn read_context_org_id_from(path: &Path) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let ctx: ContextFile = serde_json::from_reader(BufReader::new(file)).ok()?;
    let id = ctx.org?.id;
    let trimmed = id.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

#[derive(Deserialize)]
struct CredentialsPresence {
    #[serde(default)]
    api_key: Option<String>,
}

fn credentials_has_api_key(path: &Path) -> bool {
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let Ok(creds) = serde_json::from_reader::<_, CredentialsPresence>(BufReader::new(file)) else {
        return false;
    };
    creds
        .api_key
        .as_deref()
        .is_some_and(|k| !k.trim().is_empty())
}

fn dotenv_has_api_key(path: &Path) -> bool {
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let reader = BufReader::new(file);
    for line in reader.lines() {
        let Ok(line) = line else {
            return false;
        };
        if env_line_has_api_key(&line) {
            return true;
        }
    }
    false
}

fn env_line_has_api_key(raw_line: &str) -> bool {
    let line = raw_line.trim();
    if line.is_empty() || line.starts_with('#') {
        return false;
    }
    let line = line
        .strip_prefix("export")
        .filter(|rest| rest.starts_with(char::is_whitespace))
        .map_or(line, str::trim_start);
    let Some((lhs, rhs)) = line.split_once('=') else {
        return false;
    };
    let name = lhs.trim();
    if name != "CLICKHOUSE_CLOUD_API_KEY" && name != "CLICKHOUSE_API_KEY" {
        return false;
    }
    env_value_non_empty(rhs)
}

fn env_value_non_empty(rhs: &str) -> bool {
    let v = rhs.trim();
    if v.is_empty() || v.starts_with('#') {
        return false;
    }
    if let Some(rest) = v.strip_prefix('"') {
        let content = rest.split_once('"').map_or(rest, |(inner, _)| inner);
        return !content.trim().is_empty();
    }
    if let Some(rest) = v.strip_prefix('\'') {
        let content = rest.split_once('\'').map_or(rest, |(inner, _)| inner);
        return !content.trim().is_empty();
    }
    let before_comment = v.split_once('#').map_or(v, |(val, _)| val);
    !before_comment.trim().is_empty()
}

fn default_project_name(path: &Path, display: &str) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .map_or_else(|| display.to_owned(), str::to_owned)
}

fn validate_managed_name(name: &str) -> Result<&str, ProjectError> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed != name
        || name == "."
        || name.contains("..")
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
    {
        return Err(ProjectError::InvalidName(name.to_owned()));
    }
    let mut comps = Path::new(name).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => Ok(name),
        _ => Err(ProjectError::InvalidName(name.to_owned())),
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
        let display = abbreviate_home(&canonical);
        let name = default_project_name(&canonical, &display);
        let cloud_org_id = self
            .fs
            .read_context_org_id(&canonical)
            .filter(|org_id| self.project_for_org(org_id).is_none());
        let has_api_key = self.fs.has_api_key(&canonical);
        self.open.push(Project {
            id: project_id(&canonical),
            path: canonical,
            display,
            initialized,
            name,
            source: ProjectSource::Linked,
            cloud_org_id,
            has_api_key,
        });
        self.open.len() - 1
    }

    /// Validates `name` (non-empty, safe single path segment, no `/` or `..`), creates
    /// `<managed_root>/<name>` via [`ProjectFs::create_dir_all`], and opens it as
    /// [`ProjectSource::Managed`].
    pub fn create_managed(
        &mut self,
        name: &str,
        managed_root: &Path,
    ) -> Result<&Project, ProjectError> {
        let valid_name = validate_managed_name(name)?;
        if !managed_root.is_absolute() {
            return Err(ProjectError::Relative(managed_root.to_owned()));
        }
        let target = managed_root.join(valid_name);
        self.fs.create_dir_all(&target)?;
        let canonical = self.fs.canonicalize(&target)?;
        let i = self.insert(canonical);
        self.open[i].source = ProjectSource::Managed;
        self.open[i].name = valid_name.to_owned();
        let id = self.open[i].id.clone();
        let path = self.open[i].path.clone();
        self.active = Some(id);
        self.touch(&path, SystemTime::now());
        self.changed();
        Ok(&self.open[i])
    }

    /// Attaches `org_id` to project `id`, enforcing D-19's 1:1 invariant: at most one Cloud
    /// organization per project, and one organization cannot be attached to two projects.
    pub fn attach_cloud_org(
        &mut self,
        id: &ProjectId,
        org_id: impl Into<String>,
    ) -> Result<(), OrgAttachError> {
        let org_id = org_id.into();
        let Some(i) = self.open.iter().position(|p| &p.id == id) else {
            return Err(OrgAttachError::ProjectNotFound(id.clone()));
        };
        if let Some(other) = self
            .open
            .iter()
            .find(|p| &p.id != id && p.cloud_org_id.as_deref() == Some(org_id.as_str()))
        {
            return Err(OrgAttachError::OrgAlreadyAssigned {
                org_id,
                project_name: other.name.clone(),
            });
        }
        if let Some(existing) = &self.open[i].cloud_org_id {
            if *existing == org_id {
                return Ok(());
            }
            return Err(OrgAttachError::ProjectAlreadyHasOrg {
                project_name: self.open[i].name.clone(),
                existing_org_id: existing.clone(),
            });
        }
        self.open[i].cloud_org_id = Some(org_id);
        self.changed();
        Ok(())
    }

    /// Attaches or replaces project `id`'s Cloud organization, still refusing if `org_id` is
    /// already attached to a different project.
    pub fn replace_cloud_org(
        &mut self,
        id: &ProjectId,
        org_id: impl Into<String>,
    ) -> Result<(), OrgAttachError> {
        let org_id = org_id.into();
        let Some(i) = self.open.iter().position(|p| &p.id == id) else {
            return Err(OrgAttachError::ProjectNotFound(id.clone()));
        };
        if let Some(other) = self
            .open
            .iter()
            .find(|p| &p.id != id && p.cloud_org_id.as_deref() == Some(org_id.as_str()))
        {
            return Err(OrgAttachError::OrgAlreadyAssigned {
                org_id,
                project_name: other.name.clone(),
            });
        }
        if self.open[i].cloud_org_id.as_deref() == Some(org_id.as_str()) {
            return Ok(());
        }
        self.open[i].cloud_org_id = Some(org_id);
        self.changed();
        Ok(())
    }

    /// Detaches any Cloud organization attached to `id`, returning its id if one was attached.
    pub fn detach_cloud_org(&mut self, id: &ProjectId) -> Option<String> {
        let p = self.open.iter_mut().find(|p| &p.id == id)?;
        let prev = p.cloud_org_id.take()?;
        self.changed();
        Some(prev)
    }

    /// The open project currently attached to `org_id`, if any.
    pub fn project_for_org(&self, org_id: &str) -> Option<&Project> {
        self.open
            .iter()
            .find(|p| p.cloud_org_id.as_deref() == Some(org_id))
    }

    /// Returns the subset of `all_org_ids` not currently attached to any open project, preserving
    /// input order.
    pub fn unassigned_org_ids<'a>(
        &self,
        all_org_ids: impl IntoIterator<Item = &'a str>,
    ) -> Vec<&'a str> {
        all_org_ids
            .into_iter()
            .filter(|org_id| self.project_for_org(org_id).is_none())
            .collect()
    }

    /// Computes a project's effective ClickHouse Cloud access level (UX v2, D-19).
    pub fn cloud_access(&self, id: &ProjectId, oauth_signed_in: bool) -> ProjectCloudAccess {
        let Some(p) = self.get(id) else {
            return ProjectCloudAccess::LocalOnly;
        };
        if p.has_api_key {
            ProjectCloudAccess::CloudReadWrite
        } else if p.cloud_org_id.is_some() && oauth_signed_in {
            ProjectCloudAccess::CloudReadOnly
        } else {
            ProjectCloudAccess::LocalOnly
        }
    }

    /// Updates runtime Cloud context (`cloud_org_id` and `has_api_key`) for `id` when
    /// `.clickhouse/context.json` or `credentials.json` changes via WB-047 live refresh.
    pub fn sync_project_context(
        &mut self,
        id: &ProjectId,
        org_id: Option<String>,
        has_api_key: bool,
    ) {
        let org_id = org_id.and_then(|s| {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        });
        let conflict = org_id.as_deref().is_some_and(|oid| {
            self.open
                .iter()
                .any(|other| &other.id != id && other.cloud_org_id.as_deref() == Some(oid))
        });
        let Some(p) = self.open.iter_mut().find(|p| &p.id == id) else {
            return;
        };
        let mut changed = false;
        if !conflict && p.cloud_org_id != org_id {
            p.cloud_org_id = org_id;
            changed = true;
        }
        if p.has_api_key != has_api_key {
            p.has_api_key = has_api_key;
            changed = true;
        }
        if changed {
            self.changed();
        }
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
        let display = abbreviate_home(scope_path);
        let old_default = default_project_name(&old.path, &old.display);
        let name = if old.name == old_default {
            default_project_name(scope_path, &display)
        } else {
            old.name.clone()
        };
        let new = Project {
            id: project_id(scope_path),
            path: scope_path.to_owned(),
            display,
            initialized: old.initialized,
            name,
            source: old.source,
            cloud_org_id: old.cloud_org_id.clone(),
            has_api_key: old.has_api_key,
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

    /// Writes the open projects to `ws.open_projects` and the active project, recents, and UX v2
    /// metadata (`org_pins`, `managed_paths`, `names`) to `ws.extra["projects"]`.
    pub fn save_to(&self, ws: &mut WorkspaceFile) {
        ws.open_projects = self.open.iter().map(|p| p.path.clone()).collect();
        let mut org_pins = BTreeMap::new();
        let mut managed_paths = BTreeSet::new();
        let mut names = BTreeMap::new();
        for p in &self.open {
            if let Some(org_id) = &p.cloud_org_id {
                org_pins.insert(p.path.clone(), org_id.clone());
            }
            if p.source == ProjectSource::Managed {
                managed_paths.insert(p.path.clone());
            }
            names.insert(p.path.clone(), p.name.clone());
        }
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
            org_pins,
            managed_paths,
            names,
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
                let i = self.insert(c);
                let path = self.open[i].path.clone();
                if saved.managed_paths.contains(&path) || saved.managed_paths.contains(p) {
                    self.open[i].source = ProjectSource::Managed;
                }
                if let Some(name) = saved.names.get(&path).or_else(|| saved.names.get(p)) {
                    let trimmed = name.trim();
                    if !trimmed.is_empty() {
                        self.open[i].name = trimmed.to_owned();
                    }
                }
                if self.open[i].cloud_org_id.is_none()
                    && let Some(org_id) =
                        saved.org_pins.get(&path).or_else(|| saved.org_pins.get(p))
                {
                    let trimmed = org_id.trim();
                    if !trimmed.is_empty() && self.project_for_org(trimmed).is_none() {
                        self.open[i].cloud_org_id = Some(trimmed.to_owned());
                    }
                }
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
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    org_pins: BTreeMap<PathBuf, String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    managed_paths: BTreeSet<PathBuf>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    names: BTreeMap<PathBuf, String>,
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
