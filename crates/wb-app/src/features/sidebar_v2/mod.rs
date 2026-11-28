//! `sidebar_v2`: UX v2 Projects Sidebar & Focused-Tab Scope (`design/07-ux-v2.md`).
//!
//! - [`FEATURE`] (`id: "sidebar_v2"`, `SidebarSpec { order: 50 }`) renders the collapsible
//!   `"Projects"` section ([`projects_section`]) and mounts the New / Open Project dialog and
//!   project context menu overlays.
//! - Unassigned ClickHouse Cloud organizations are intentionally kept out of the sidebar so
//!   signing in to Cloud adds zero noise; users attach an organization from the New Project
//!   dialog or a project's `Cloud access` section (helpers live in [`unassigned`]).
//! - All ClickHouse Cloud auth status, sign-in, account creation, console access, and sign-out
//!   live in the single top-right `cloud_auth/chip` toolbar popover.
//! - [`scope`] resolves [`focused_project`] and [`focused_cloud_org`] from the focused tab.
//!
//! Keys: `sidebar-v2/projects` (`…/add`, `…/empty`, `…/all`), `sidebar-v2/project/<id>`
//! (`…/toggle`, `…/access`, `…/empty`, `…/local`, `…/cloud`, `…/cloud/loading`,
//! `…/cloud/empty`, `…/cloud/stale`, `…/cloud/stale/{retry,copy}`),
//! `sidebar-v2/project-menu`, `sidebar-v2/local/<target key>`, `sidebar-v2/cloud/<target key>`,
//! `sidebar-v2/new-project/{name,error,sign-in,org/none,org/<org>,recent/<id>,link-folder,cancel,create}`.

pub mod projects_section;
pub mod scope;
#[cfg(test)]
mod tests;
pub mod unassigned;

use std::collections::BTreeSet;

use rune::{Cx, PointerPress, TextEdit, Tx};
use rune_kit::SidebarSection;
use wb_core::projects::ProjectId;

use crate::action::Action;
use crate::feature::{Feature, SidebarSpec, ViewCtx};
use crate::features::cloud_auth::status::Call;
use crate::state::AppState;

#[allow(unused_imports, reason = "public UX v2 scope helpers")]
pub use scope::{focused_cloud_org, focused_project};

pub const FEATURE_ID: &str = "sidebar_v2";

pub static FEATURE: Feature = Feature {
    id: FEATURE_ID,
    sidebar: Some(SidebarSpec {
        order: 50,
        sections,
    }),
    overlays: Some(overlays),
    poll: Some(poll),
    ..Feature::NONE
};

/// `projects.new-managed`: opens the New Project dialog.
pub static NEW_MANAGED_PROJECT: Action = Action {
    id: "projects.new-managed",
    title: "New managed project",
    section: "Projects",
    keywords: &["project", "new", "managed", "create", "folder"],
    run: |s, _| projects_section::open_new_project_dialog(s),
    ..Action::BASE
};

/// Modal dialog state for creating a new Workbench-managed project (`<WB_HOME>/projects/<name>`),
/// optionally attaching an unassigned ClickHouse Cloud organization or reopening a recent folder.
#[derive(Default)]
pub struct NewProjectDialog {
    pub open: bool,
    pub name_edit: TextEdit,
    /// Optional unassigned ClickHouse Cloud org id to attach on create.
    pub selected_org: Option<String>,
    /// Last auto-filled project name from picking an org (so switching orgs updates it cleanly
    /// without overwriting a name the user typed manually).
    pub(crate) auto_filled_name: Option<String>,
    pub error: Option<String>,
}

/// `AppState::sidebar_v2`.
#[derive(Default)]
pub struct State {
    /// Collapsed project ids in the UX v2 Projects sidebar.
    pub collapsed: BTreeSet<ProjectId>,
    /// Open right-click context menu on a project row.
    pub project_menu: Option<(ProjectId, PointerPress)>,
    /// New / Open project dialog state.
    pub new_project: NewProjectDialog,
    /// Optional Focus mode filter narrowing the sidebar to a single project.
    pub focused_project_filter: Option<ProjectId>,
    /// In-flight `clickhousectl cloud use --org-id <org>` call triggered when attaching an org.
    pub(crate) move_pin_call: Option<(ProjectId, String, Call)>,
    /// Increments whenever sidebar_v2 UI state mutates.
    pub generation: u64,
    seen: u64,
}

impl State {
    pub(crate) fn changed(&mut self) {
        self.generation += 1;
    }

    pub fn is_collapsed(&self, id: &ProjectId) -> bool {
        self.collapsed.contains(id)
    }
}

fn sections(s: &AppState, vcx: &mut ViewCtx<'_>) -> Vec<SidebarSection> {
    vec![projects_section::section(s, vcx)]
}

fn overlays(s: &AppState, _cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    projects_section::new_project_overlay(s, vcx);
    projects_section::project_menu_overlay(s, vcx);
}

fn poll(s: &mut AppState, _now: f64, _tx: &mut Tx) -> bool {
    let mut changed = unassigned::land_move_pin(s);

    if let Some(pid) = s.sidebar_v2.focused_project_filter.clone()
        && s.projects.projects.get(&pid).is_none()
    {
        s.sidebar_v2.focused_project_filter = None;
        s.sidebar_v2.changed();
        changed = true;
    }

    if let Some((pid, _)) = s.sidebar_v2.project_menu.clone()
        && s.projects.projects.get(&pid).is_none()
    {
        s.sidebar_v2.project_menu = None;
        s.sidebar_v2.changed();
        changed = true;
    }

    if let Some(org_id) = s.sidebar_v2.new_project.selected_org.clone()
        && (!s.cloud_auth.signed_in() || s.projects.projects.project_for_org(&org_id).is_some())
    {
        s.sidebar_v2.new_project.selected_org = None;
        s.sidebar_v2.changed();
        changed = true;
    }

    let moved = s.sidebar_v2.generation != s.sidebar_v2.seen;
    s.sidebar_v2.seen = s.sidebar_v2.generation;
    changed || moved
}

/// `workspace.json` extra key for UX v2 sidebar state.
pub const EXTRA_KEY: &str = "sidebar_v2";

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Saved {
    #[serde(default)]
    collapsed: BTreeSet<ProjectId>,
}

/// Restores collapsed project state from `workspace.json`.
pub fn restore(s: &mut AppState, ws: &wb_core::persist::WorkspaceFile) {
    if let Some(v) = ws
        .extra
        .get(EXTRA_KEY)
        .and_then(|v| serde_json::from_value::<Saved>(v.clone()).ok())
    {
        s.sidebar_v2.collapsed = v.collapsed;
    }
}

/// Saves collapsed project state into `workspace.json`.
pub fn save_to(st: &State, ws: &mut wb_core::persist::WorkspaceFile) {
    let saved = Saved {
        collapsed: st.collapsed.clone(),
    };
    if let Ok(v) = serde_json::to_value(&saved) {
        ws.extra.insert(EXTRA_KEY.to_owned(), v);
    }
}
