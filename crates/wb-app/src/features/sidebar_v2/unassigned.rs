//! Unassigned ClickHouse Cloud organizations section (`design/07-ux-v2.md` "Sidebar", "Model").
//!
//! Shown only when signed in to ClickHouse Cloud and at least one loaded organization is not
//! attached to any open project (via `Projects::unassigned_org_ids`). Each row exposes a
//! `"Move to project"` button (`sidebar-v2/unassigned/<org>/move`) opening a menu to attach the
//! org to an existing project without an org yet (enforcing D-19's 1:1 invariant and pinning via
//! `cloud_auth::org_pin::pin_org_invocation`) or create a new managed project for it.

use std::path::PathBuf;
use std::time::Duration;

use rune::{El, Tx, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Placement, SidebarRow, SidebarSection, popover,
};
use wb_chctl::ChctlError;
use wb_chctl::models::cloud_orgs::Org;
use wb_chctl::models::cloud_use::CloudUse;
use wb_core::RefreshKind;
use wb_core::projects::{Project, ProjectId};

use crate::feature::ViewCtx;
use crate::features::cloud_auth::{self, org_pin, status};
use crate::features::cloud_services::{orgs, rows as cloud_rows};
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::features::{project_home, projects};
use crate::shell;
use crate::state::AppState;

/// Element key for the Unassigned organizations section.
pub const SECTION_KEY: &str = "sidebar-v2/unassigned";
/// Element key for the Move-to-project popover menu.
pub const MOVE_MENU_KEY: &str = "sidebar-v2/move-menu";

/// Element key for an unassigned organization row.
pub fn org_row_key(org_id: &str) -> String {
    format!("{SECTION_KEY}/{}", cloud_rows::org_key(org_id))
}

/// Element key for an unassigned organization's `"Move to project"` button.
pub fn move_button_key(org_id: &str) -> String {
    format!("{}/move", org_row_key(org_id))
}

/// Element key for an existing-project option inside the Move-to-project menu.
pub fn move_project_item_key(project_id: &ProjectId) -> String {
    format!("{MOVE_MENU_KEY}/project/{project_id}")
}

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

/// Open projects that have no ClickHouse Cloud organization attached yet (eligible Move targets
/// under D-19's 1:1 invariant).
pub fn eligible_projects(s: &AppState) -> Vec<&Project> {
    s.projects
        .projects
        .open_projects()
        .iter()
        .filter(|p| p.cloud_org_id.is_none())
        .collect()
}

/// Builds the `"Unassigned organizations"` section, or `None` when signed out or empty.
pub fn section(s: &AppState, vcx: &mut ViewCtx<'_>) -> Option<SidebarSection> {
    let list = unassigned_orgs(s);
    if list.is_empty() {
        return None;
    }
    let th = vcx.th;
    let k = th.kit;
    let mut sec = SidebarSection::new("Unassigned organizations")
        .key(SECTION_KEY)
        .count(list.len());

    for org in list {
        let name = if org.name.is_empty() {
            org.id.clone()
        } else {
            org.name.clone()
        };
        let oid_move = org.id.clone();
        let oid_select = org.id.clone();
        let move_btn = Button::new("Move to project")
            .variant(ButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                toggle_move_menu(s, &oid_move);
                tx.wake_after(Duration::ZERO);
            })
            .build(k)
            .key(move_button_key(&org.id));

        let row_el = SidebarRow::new(name.clone())
            .trailing(move_btn)
            .on_select(move |s: &mut AppState, tx: &mut Tx| {
                // Unassigned orgs can be browsed read-only (07-ux-v2.md).
                let on = !s.inventory.is_expanded(&oid_select);
                s.inventory.set_expanded(&oid_select, on);
                tx.wake_after(Duration::ZERO);
            })
            .build(k);

        sec = sec.row(
            shell::sidebar_row(th, row_el, false)
                .key(org_row_key(&org.id))
                .help(format!(
                    "{name} ({}) — unassigned; move to a project to add an API key",
                    org.id
                )),
        );
    }

    Some(sec)
}

/// Opens or closes the `"Move to project"` menu for `org_id`.
pub fn toggle_move_menu(s: &mut AppState, org_id: &str) {
    if s.sidebar_v2.move_org.as_deref() == Some(org_id) {
        s.sidebar_v2.move_org = None;
    } else {
        s.sidebar_v2.move_org = Some(org_id.to_owned());
    }
    s.sidebar_v2.move_error = None;
    s.sidebar_v2.changed();
}

/// Closes the `"Move to project"` menu.
pub fn close_move_menu(s: &mut AppState) {
    s.sidebar_v2.move_org = None;
    s.sidebar_v2.move_error = None;
    s.sidebar_v2.changed();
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
        .map_err(|e| {
            let msg = e.to_string();
            s.sidebar_v2.move_error = Some(msg.clone());
            s.sidebar_v2.changed();
            msg
        })?;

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

    s.sidebar_v2.move_org = None;
    s.sidebar_v2.move_error = None;
    s.sidebar_v2.changed();
    crate::persist::save_workspace(s);
    Ok(())
}

/// Creates a new managed project named after `org_id`'s display name and attaches `org_id` to it.
pub fn create_project_for_org(s: &mut AppState, org_id: &str) -> Result<PathBuf, String> {
    if let Some(existing) = s.projects.projects.project_for_org(org_id) {
        let msg = format!(
            "organization {org_id} is already attached to project {}",
            existing.name
        );
        s.sidebar_v2.move_error = Some(msg.clone());
        s.sidebar_v2.changed();
        return Err(msg);
    }

    let raw_name = project_home::org_display_name(s, org_id);
    let name = unique_managed_name(s, &sanitize_project_name(&raw_name));
    let path = projects::create_managed_project(s, &name).inspect_err(|err| {
        s.sidebar_v2.move_error = Some(err.clone());
        s.sidebar_v2.changed();
    })?;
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
                title: format!("Moved {org_name} to {proj_name}"),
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

/// Renders the `"Move to project"` popover overlay when `s.sidebar_v2.move_org` is `Some`.
pub fn move_menu_overlay(s: &AppState, vcx: &mut ViewCtx<'_>) {
    let Some(org_id) = s.sidebar_v2.move_org.clone() else {
        return;
    };
    let k = vcx.th.kit;
    let org_name = project_home::org_display_name(s, &org_id);
    let mut rows = col().items_stretch();

    rows = rows.child(
        row().h(26.0).px(8.0).center_y().child(
            text(format!("Move {org_name} to project"))
                .font(k.ty.small_medium)
                .color(k.c.text_faint)
                .truncate(),
        ),
    );

    if let Some(err) = &s.sidebar_v2.move_error {
        rows = rows.child(
            text(err.clone())
                .key(format!("{MOVE_MENU_KEY}/error"))
                .role("alert")
                .font(k.ty.small)
                .color(k.c.danger.fg)
                .wrap()
                .px(8.0)
                .py(4.0),
        );
    }

    let eligible = eligible_projects(s);
    if eligible.is_empty() {
        rows = rows.child(
            text("No open projects without a Cloud organization.")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .wrap()
                .px(8.0)
                .py(6.0),
        );
    } else {
        for p in eligible {
            let pid = p.id.clone();
            let oid = org_id.clone();
            rows = rows.child(
                menu_item(k, move_project_item_key(&p.id), &p.name).on_press_tx(
                    move |s: &mut AppState, tx: &mut Tx| {
                        let _ = attach_org_to_project(s, &pid, &oid);
                        tx.wake_after(Duration::ZERO);
                    },
                ),
            );
        }
    }

    rows = rows.child(el().h(1.0).w_full().my(4.0).fill(k.c.border_muted));

    let oid_new = org_id.clone();
    rows = rows.child(
        menu_item(
            k,
            format!("{MOVE_MENU_KEY}/new-project"),
            &format!("New project for {org_name}"),
        )
        .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
            let _ = create_project_for_org(s, &oid_new);
            tx.wake_after(Duration::ZERO);
        }),
    );

    vcx.layer.push(rune_kit::scrim(
        format!("{MOVE_MENU_KEY}-scrim"),
        close_move_menu,
    ));

    let surface = popover::raised(
        k,
        col()
            .key(MOVE_MENU_KEY)
            .role("menu")
            .label("Move organization to project")
            .focus_group()
            .w(260.0)
            .padding(4.0)
            .items_stretch()
            .child(rows)
            .modal(true, close_move_menu),
        k.radius.md,
    );
    vcx.layer.push(popover::anchored(
        k,
        surface,
        &move_button_key(&org_id),
        Placement::BottomEnd,
        4.0,
    ));
}

fn menu_item(k: &rune_kit::Kit, key: String, label: &str) -> El {
    row()
        .key(key)
        .role("menuitem")
        .label(label.to_owned())
        .focusable(true)
        .h(28.0)
        .px(8.0)
        .radius(4.0)
        .center_y()
        .focus_highlight(k.c.hover)
        .hover(k.c.hover)
        .child(
            text(label.to_owned())
                .font(k.ty.ui_compact)
                .color(k.c.text_base)
                .truncate()
                .shrink()
                .a11y_hidden(),
        )
}

fn sanitize_project_name(raw: &str) -> String {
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
