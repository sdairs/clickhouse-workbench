//! `project_home`: the UX v2 Project page (`design/07-ux-v2.md`).
//!
//! One tab per project (`TabSpec { kind: "project", singleton: false }`), keyed by project path /
//! [`ProjectId`] so opening the same project re-activates its existing tab instead of creating a
//! duplicate.
//!
//! Sections:
//! - [`Section::Overview`]: local ClickHouse & Postgres servers, pinned/active Cloud org services,
//!   and the live-refresh indicator (`live/indicator`).
//! - [`Section::SavedQueries`]: project pinned history queries and Cloud saved queries (with an
//!   `API` badge when published as a Query API endpoint).
//! - [`Section::CloudAccess`]: pinned Cloud organization management (`clickhousectl cloud use`),
//!   credential status, D-19 scoped `.env` / API-key paste box, and OAuth / sign-up entry points.
//!
//! Keys: `project-home/tab`, `project-home/header`, `project-home/cloud-pill`,
//! `project-home/action/{promote-to-cloud,new-agent,open-map}`, `project-home/attention`
//! (`project-home/attention/<key>`), `project-home/sections`, `project-home/overview`
//! (`…/local`, `…/cloud`), `project-home/saved-queries` (`…/cloud/<svc>/<id>`,
//! `…/pinned/<uuid>`), `project-home/cloud-access` (`…/credentials`, `…/org-pin`, `…/api-key`,
//! `…/paste-input`, `…/paste-save`, `…/paste-clear`, `…/paste-status`, `…/d19-note`).

pub mod cloud_access;
#[cfg(test)]
mod tests;
pub mod view;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rune::{TextEdit, Tx};
use serde_json::{Value, json};
use wb_core::projects::{ProjectId, abbreviate_home, project_id};

use crate::action::Action;
use crate::feature::{CloseVerdict, Feature, TabSpec, TabTitle};
use crate::features::cloud_auth::org_pin;
use crate::features::cloud_auth::status::Call;
use crate::shell::TabId;
use crate::state::AppState;

/// The feature id and key prefix.
pub const FEATURE_ID: &str = "project_home";
/// The main-pane tab kind.
pub const KIND: &str = "project";

pub static FEATURE: Feature = Feature {
    id: FEATURE_ID,
    tabs: &[TabSpec {
        kind: KIND,
        singleton: false,
        title,
        view: view::view,
        save,
        restore,
        close,
    }],
    poll: Some(poll),
    ..Feature::NONE
};

/// `project.open`: opens (or focuses) the active project's Project Home tab.
pub static OPEN: Action = Action {
    id: "project.open",
    title: "Open project home",
    section: "Projects",
    keywords: &["project", "home", "map", "cloud access"],
    enabled: crate::features::projects::require_project,
    run: |s, _| {
        if let Some(path) = s.projects.active_path().map(Path::to_path_buf) {
            open(s, &path);
        }
    },
    ..Action::BASE
};

/// The active section inside a Project Home tab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Section {
    #[default]
    Overview,
    SavedQueries,
    CloudAccess,
}

impl Section {
    pub const ALL: [Section; 3] = [
        Section::Overview,
        Section::SavedQueries,
        Section::CloudAccess,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Section::Overview => "Overview",
            Section::SavedQueries => "Saved queries",
            Section::CloudAccess => "Cloud access",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Section::Overview => "overview",
            Section::SavedQueries => "saved-queries",
            Section::CloudAccess => "cloud-access",
        }
    }

    pub fn from_key(key: &str) -> Option<Section> {
        match key {
            "overview" => Some(Section::Overview),
            "saved-queries" => Some(Section::SavedQueries),
            "cloud-access" => Some(Section::CloudAccess),
            _ => None,
        }
    }

    pub fn index(self) -> usize {
        match self {
            Section::Overview => 0,
            Section::SavedQueries => 1,
            Section::CloudAccess => 2,
        }
    }

    pub fn from_index(idx: usize) -> Section {
        match idx {
            1 => Section::SavedQueries,
            2 => Section::CloudAccess,
            _ => Section::Overview,
        }
    }
}

/// Inline feedback message shown in the Project Home UI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Feedback {
    Info(String),
    Success(String),
    Error(String),
}

impl Feedback {
    pub fn text(&self) -> &str {
        match self {
            Feedback::Info(s) | Feedback::Success(s) | Feedback::Error(s) => s.as_str(),
        }
    }
}

/// Per-project UI state for a Project Home tab.
pub struct ProjectPage {
    pub path: PathBuf,
    pub section: Section,
    /// Secure draft text for pasting a `.env` block or `KEY:SECRET` pair.
    pub paste_draft: TextEdit,
    /// Inline status message for the `.env` / API-key paste box.
    pub paste_status: Option<Feedback>,
    /// Transient feedback for org pinning or header actions.
    pub feedback: Option<Feedback>,
    /// In-memory override of the pinned org id updated immediately after `cloud use` succeeds.
    pub pinned_org_cache: Option<Option<String>>,
}

impl ProjectPage {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            section: Section::Overview,
            paste_draft: TextEdit::new("").secure(),
            paste_status: None,
            feedback: None,
            pinned_org_cache: None,
        }
    }
}

/// `AppState::project_home`.
#[derive(Default)]
pub struct State {
    /// Open shell tabs mapped to their owning project id.
    pub tabs: BTreeMap<TabId, ProjectId>,
    /// Per-project UI state, keyed by [`ProjectId`].
    pub pages: BTreeMap<ProjectId, ProjectPage>,
    /// Fallback edit target if a page closes mid-frame.
    pub scratch: TextEdit,
    /// In-flight `clickhousectl cloud use` call: `(project_id, requested_org_id, call)`.
    pub(crate) org_pin_call: Option<(ProjectId, Option<String>, Call)>,
    /// In-flight direct API-key login call: `(project_id, call)`.
    pub(crate) key_save_call: Option<(ProjectId, Call)>,
    pub(crate) toast_seq: u64,
    pub generation: u64,
}

impl State {
    pub fn page_for_tab(&self, tab: TabId) -> Option<(&ProjectId, &ProjectPage)> {
        let pid = self.tabs.get(&tab)?;
        let page = self.pages.get(pid)?;
        Some((pid, page))
    }

    pub fn page_mut(&mut self, pid: &ProjectId) -> Option<&mut ProjectPage> {
        self.pages.get_mut(pid)
    }

    pub(crate) fn changed(&mut self) {
        self.generation += 1;
    }
}

/// Deterministic, stable [`TabId`] derived from `project_path`'s [`ProjectId`].
pub fn tab_id(project_path: &Path) -> TabId {
    let pid = project_id(project_path);
    let raw = u64::from_str_radix(&pid.0, 16).unwrap_or(1);
    TabId(raw.max(1))
}

/// Resolves `project_path` against open projects if already open, else returns it as-is.
fn resolve_project_path(s: &AppState, project_path: &Path) -> PathBuf {
    s.projects
        .projects
        .by_path(project_path)
        .map(|p| p.path.clone())
        .unwrap_or_else(|| project_path.to_path_buf())
}

/// Opens (or re-activates) the Project Home tab for `project_path`.
///
/// Each project has at most one Project Home tab: opening an already-open project activates its
/// existing tab rather than creating a duplicate.
pub fn open(s: &mut AppState, project_path: &Path) -> TabId {
    let path = resolve_project_path(s, project_path);
    let pid = project_id(&path);

    if let Some(existing) = s
        .project_home
        .tabs
        .iter()
        .find(|(tab, id)| *id == &pid && s.shell.tabs.contains(**tab))
        .map(|(tab, _)| *tab)
    {
        s.shell.tabs.activate(existing);
        s.shell.sync();
        return existing;
    }

    let tab = s.shell.tabs.open_as(KIND, false);
    s.project_home.tabs.insert(tab, pid.clone());
    s.project_home
        .pages
        .entry(pid)
        .or_insert_with(|| ProjectPage::new(path));
    s.project_home.changed();
    s.shell.sync();
    tab
}

/// Opens the Project Home tab for `project_path` directly on `section`.
#[allow(dead_code, reason = "public helper for sidebar and callers")]
pub fn open_section(s: &mut AppState, project_path: &Path, section: Section) -> TabId {
    let tab = open(s, project_path);
    if let Some(pid) = s.project_home.tabs.get(&tab).cloned()
        && let Some(page) = s.project_home.pages.get_mut(&pid)
    {
        page.section = section;
        s.project_home.changed();
    }
    tab
}

/// Short display name for a project folder (its last path component, or abbreviated path).
pub fn project_folder_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| abbreviate_home(path))
}

/// Canonical display path (`~/acme` under `$HOME`, else full path).
pub fn display_path(s: &AppState, path: &Path) -> String {
    s.projects
        .projects
        .by_path(path)
        .map(|p| p.display.clone())
        .unwrap_or_else(|| abbreviate_home(path))
}

/// Pinned organization id for `project_path`, reading the cached pin override if one was just
/// written in this session, else `.clickhouse/context.json` via [`org_pin`].
pub fn pinned_org_id(s: &AppState, project_path: &Path) -> Option<String> {
    let pid = project_id(project_path);
    if let Some(page) = s.project_home.pages.get(&pid)
        && let Some(cached) = &page.pinned_org_cache
    {
        return cached.clone();
    }
    org_pin::read_local_context_org_id(project_path)
}

/// The Cloud organization id governing `project_path`: its pinned org (`.clickhouse/context.json`),
/// falling back to the inventory's active organization.
pub fn effective_org_id(s: &AppState, project_path: &Path) -> Option<String> {
    pinned_org_id(s, project_path).or_else(|| s.inventory.active_org().map(str::to_owned))
}

/// Organization display name for `org_id`, falling back to `org_id` itself when unlisted.
pub fn org_display_name(s: &AppState, org_id: &str) -> String {
    s.inventory
        .orgs
        .iter()
        .find(|o| o.id == org_id)
        .map(|o| {
            if o.name.is_empty() {
                o.id.clone()
            } else {
                o.name.clone()
            }
        })
        .unwrap_or_else(|| org_id.to_owned())
}

fn title(s: &AppState, tab: TabId) -> TabTitle {
    let Some((_, page)) = s.project_home.page_for_tab(tab) else {
        return TabTitle::new("Project");
    };
    TabTitle::new(project_folder_name(&page.path))
}

fn save(s: &AppState, tab: TabId) -> Option<Value> {
    let (_, page) = s.project_home.page_for_tab(tab)?;
    Some(json!({
        "path": page.path.to_string_lossy().into_owned(),
        "section": page.section.key(),
        "stable_tab_id": tab_id(&page.path).0,
    }))
}

fn restore(s: &mut AppState, tab: TabId, v: &Value) -> bool {
    let Some(raw_path) = v.get("path").and_then(Value::as_str) else {
        return false;
    };
    if raw_path.trim().is_empty() {
        return false;
    }
    let path = PathBuf::from(raw_path);
    let pid = project_id(&path);
    let section = v
        .get("section")
        .and_then(Value::as_str)
        .and_then(Section::from_key)
        .unwrap_or_default();
    s.project_home.tabs.insert(tab, pid.clone());
    let page = s
        .project_home
        .pages
        .entry(pid)
        .or_insert_with(|| ProjectPage::new(path));
    page.section = section;
    true
}

fn close(s: &mut AppState, tab: TabId) -> CloseVerdict {
    s.project_home.tabs.remove(&tab);
    s.project_home.changed();
    CloseVerdict::Close
}

fn poll(s: &mut AppState, _now: f64, _tx: &mut Tx) -> bool {
    let before = s.project_home.tabs.len();
    s.project_home
        .tabs
        .retain(|tab, _| s.shell.tabs.contains(*tab));
    let mut changed = s.project_home.tabs.len() != before;
    changed |= cloud_access::land_org_pin(s);
    changed |= cloud_access::land_key_save(s);
    changed
}
