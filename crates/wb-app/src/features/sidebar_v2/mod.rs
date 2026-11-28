//! `sidebar_v2`: UX v2 Projects Sidebar, Unassigned Organizations, Bottom Account Row &
//! Focused-Tab Scope (`design/07-ux-v2.md`).
//!
//! - [`FEATURE`] (`id: "sidebar_v2"`, `SidebarSpec { order: 50 }`) renders the collapsible
//!   `"Projects"` section ([`projects_section`]) followed by `"Unassigned organizations"`
//!   ([`unassigned`]), and mounts the New Managed Project dialog and Move-to-project menu
//!   overlays.
//! - [`account::FEATURE`] (`id: "sidebar_v2_account"`, `SidebarSpec { order: 900 }`) renders the
//!   bottom `"Account"` section.
//! - [`scope`] resolves [`focused_project`] and [`focused_cloud_org`] from the focused tab.
//!
//! Keys: `sidebar-v2/projects` (`…/add`, `…/empty`, `…/all`), `sidebar-v2/project/<id>`
//! (`…/toggle`, `…/access`, `…/local`, `…/local/empty`, `…/cloud`, `…/cloud/loading`,
//! `…/cloud/empty`), `sidebar-v2/local/<target key>`, `sidebar-v2/cloud/<target key>`,
//! `sidebar-v2/new-project/{name,error,link-folder,cancel,create}`, `sidebar-v2/unassigned`
//! (`…/<org>`, `…/<org>/move`), `sidebar-v2/move-menu` (`…/error`, `…/project/<id>`,
//! `…/new-project`), `sidebar-v2/account` (`…/sign-in`, `…/create-account`, `…/identity`,
//! `…/console`, `…/sign-out`).

pub mod account;
pub mod projects_section;
pub mod scope;
#[cfg(test)]
mod tests;
pub mod unassigned;

use std::collections::BTreeSet;

use rune::{Cx, TextEdit, Tx};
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

/// `projects.new-managed`: opens the New Managed Project dialog.
pub static NEW_MANAGED_PROJECT: Action = Action {
    id: "projects.new-managed",
    title: "New managed project",
    section: "Projects",
    keywords: &["project", "new", "managed", "create", "folder"],
    run: |s, _| projects_section::open_new_project_dialog(s),
    ..Action::BASE
};

/// Modal dialog state for creating a new Workbench-managed project (`<WB_HOME>/projects/<name>`).
#[derive(Default)]
pub struct NewProjectDialog {
    pub open: bool,
    pub name_edit: TextEdit,
    pub error: Option<String>,
}

/// `AppState::sidebar_v2`.
#[derive(Default)]
pub struct State {
    /// Collapsed project ids in the UX v2 Projects sidebar.
    pub collapsed: BTreeSet<ProjectId>,
    /// Unassigned Cloud organization id whose `"Move to project"` menu is open.
    pub move_org: Option<String>,
    /// Inline error shown in the `"Move to project"` menu.
    pub move_error: Option<String>,
    /// New managed project dialog state.
    pub new_project: NewProjectDialog,
    /// Optional Focus mode filter narrowing the sidebar to a single project.
    pub focused_project_filter: Option<ProjectId>,
    /// In-flight `clickhousectl cloud use --org-id <org>` call triggered by `"Move to project"`.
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
    let mut out = vec![projects_section::section(s, vcx)];
    if let Some(unassigned_sec) = unassigned::section(s, vcx) {
        out.push(unassigned_sec);
    }
    out
}

fn overlays(s: &AppState, _cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    projects_section::new_project_overlay(s, vcx);
    unassigned::move_menu_overlay(s, vcx);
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

    if let Some(org_id) = s.sidebar_v2.move_org.clone()
        && (!s.cloud_auth.signed_in() || s.projects.projects.project_for_org(&org_id).is_some())
    {
        s.sidebar_v2.move_org = None;
        s.sidebar_v2.move_error = None;
        s.sidebar_v2.changed();
        changed = true;
    }

    let moved = s.sidebar_v2.generation != s.sidebar_v2.seen;
    s.sidebar_v2.seen = s.sidebar_v2.generation;
    changed || moved
}
