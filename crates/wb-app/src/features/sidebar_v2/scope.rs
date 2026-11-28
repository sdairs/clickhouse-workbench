//! Focused-tab scope resolution (`design/07-ux-v2.md` "Model").
//!
//! In UX v2 there is no global "active project" or "active organization" setting: the project
//! and Cloud organization in use are derived from the currently focused tab, falling back to
//! `s.projects.projects.active()` and `s.inventory.active_org()` (or
//! `s.cloud_services.choice.active`).

use std::path::{Path, PathBuf};

use wb_core::TargetId;

use crate::features::{cloud_services, connections, lineage, project_home, query, table};
use crate::state::AppState;

/// Resolves the project folder in scope from the currently focused tab:
/// - `project_home` tab → that tab's project path;
/// - `query` / `table` / `lineage` / `connections` / `service` tab on a Local target → that
///   target's project path;
/// - tab on a Cloud service in org `O` → `s.projects.projects.project_for_org(O)`;
/// - otherwise falls back to `s.projects.projects.active()`.
pub fn focused_project(s: &AppState) -> Option<PathBuf> {
    if let Some(tab_id) = s.shell.tabs.active()
        && let Some(tab) = s.shell.tabs.get(tab_id)
    {
        if tab.kind == project_home::KIND
            && let Some((_, page)) = s.project_home.page_for_tab(tab_id)
        {
            return Some(page.path.clone());
        }
        if let Some(target) = tab_target(s, tab_id, tab.kind)
            && let Some(path) = project_for_target(s, target)
        {
            return Some(path);
        }
    }
    s.projects.projects.active().map(|p| p.path.clone())
}

/// Resolves the ClickHouse Cloud organization in scope from the focused tab:
/// - Cloud target on the focused tab → that target's `org`;
/// - `project_home` tab or Local target on the focused tab → that project's attached
///   `cloud_org_id` (or local `.clickhouse/context.json` pin);
/// - fallback → active project's attached `cloud_org_id`, then `s.inventory.active_org()`, then
///   `s.cloud_services.choice.active`.
#[cfg_attr(not(test), allow(dead_code))]
pub fn focused_cloud_org(s: &AppState) -> Option<String> {
    if let Some(tab_id) = s.shell.tabs.active()
        && let Some(tab) = s.shell.tabs.get(tab_id)
    {
        if tab.kind == project_home::KIND
            && let Some((_, page)) = s.project_home.page_for_tab(tab_id)
            && let Some(org) = org_for_project(s, &page.path)
        {
            return Some(org);
        }
        if let Some(target) = tab_target(s, tab_id, tab.kind) {
            match target {
                TargetId::CloudService { org, .. } | TargetId::CloudPostgres { org, .. } => {
                    return Some(org.clone());
                }
                TargetId::LocalClickHouse { project, .. }
                | TargetId::LocalPostgres { project, .. } => {
                    if let Some(org) = org_for_project(s, project) {
                        return Some(org);
                    }
                }
                TargetId::Remote { .. } => {}
            }
        }
    }

    if let Some(active) = s.projects.projects.active()
        && let Some(org) = org_for_project(s, &active.path)
    {
        return Some(org);
    }

    s.inventory
        .active_org()
        .map(str::to_owned)
        .or_else(|| s.cloud_services.choice.active.clone())
}

fn tab_target<'a>(
    s: &'a AppState,
    tab_id: crate::shell::TabId,
    kind: &str,
) -> Option<&'a TargetId> {
    if kind == query::KIND {
        return s.query.tabs.get(&tab_id).and_then(|t| t.target.as_ref());
    }
    if kind == table::KIND {
        return s.table.pages.get(&tab_id).map(|p| &p.target);
    }
    if kind == lineage::KIND {
        return s.lineage.tabs.get(&tab_id).map(|t| &t.target);
    }
    if kind == connections::KIND {
        return s.connections.tabs.get(&tab_id);
    }
    if kind == cloud_services::page::KIND {
        return s.cloud_services.pages.get(&tab_id).map(|p| &p.target);
    }
    None
}

fn project_for_target(s: &AppState, target: &TargetId) -> Option<PathBuf> {
    match target {
        TargetId::LocalClickHouse { project, .. } | TargetId::LocalPostgres { project, .. } => {
            Some(project.clone())
        }
        TargetId::CloudService { org, .. } | TargetId::CloudPostgres { org, .. } => s
            .projects
            .projects
            .project_for_org(org)
            .map(|p| p.path.clone()),
        TargetId::Remote { .. } => None,
    }
}

#[cfg_attr(not(test), allow(dead_code))]
fn org_for_project(s: &AppState, project_path: &Path) -> Option<String> {
    if let Some(org) = s
        .projects
        .projects
        .by_path(project_path)
        .and_then(|p| p.cloud_org_id.clone())
    {
        return Some(org);
    }
    project_home::pinned_org_id(s, project_path)
}
