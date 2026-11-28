//! Unassigned ClickHouse Cloud organization queries and 1:1 project attachment helpers (D-19).
//!
//! Unassigned organizations are intentionally not rendered in the sidebar so signing in to
//! ClickHouse Cloud adds zero sidebar noise. Instead, the New Project dialog and each project's
//! `Cloud access` section use these helpers to list unassigned orgs and attach/pin one to a
//! project (`clickhousectl cloud use --org-id <org>`).

use std::path::PathBuf;

use wb_chctl::ChctlError;
use wb_chctl::models::cloud_orgs::Org;
use wb_chctl::models::cloud_use::CloudUse;
use wb_core::RefreshKind;
use wb_core::projects::{Project, ProjectId};

use crate::features::cloud_auth::{self, org_pin, status};
use crate::features::cloud_services::orgs;
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::features::{project_home, projects};
use crate::state::AppState;

/// Returns the loaded ClickHouse Cloud organizations not currently attached to any open project,
/// ordered by name/id. Empty while signed out.
pub fn unassigned_orgs(s: &AppState) -> Vec<&Org> {
    if !s.cloud_auth.signed_in() {
        return Vec::new();
    }
    let sorted = orgs::sorted(&s.inventory);
    let ids: Vec<&str> = s
        .projects
        .projects
        .unassigned_org_ids(sorted.iter().map(|o| o.id.as_str()));
    sorted
        .into_iter()
        .filter(|o| ids.contains(&o.id.as_str()))
        .collect()
}

/// Open projects that have no ClickHouse Cloud organization attached yet (eligible targets under
/// D-19's 1:1 invariant).
#[allow(dead_code, reason = "public helper for callers and tests")]
pub fn eligible_projects(s: &AppState) -> Vec<&Project> {
    s.projects
        .projects
        .open_projects()
        .iter()
        .filter(|p| p.cloud_org_id.is_none())
        .collect()
}

/// Attaches `org_id` to open project `project_id`, enforcing D-19's 1:1 invariant via
/// `Projects::attach_cloud_org` and issuing `clickhousectl cloud use --org-id <org_id>` when a
/// backend is available.
pub fn attach_org_to_project(
    s: &mut AppState,
    project_id: &ProjectId,
    org_id: &str,
) -> Result<(), String> {
    s.projects
        .projects
        .attach_cloud_org(project_id, org_id)
        .map_err(|e| e.to_string())?;

    let project_path = s.projects.projects.get(project_id).map(|p| p.path.clone());
    if let (Some(path), Some(b)) = (project_path.as_deref(), status::backend(s)) {
        let inv = org_pin::pin_org_invocation(path, org_id);
        let call = b.run(inv);
        s.sidebar_v2.move_pin_call = Some((project_id.clone(), org_id.to_owned(), call));
        land_move_pin(s);
    }

    if let Some(page) = s.project_home.page_mut(project_id) {
        page.pinned_org_cache = Some(Some(org_id.to_owned()));
        s.project_home.changed();
    }

    // Expand the project and trigger D-18 lazy Cloud fetch for the newly attached org.
    s.sidebar_v2.collapsed.remove(project_id);
    s.inventory.set_expanded(org_id, true);
    s.inventory
        .scheduler
        .refresh_now(&RefreshKind::CloudServices {
            org: org_id.to_owned(),
        });
    s.inventory
        .scheduler
        .refresh_now(&RefreshKind::CloudPostgres {
            org: org_id.to_owned(),
        });

    s.sidebar_v2.changed();
    crate::persist::save_workspace(s);
    Ok(())
}

/// Creates a new managed project named after `org_id`'s display name and attaches `org_id` to it.
#[allow(dead_code, reason = "public helper for callers and tests")]
pub fn create_project_for_org(s: &mut AppState, org_id: &str) -> Result<PathBuf, String> {
    if let Some(existing) = s.projects.projects.project_for_org(org_id) {
        return Err(format!(
            "organization {org_id} is already attached to project {}",
            existing.name
        ));
    }

    let raw_name = project_home::org_display_name(s, org_id);
    let name = unique_managed_name(s, &sanitize_project_name(&raw_name));
    let path = projects::create_managed_project(s, &name)?;
    let Some(pid) = s.projects.projects.by_path(&path).map(|p| p.id.clone()) else {
        return Err("created project is not open".to_owned());
    };
    attach_org_to_project(s, &pid, org_id)?;
    Ok(path)
}

/// Lands an in-flight `clickhousectl cloud use --org-id` call started by [`attach_org_to_project`].
pub fn land_move_pin(s: &mut AppState) -> bool {
    let Some((_, _, call)) = s.sidebar_v2.move_pin_call.as_mut() else {
        return false;
    };
    let Some(result) = call.take() else {
        return false;
    };
    let Some((pid, org_id, _)) = s.sidebar_v2.move_pin_call.take() else {
        return false;
    };
    match result {
        Ok(out) => {
            let parsed = wb_chctl::decode::<CloudUse>(&out.stdout).ok();
            let resolved = parsed.and_then(|u| u.org.map(|o| o.id)).unwrap_or(org_id);
            let org_name = project_home::org_display_name(s, &resolved);
            let proj_name = s
                .projects
                .projects
                .get(&pid)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| pid.to_string());
            s.toasts.push(ToastSpec {
                key: format!("sidebar-v2-move-{pid}"),
                title: format!("Attached {org_name} to {proj_name}"),
                body: None,
                kind: ToastKind::Success,
                action: None,
            });
        }
        Err(ChctlError::AuthRequired { message, .. }) => {
            cloud_auth::on_auth_required(s, true, message);
        }
        Err(e) => {
            s.toasts.push(ToastSpec {
                key: format!("sidebar-v2-move-err-{pid}"),
                title: "Couldn't pin organization in .clickhouse/context.json".to_owned(),
                body: Some(e.to_string()),
                kind: ToastKind::Failure,
                action: None,
            });
        }
    }
    s.sidebar_v2.changed();
    true
}

/// Converts a display name (such as a Cloud org name) into a clean folder-safe project slug.
pub fn sanitize_project_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() || lower == '_' || lower == '-' {
            out.push(lower);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_owned();
    if trimmed.is_empty() || trimmed == "." || trimmed.contains("..") {
        "cloud-project".to_owned()
    } else {
        trimmed
    }
}

#[allow(dead_code, reason = "used by create_project_for_org")]
fn unique_managed_name(s: &AppState, base: &str) -> String {
    let root = projects::managed_projects_root(s);
    let taken = |candidate: &str| {
        let path = root.join(candidate);
        s.projects.projects.by_path(&path).is_some()
            || s.projects
                .projects
                .open_projects()
                .iter()
                .any(|p| p.name == candidate)
    };
    if !taken(base) {
        return base.to_owned();
    }
    for n in 2..=100 {
        let candidate = format!("{base}-{n}");
        if !taken(&candidate) {
            return candidate;
        }
    }
    format!("{base}-new")
}
