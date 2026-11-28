//! Collapsible Projects sidebar section (`SidebarSpec { order: 50 }`), project context menu, and
//! New / Open Project dialog (`design/07-ux-v2.md` "Sidebar").
//!
//! Each open project renders as a collapsible row (`sidebar-v2/project/<id>`):
//! - Clicking the project row opens its Project Home tab (`project_home::open`) and activates it.
//! - Right-clicking opens the project context menu (`sidebar-v2/project-menu`: Open project,
//!   Cloud access / Connect Cloud organization, Start local ClickHouse / Postgres, Initialize
//!   project, Close project).
//! - Projects with an attached Cloud org or saved API key show a right-side Cloud access icon
//!   (`sidebar-v2/project/<id>/access`: lock for read-only, key for read/write); clicking it
//!   opens Cloud access (`project_home::open_section(..., Section::CloudAccess)`). Local-only
//!   projects stay uncluttered.
//! - Expanding a project lists only what exists: local servers without a redundant `"Local"`
//!   sub-header when there is no Cloud org, Cloud services without `"No local servers"` clutter
//!   when there are no local servers, both sub-headers when both are present, or a single quiet
//!   `"No servers yet"` row when empty. Expanding triggers D-18 lazy Cloud fetching.
//! - Service/server rows show ONLY state dot, name, and a confirmed `prod` tag; version, size
//!   and other details live in the hover tooltip (`.help(...)`). Right-clicking opens the
//!   target's lifecycle context menu.

use std::path::PathBuf;
use std::time::Duration;

use rune::{El, Icon, PointerPress, TextEdit, Tx, col, el, icon, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Dialog, IconButton, IconButtonVariant, MenuItem,
    SidebarRow, SidebarSection, TextInput,
};
use wb_core::projects::{Project, ProjectCloudAccess, ProjectId, RecentProject, abbreviate_home};
use wb_core::{
    Engine, EnvTag, Location, Protocol, RefreshKind, Scope, ScopeHealth, Target, TargetId,
};

use super::scope::focused_project;
use super::unassigned;
use crate::feature::{Selection, ViewCtx};
use crate::features::cloud_auth;
use crate::features::cloud_postgres::{page as pg_page, rows as pg_rows, status as pg_status};
use crate::features::cloud_services::{
    inspector as cloud_inspector, overview as cloud_overview, page as cloud_page,
    rows as cloud_rows, sidebar as cloud_sidebar,
};
use crate::features::env_tags::badge;
use crate::features::local_postgres::rows as local_pg_rows;
use crate::features::local_servers::rows as local_rows;
use crate::features::project_home::{self, Section};
use crate::features::{cloud_lifecycle, local_lifecycle, local_postgres, local_servers, projects};
use crate::shell;
use crate::state::AppState;
use crate::theme::{self, StatusHue};
use crate::widgets::modal::Modal as _;

/// `+` glyph for the Projects section header action.
static PLUS: Icon = Icon {
    name: "wb-sidebar-v2-plus",
    view: 16.0,
    body: r#"<path d="M8 3.5V12.5M3.5 8H12.5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" fill="none"/>"#,
};

/// Key glyph for Cloud read/write access on project rows.
static KEY_ICON: Icon = Icon {
    name: "wb-sidebar-v2-key",
    view: 16.0,
    body: r#"<circle cx="5.5" cy="8" r="2.75" stroke="currentColor" stroke-width="1.4" fill="none"/><path d="M8.25 8H14M12 8V10.5M14 8V10" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" fill="none"/>"#,
};

/// Element key for the Projects section.
pub const SECTION_KEY: &str = "sidebar-v2/projects";
/// Element key for the `+` header action.
pub const ADD_KEY: &str = "sidebar-v2/projects/add";
/// Element key for the project row context menu.
pub const PROJECT_MENU_KEY: &str = "sidebar-v2/project-menu";

/// Element key for a project row.
pub fn project_row_key(id: &ProjectId) -> String {
    format!("sidebar-v2/project/{id}")
}

/// Element key for a project's Cloud access badge/icon.
pub fn project_access_key(id: &ProjectId) -> String {
    format!("sidebar-v2/project/{id}/access")
}

/// Element key for a project's disclosure toggle.
pub fn project_toggle_key(id: &ProjectId) -> String {
    format!("sidebar-v2/project/{id}/toggle")
}

/// Element key for a local server row inside the UX v2 sidebar.
pub fn local_row_key(id: &TargetId) -> String {
    format!("sidebar-v2/local/{}", id.key())
}

/// Element key for a Cloud service row inside the UX v2 sidebar.
pub fn cloud_row_key(id: &TargetId) -> String {
    format!("sidebar-v2/cloud/{}", id.key())
}

/// Opens the New / Open Project dialog (and refreshes missing recent-folder flags).
pub fn open_new_project_dialog(s: &mut AppState) {
    s.projects.projects.refresh_missing();
    s.sidebar_v2.new_project.open = true;
    s.sidebar_v2.new_project.name_edit = TextEdit::new("");
    s.sidebar_v2.new_project.selected_org = None;
    s.sidebar_v2.new_project.auto_filled_name = None;
    s.sidebar_v2.new_project.error = None;
    s.sidebar_v2.changed();
}

/// Closes the New / Open Project dialog without creating a project.
pub fn close_new_project_dialog(s: &mut AppState) {
    s.sidebar_v2.new_project.open = false;
    s.sidebar_v2.new_project.selected_org = None;
    s.sidebar_v2.new_project.auto_filled_name = None;
    s.sidebar_v2.new_project.error = None;
    s.sidebar_v2.changed();
}

/// Selects (or clears) the optional ClickHouse Cloud organization inside the New Project dialog.
pub fn select_new_project_org(s: &mut AppState, org_id: Option<String>) {
    let prev_auto = s.sidebar_v2.new_project.auto_filled_name.clone();
    let current = s.sidebar_v2.new_project.name_edit.text.trim().to_owned();
    let can_autofill = current.is_empty() || prev_auto.as_deref() == Some(current.as_str());

    if let Some(ref oid) = org_id {
        if can_autofill {
            let org_name = project_home::org_display_name(s, oid);
            let slug = unassigned::sanitize_project_name(&org_name);
            s.sidebar_v2.new_project.name_edit = TextEdit::new(slug.clone());
            s.sidebar_v2.new_project.auto_filled_name = Some(slug);
        }
    } else if prev_auto.as_deref() == Some(current.as_str()) {
        s.sidebar_v2.new_project.name_edit = TextEdit::new("");
        s.sidebar_v2.new_project.auto_filled_name = None;
    }

    s.sidebar_v2.new_project.selected_org = org_id;
    s.sidebar_v2.new_project.error = None;
    s.sidebar_v2.changed();
}

/// Validates the dialog's name, creates a managed project under `<WB_HOME>/projects/<name>`,
/// and attaches the selected ClickHouse Cloud organization if one was chosen.
pub fn submit_new_project_dialog(s: &mut AppState) -> Result<PathBuf, String> {
    let raw = s.sidebar_v2.new_project.name_edit.text.trim().to_owned();
    if raw.is_empty() {
        let msg = "Enter a project name.".to_owned();
        s.sidebar_v2.new_project.error = Some(msg.clone());
        s.sidebar_v2.changed();
        return Err(msg);
    }
    let selected_org = s.sidebar_v2.new_project.selected_org.clone();
    match projects::create_managed_project(s, &raw) {
        Ok(path) => {
            if let Some(org_id) = selected_org
                && let Some(pid) = s.projects.projects.by_path(&path).map(|p| p.id.clone())
                && let Err(err) = unassigned::attach_org_to_project(s, &pid, &org_id)
            {
                s.sidebar_v2.new_project.error = Some(err.clone());
                s.sidebar_v2.changed();
                return Err(err);
            }
            s.sidebar_v2.new_project.open = false;
            s.sidebar_v2.new_project.name_edit = TextEdit::new("");
            s.sidebar_v2.new_project.selected_org = None;
            s.sidebar_v2.new_project.auto_filled_name = None;
            s.sidebar_v2.new_project.error = None;
            s.sidebar_v2.changed();
            Ok(path)
        }
        Err(err) => {
            s.sidebar_v2.new_project.error = Some(err.clone());
            s.sidebar_v2.changed();
            Err(err)
        }
    }
}

/// Toggles collapsed/expanded state for project `id`. Expanding a project with an attached
/// Cloud organization triggers D-18 lazy Cloud fetching; collapsing stops polling it.
pub fn toggle_project_collapsed(s: &mut AppState, id: &ProjectId) {
    let now_collapsed = if s.sidebar_v2.collapsed.contains(id) {
        s.sidebar_v2.collapsed.remove(id);
        false
    } else {
        s.sidebar_v2.collapsed.insert(id.clone());
        true
    };
    if let Some(org_id) = s
        .projects
        .projects
        .get(id)
        .and_then(|p| p.cloud_org_id.clone())
    {
        s.inventory.set_expanded(&org_id, !now_collapsed);
        if !now_collapsed && !s.inventory.is_loaded(&org_id) {
            s.inventory
                .scheduler
                .refresh_now(&RefreshKind::CloudServices {
                    org: org_id.clone(),
                });
            s.inventory
                .scheduler
                .refresh_now(&RefreshKind::CloudPostgres { org: org_id });
        }
    }
    s.sidebar_v2.changed();
    crate::persist::save_workspace(s);
}

/// Builds the `"Projects"` sidebar section.
pub fn section(s: &AppState, vcx: &mut ViewCtx<'_>) -> SidebarSection {
    let th = vcx.th;
    let k = th.kit;
    let add = IconButton::new(&PLUS)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("New project")
        .help("Create a managed project, attach a Cloud org, or open an existing folder")
        .on_press(open_new_project_dialog)
        .build(k)
        .key(ADD_KEY);

    let all_projects = s.projects.projects.open_projects();
    let focused_path = focused_project(s);

    let mut sec = SidebarSection::new("Projects").key(SECTION_KEY).action(add);
    if !all_projects.is_empty() {
        sec = sec.count(all_projects.len());
    }

    if all_projects.is_empty() {
        let empty = SidebarRow::new("New or open a project…")
            .on_select(|s: &mut AppState, _: &mut Tx| open_new_project_dialog(s))
            .build(k);
        return sec.row(
            shell::sidebar_row(th, empty, false)
                .key("sidebar-v2/projects/empty")
                .help("Create a managed project or link an existing folder"),
        );
    }

    let filter = s.sidebar_v2.focused_project_filter.as_ref();
    if filter.is_some() {
        let back = SidebarRow::new("← All projects")
            .on_select(|s: &mut AppState, _: &mut Tx| {
                s.sidebar_v2.focused_project_filter = None;
                s.sidebar_v2.changed();
            })
            .build(k);
        sec = sec.row(shell::sidebar_row(th, back, false).key("sidebar-v2/projects/all"));
    }

    for p in all_projects {
        if let Some(wanted) = filter
            && &p.id != wanted
        {
            continue;
        }
        let is_focused = focused_path.as_deref() == Some(p.path.as_path());
        let expanded = !s.sidebar_v2.is_collapsed(&p.id);
        sec = sec.row(project_row(s, p, expanded, is_focused, vcx));
        if expanded {
            sec = append_project_children(s, sec, p, vcx);
        }
    }

    sec
}

fn project_row(
    s: &AppState,
    p: &Project,
    expanded: bool,
    is_focused: bool,
    vcx: &ViewCtx<'_>,
) -> El {
    let th = vcx.th;
    let k = th.kit;
    let key = project_row_key(&p.id);
    let glyph = if expanded {
        k.glyph.triangle_down
    } else {
        k.glyph.triangle_right
    };
    let toggle_id = p.id.clone();
    let toggle = IconButton::new(glyph)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label(if expanded {
            format!("Collapse {}", p.name)
        } else {
            format!("Expand {}", p.name)
        })
        .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
            toggle_project_collapsed(s, &toggle_id);
            tx.wake_after(Duration::ZERO);
        })
        .build(k)
        .key(project_toggle_key(&p.id));

    let access = s
        .projects
        .projects
        .cloud_access(&p.id, s.cloud_auth.signed_in());

    let open_path = p.path.clone();
    let open_pid = p.id.clone();
    let is_project_tab = s
        .shell
        .tabs
        .active()
        .and_then(|tid| s.project_home.page_for_tab(tid))
        .is_some_and(|(_, page)| page.path == p.path);
    let mut r = SidebarRow::new(p.name.clone())
        .avatar(toggle)
        .selected(is_project_tab)
        .on_select(move |s: &mut AppState, tx: &mut Tx| {
            projects::activate(s, &open_pid);
            project_home::open(s, &open_path);
            tx.wake_after(Duration::ZERO);
        });
    if p.cloud_org_id.is_some() || p.has_api_key {
        r = r.trailing(access_badge(p, access, vcx));
    }
    if is_focused || is_project_tab {
        r = r.title_style(k.ty.ui_medium);
    }

    let menu_pid = p.id.clone();
    let state_word = if expanded { "expanded" } else { "collapsed" };
    shell::sidebar_row(th, r.build(k), is_project_tab)
        .key(key)
        .description(format!("{}, {}", access.label(), state_word))
        .help(format!("{} · {}", p.display, access.label()))
        .on_secondary_press(move |s: &mut AppState, press: PointerPress, tx: &mut Tx| {
            s.sidebar_v2.project_menu = Some((menu_pid.clone(), press));
            s.sidebar_v2.changed();
            tx.wake_after(Duration::ZERO);
        })
}

fn access_badge(p: &Project, access: ProjectCloudAccess, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let key = project_access_key(&p.id);
    let path = p.path.clone();
    let help = format!("{} — open Cloud access", access.label());

    let inner = match access {
        ProjectCloudAccess::CloudReadWrite => {
            icon(&KEY_ICON, 12.0).color(k.c.success.fg).a11y_hidden()
        }
        ProjectCloudAccess::CloudReadOnly | ProjectCloudAccess::LocalOnly => {
            icon(k.glyph.lock, 12.0).color(k.c.text_muted).a11y_hidden()
        }
    };

    row()
        .key(key)
        .role("button")
        .label(access.label())
        .help(help)
        .focusable(true)
        .size(20.0, 20.0)
        .radius(4.0)
        .center()
        .hover(k.c.hover)
        .child(inner)
        .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
            project_home::open_section(s, &path, Section::CloudAccess);
            tx.wake_after(Duration::ZERO);
        })
}

fn group_heading(vcx: &ViewCtx<'_>, key: String, title: String) -> El {
    let k = vcx.th.kit;
    row()
        .key(key)
        .role("heading")
        .label(title.clone())
        .w_full()
        .h(20.0)
        .pl(28.0)
        .pr(8.0)
        .center_y()
        .child(
            text(title)
                .font(k.ty.text_xsmall_medium)
                .color(k.c.text_faint)
                .truncate()
                .a11y_hidden(),
        )
}

fn append_project_children(
    s: &AppState,
    mut sec: SidebarSection,
    p: &Project,
    vcx: &mut ViewCtx<'_>,
) -> SidebarSection {
    let locals = local_rows::ordered(s.inventory.store.iter(), &p.path);
    let pending = local_rows::pending_starts(s, &p.path);
    let local_health = s
        .inventory
        .store
        .health(&local_servers::sections::scope(&p.path));
    let local_stale = matches!(local_health, ScopeHealth::Stale { .. });
    let cloud_org = p.cloud_org_id.as_deref();

    if locals.is_empty() && pending.is_empty() && !local_stale && cloud_org.is_none() {
        let open_path = p.path.clone();
        let open_pid = p.id.clone();
        let empty = SidebarRow::new("No servers yet")
            .depth(1)
            .on_select(move |s: &mut AppState, tx: &mut Tx| {
                projects::activate(s, &open_pid);
                project_home::open(s, &open_path);
                tx.wake_after(Duration::ZERO);
            })
            .build(vcx.th.kit);
        return sec.row(
            shell::sidebar_row(vcx.th, empty, false)
                .key(format!("sidebar-v2/project/{}/empty", p.id))
                .help("Open project to start a local server or connect a Cloud organization")
                .opacity(0.65),
        );
    }

    // Local servers: omit the "Local" sub-heading when there is no attached Cloud org.
    if !locals.is_empty() || !pending.is_empty() || local_stale {
        let depth = if cloud_org.is_some() {
            sec = sec.row(group_heading(
                vcx,
                format!("sidebar-v2/project/{}/local", p.id),
                "Local".to_owned(),
            ));
            2
        } else {
            1
        };
        for t in locals {
            sec = sec.row(local_server_row(s, t, depth, local_stale, vcx));
        }
        for (id, ov) in &pending {
            sec = sec.row(pending_local_row(id, ov, depth, vcx));
        }
        if let ScopeHealth::Stale { since, code } = &local_health {
            sec = sec.row(local_stale_row(s, p, *since, code, depth, vcx));
        }
    }

    // Cloud group (only when this project has an attached Cloud org)
    if let Some(org_id) = cloud_org {
        let org_name = project_home::org_display_name(s, org_id);
        let heading = if org_name == org_id {
            "Cloud".to_owned()
        } else {
            format!("Cloud · {org_name}")
        };
        sec = sec.row(group_heading(
            vcx,
            format!("sidebar-v2/project/{}/cloud", p.id),
            heading,
        ));
        sec = append_cloud_rows(s, sec, p, org_id, vcx);
    }

    sec
}

fn append_cloud_rows(
    s: &AppState,
    mut sec: SidebarSection,
    p: &Project,
    org_id: &str,
    vcx: &mut ViewCtx<'_>,
) -> SidebarSection {
    let ch_services = cloud_rows::ordered(s.inventory.store.iter(), org_id);
    let pg_services = pg_rows::ordered(
        s.inventory.store.iter(),
        org_id,
        &s.cloud_postgres.replica_of,
    );
    let health = s
        .inventory
        .store
        .health(&Scope::CloudOrg(org_id.to_owned()));

    let lane = wb_core::Lane {
        kind: RefreshKind::CloudServices {
            org: org_id.to_owned(),
        },
        engine: None,
    };
    let loaded = s.inventory.is_loaded(org_id) || s.inventory.scheduler.completed_once(&lane);

    if ch_services.is_empty() && pg_services.is_empty() {
        if !loaded && s.cloud_auth.signed_in() {
            let loading = SidebarRow::new("Loading…")
                .avatar(theme::status_dot(vcx.th.t, StatusHue::Unknown, false))
                .depth(2)
                .build(vcx.th.kit);
            sec = sec.row(
                shell::sidebar_row(vcx.th, loading, false)
                    .key(format!("sidebar-v2/project/{}/cloud/loading", p.id))
                    .opacity(0.75),
            );
        } else if !matches!(
            health,
            ScopeHealth::Stale { .. } | ScopeHealth::AuthRequired
        ) {
            let empty = SidebarRow::new("No services").depth(2).build(vcx.th.kit);
            sec = sec.row(
                shell::sidebar_row(vcx.th, empty, false)
                    .key(format!("sidebar-v2/project/{}/cloud/empty", p.id))
                    .opacity(0.65),
            );
        }
    } else {
        for (sub_depth, t) in ch_services {
            sec = sec.row(cloud_service_row(s, t, 2 + sub_depth, vcx));
        }
        for (place, t) in pg_services {
            let depth = if place == pg_rows::Place::Linked {
                3
            } else {
                2
            };
            sec = sec.row(cloud_service_row(s, t, depth, vcx));
        }
    }

    if let ScopeHealth::Stale { since, code } = &health {
        sec = sec.row(cloud_stale_row(s, p, org_id, *since, code, vcx));
    }

    sec
}

fn cloud_stale_row(
    s: &AppState,
    p: &Project,
    org_id: &str,
    since: f64,
    code: &str,
    vcx: &ViewCtx<'_>,
) -> El {
    let th = vcx.th;
    let k = th.kit;
    let id = cloud_sidebar::stale_id(org_id);
    let is_sel = matches!(
        &s.shell.selection,
        Selection::Item { feature, id: i }
            if *feature == crate::features::cloud_services::FEATURE_ID && i == &id
    );
    let age = cloud_overview::age(s.cloud_services.now - since);
    let retry_org = org_id.to_owned();
    let retry = Button::new("Retry")
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
            s.inventory
                .scheduler
                .refresh_now(&RefreshKind::CloudServices {
                    org: retry_org.clone(),
                });
            tx.wake_after(Duration::ZERO);
        })
        .build(k)
        .key(format!("sidebar-v2/project/{}/cloud/stale/retry", p.id));
    let command = cloud_inspector::list_command(org_id);
    let copy = IconButton::new(k.glyph.copy)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("Copy command")
        .help("Copy command")
        .on_press_tx(move |_: &mut AppState, tx: &mut Tx| tx.copy(command.clone()))
        .build(k)
        .key(format!("sidebar-v2/project/{}/cloud/stale/copy", p.id));
    let label = format!("Couldn't refresh · {age}");
    let r = shell::refresh_failed_row(th, &age)
        .depth(2)
        .trailing(row().gap(2.0).center_y().child(retry).child(copy))
        .selected(is_sel)
        .on_select(move |s: &mut AppState, _: &mut Tx| {
            s.shell.selection = Selection::Item {
                feature: crate::features::cloud_services::FEATURE_ID,
                id: id.clone(),
            };
        })
        .build(k);
    shell::sidebar_row(th, r, is_sel)
        .key(format!("sidebar-v2/project/{}/cloud/stale", p.id))
        .role("listitem")
        .label(label.clone())
        .description(format!("{label} ({code})"))
}

/// Builds a clean UX v2 local server row: state dot, name, confirmed `prod` tag ONLY.
/// Version, ports, engine and other metadata live in the hover tooltip.
fn pending_local_row(
    id: &TargetId,
    ov: &local_rows::JobOverlay,
    depth: u8,
    vcx: &ViewCtx<'_>,
) -> El {
    let th = vcx.th;
    let key = local_row_key(id);
    let name = match id {
        TargetId::LocalClickHouse { name, .. } => name.clone(),
        _ => String::new(),
    };
    let (hue, pulse) = local_rows::status_hue(ov.status);
    let dot = theme::status_dot(th.t, hue, pulse).key(format!("{key}/dot"));
    let r = SidebarRow::new(name.clone())
        .avatar(dot)
        .depth(depth)
        .build(th.kit);
    shell::sidebar_row(th, r, false)
        .key(key)
        .description(format!("{} · {name}", local_rows::status_word(ov.status)))
        .help(ov.label.clone())
}

fn local_stale_row(
    s: &AppState,
    p: &Project,
    since: f64,
    code: &str,
    depth: u8,
    vcx: &ViewCtx<'_>,
) -> El {
    let th = vcx.th;
    let k = th.kit;
    let id = local_servers::sections::stale_id(&p.id.0);
    let is_sel = matches!(
        &s.shell.selection,
        Selection::Item { feature, id: i }
            if *feature == local_servers::FEATURE_ID && i == &id
    );
    let key = format!("sidebar-v2/project/{}/local/stale", p.id);
    let when = local_servers::sections::age(s.local_servers.now - since);
    let label = format!("Couldn't refresh · {when}");
    let retry_kind = RefreshKind::LocalProject(p.path.clone());
    let retry = Button::new("Retry")
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
            s.inventory.scheduler.refresh_now(&retry_kind);
            tx.wake_after(Duration::ZERO);
        })
        .build(k)
        .key(format!("{key}/retry"));
    let command = local_servers::inspector::list_command(&p.path);
    let copy = IconButton::new(k.glyph.copy)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("Copy command")
        .help("Copy command")
        .on_press_tx(move |_: &mut AppState, tx: &mut Tx| tx.copy(command.clone()))
        .build(k)
        .key(format!("{key}/copy"));
    let r = shell::refresh_failed_row(th, &when)
        .depth(depth)
        .trailing(row().gap(2.0).center_y().child(retry).child(copy))
        .selected(is_sel)
        .on_select(move |s: &mut AppState, _: &mut Tx| {
            s.shell.selection = Selection::Item {
                feature: local_servers::FEATURE_ID,
                id: id.clone(),
            };
        })
        .build(k);
    shell::sidebar_row(th, r, is_sel)
        .key(key)
        .role("listitem")
        .label(label.clone())
        .description(format!("{label} ({code})"))
}

fn local_server_row(s: &AppState, t: &Target, depth: u8, stale: bool, vcx: &ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let key = local_row_key(&t.id);
    let overlay = local_rows::job_overlay(s, &t.id);
    let status = match t.kind {
        Engine::Postgres => local_pg_rows::status(s, t),
        Engine::ClickHouse => local_rows::row_status(t, overlay.as_ref()),
    };
    let (hue, pulse) = if overlay.is_some() {
        (StatusHue::Transition, true)
    } else {
        local_rows::status_hue(status)
    };
    let dot = theme::status_dot(th.t, hue, pulse).key(format!("{key}/dot"));
    let is_sel = matches!(
        &s.shell.selection,
        Selection::Item { id, .. } if id.as_str() == t.id.key()
    );

    let mut r = SidebarRow::new(t.display_name.clone())
        .avatar(dot)
        .depth(depth)
        .selected(is_sel);

    // UX v2: confirmed `prod` tag ONLY on rows (no suggested tags, no non-prod chips, no version).
    if matches!(t.env, Some(EnvTag::Prod))
        && let Some(b) = badge::row_badge(&key, t.env.as_ref(), th)
    {
        r = r.trailing(b);
    }

    let sel_id = t.id.key();
    let feature_id = match t.kind {
        Engine::ClickHouse => local_servers::FEATURE_ID,
        Engine::Postgres => local_postgres::FEATURE_ID,
    };
    let project_path = local_rows::project_of(t).map(std::path::Path::to_path_buf);
    let sel_id_click = sel_id.clone();
    let project_path_click = project_path.clone();
    r = r.on_select(move |s: &mut AppState, _: &mut Tx| {
        s.shell.selection = Selection::Item {
            feature: feature_id,
            id: sel_id_click.clone(),
        };
        if let Some(p) = project_path_click
            .as_deref()
            .and_then(|p| s.projects.projects.by_path(p))
            .map(|p| p.id.clone())
        {
            projects::activate(s, &p);
        }
    });

    let menu_tid = t.id.clone();
    let menu_kind = t.kind;
    let tooltip = local_tooltip(s, t);
    let el = shell::sidebar_row(th, r.build(k), is_sel)
        .key(key)
        .description(format!(
            "{} · {}",
            local_rows::status_word(status),
            t.display_name
        ))
        .help(tooltip)
        .on_secondary_press(move |s: &mut AppState, press: PointerPress, tx: &mut Tx| {
            s.shell.selection = Selection::Item {
                feature: feature_id,
                id: sel_id.clone(),
            };
            if let Some(p) = project_path
                .as_deref()
                .and_then(|p| s.projects.projects.by_path(p))
                .map(|p| p.id.clone())
            {
                projects::activate(s, &p);
            }
            match menu_kind {
                Engine::ClickHouse => {
                    s.local_servers.menu = Some(local_servers::MenuOpen {
                        target: menu_tid.clone(),
                        at: Some(press),
                    });
                }
                Engine::Postgres => {
                    s.local_postgres.menu = Some(local_postgres::MenuOpen {
                        target: menu_tid.clone(),
                        at: Some(press),
                    });
                }
            }
            tx.wake_after(Duration::ZERO);
        });
    if stale {
        return el.opacity(0.55);
    }
    el
}

/// Builds a clean UX v2 Cloud service row: state dot, name, confirmed `prod` tag ONLY.
/// Version, region, size and other metadata live in the hover tooltip.
fn cloud_service_row(s: &AppState, t: &Target, depth: u8, vcx: &ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let key = cloud_row_key(&t.id);
    let (hue, pulse) = match t.kind {
        Engine::Postgres if pg_status::transitional(t) => (StatusHue::Transition, true),
        _ => cloud_rows::status_hue(t),
    };
    let dot = theme::status_dot(th.t, hue, pulse).key(format!("{key}/dot"));
    let is_sel = matches!(
        &s.shell.selection,
        Selection::Item { id, .. } if id.as_str() == t.id.key()
    );

    let mut r = SidebarRow::new(t.display_name.clone())
        .avatar(dot)
        .depth(depth)
        .selected(is_sel);

    // UX v2: confirmed `prod` tag ONLY on rows (no suggested tags, no version/size detail).
    if matches!(t.env, Some(EnvTag::Prod))
        && let Some(b) = badge::row_badge(&key, t.env.as_ref(), th)
    {
        r = r.trailing(b);
    }

    let tid = t.id.clone();
    let is_pg = matches!(t.id, TargetId::CloudPostgres { .. });
    r = r.on_select(move |s: &mut AppState, tx: &mut Tx| {
        if is_pg {
            s.shell.selection = Selection::Item {
                feature: crate::features::cloud_postgres::FEATURE_ID,
                id: tid.key(),
            };
            pg_page::open(s, &tid);
        } else {
            s.shell.selection = Selection::Item {
                feature: crate::features::cloud_services::FEATURE_ID,
                id: tid.key(),
            };
            cloud_page::open(s, &tid);
        }
        tx.wake_after(Duration::ZERO);
    });

    let tooltip = cloud_tooltip(t);
    let stale = match &t.id {
        TargetId::CloudService { org, .. } => matches!(
            s.inventory.store.health(&Scope::CloudOrg(org.clone())),
            ScopeHealth::Stale { .. }
        ),
        TargetId::CloudPostgres { org, .. } => matches!(
            s.inventory
                .store
                .health(&Scope::CloudPostgresOrg(org.clone())),
            ScopeHealth::Stale { .. }
        ),
        _ => false,
    };
    let mut built = shell::sidebar_row(th, r.build(k), is_sel)
        .key(key)
        .description(format!(
            "{} · {}",
            local_rows::status_word(t.status),
            t.display_name
        ))
        .help(tooltip);
    if !is_pg {
        built = built.on_secondary_press(cloud_lifecycle::actions::open_menu(t.id.clone()));
    }
    if stale {
        built = built.opacity(0.55);
    }
    built
}

/// Hover tooltip for a local server (version, engine, port, status, env).
pub fn local_tooltip(s: &AppState, t: &Target) -> String {
    let mut parts = Vec::new();
    match t.kind {
        Engine::ClickHouse => {
            parts.push("ClickHouse".to_owned());
            let overlay = local_rows::job_overlay(s, &t.id);
            let status = local_rows::row_status(t, overlay.as_ref());
            parts.push(local_rows::status_word(status).to_owned());
            let ver = local_rows::row_detail(t);
            if !ver.is_empty() {
                parts.push(format!("v{ver}"));
            }
            if let Some(p) = local_rows::port(t, Protocol::Http) {
                parts.push(format!(":{p}"));
            }
        }
        Engine::Postgres => {
            parts.push("Postgres".to_owned());
            let st = local_pg_rows::status(s, t);
            parts.push(local_rows::status_word(st).to_owned());
            let detail = local_pg_rows::sidebar_detail(s, t);
            if !detail.is_empty() {
                parts.push(detail);
            }
        }
    }
    if let Some(env) = &t.env {
        parts.push(env.label().to_owned());
    }
    parts.join(" · ")
}

/// Hover tooltip for a Cloud service (status, version, provider/region, size, env).
pub fn cloud_tooltip(t: &Target) -> String {
    let mut parts = Vec::new();
    if t.kind == Engine::Postgres {
        parts.push("Postgres".to_owned());
    }
    parts.push(local_rows::status_word(t.status).to_owned());
    if let Some(v) = &t.version {
        let short = cloud_rows::short_version(v);
        if !short.is_empty() {
            parts.push(format!("v{short}"));
        }
    }
    if let Location::Cloud { provider, region } = &t.location
        && (!provider.is_empty() || !region.is_empty())
    {
        parts.push(format!("{provider} {region}").trim().to_owned());
    }
    if let Some(profile) = &t.facts.profile
        && !profile.is_empty()
    {
        parts.push(profile.clone());
    } else if let Some((min_gb, max_gb)) = t.facts.memory_gb {
        if (min_gb - max_gb).abs() < f64::EPSILON {
            parts.push(format!("{min_gb:.0} GB"));
        } else {
            parts.push(format!("{min_gb:.0}–{max_gb:.0} GB"));
        }
    }
    if t.facts.read_only == Some(true) {
        parts.push("read-only".to_owned());
    }
    if let Some(env) = &t.env {
        parts.push(env.label().to_owned());
    }
    parts.join(" · ")
}

fn close_project_menu(s: &mut AppState) {
    s.sidebar_v2.project_menu = None;
    s.sidebar_v2.changed();
}

/// Right-click context menu on a project row (`sidebar-v2/project-menu`).
pub fn project_menu_overlay(s: &AppState, vcx: &mut ViewCtx<'_>) {
    let Some((pid, point)) = s.sidebar_v2.project_menu.clone() else {
        return;
    };
    let Some(p) = s.projects.projects.get(&pid) else {
        return;
    };
    let path = p.path.clone();
    let has_org = p.cloud_org_id.is_some();
    let initialized = p.initialized;
    let signed_in = s.cloud_auth.signed_in();

    let mut menu = rune_kit::context_menu(
        PROJECT_MENU_KEY,
        el().key(PROJECT_MENU_KEY)
            .role("menu")
            .label("Project actions")
            .size(0.0, 0.0),
        Some(point),
    )
    .on_close(close_project_menu);

    let pid_open = pid.clone();
    let path_open = path.clone();
    menu = menu.item(MenuItem::new("Open project").on_select_tx(
        move |s: &mut AppState, tx: &mut Tx| {
            close_project_menu(s);
            projects::activate(s, &pid_open);
            project_home::open(s, &path_open);
            tx.wake_after(Duration::ZERO);
        },
    ));

    if has_org || signed_in {
        let label = if has_org {
            "Cloud access…"
        } else {
            "Connect Cloud organization…"
        };
        let pid_cloud = pid.clone();
        let path_cloud = path.clone();
        menu = menu.item(MenuItem::new(label).on_select_tx(
            move |s: &mut AppState, tx: &mut Tx| {
                close_project_menu(s);
                projects::activate(s, &pid_cloud);
                project_home::open_section(s, &path_cloud, Section::CloudAccess);
                tx.wake_after(Duration::ZERO);
            },
        ));
    } else {
        menu = menu.item(MenuItem::new("Sign in to connect Cloud…").on_select_tx(
            |s: &mut AppState, tx: &mut Tx| {
                close_project_menu(s);
                cloud_auth::open_popover(s);
                tx.wake_after(Duration::ZERO);
            },
        ));
    }

    menu = menu.separator();

    let pid_ch = pid.clone();
    let path_ch = path.clone();
    menu = menu.item(MenuItem::new("Start local ClickHouse…").on_select_tx(
        move |s: &mut AppState, tx: &mut Tx| {
            close_project_menu(s);
            projects::activate(s, &pid_ch);
            local_lifecycle::start::open(s, path_ch.clone(), None);
            tx.wake_after(Duration::ZERO);
        },
    ));

    let pid_pg = pid.clone();
    let path_pg = path.clone();
    menu = menu.item(MenuItem::new("Start local Postgres…").on_select_tx(
        move |s: &mut AppState, tx: &mut Tx| {
            close_project_menu(s);
            projects::activate(s, &pid_pg);
            local_postgres::start::open(s, path_pg.clone());
            tx.wake_after(Duration::ZERO);
        },
    ));

    if !initialized {
        let pid_init = pid.clone();
        menu = menu.item(
            MenuItem::new("Initialize project")
                .description("Runs clickhousectl local init")
                .on_select_tx(move |s: &mut AppState, tx: &mut Tx| {
                    close_project_menu(s);
                    projects::activate(s, &pid_init);
                    projects::init(s);
                    tx.wake_after(Duration::ZERO);
                }),
        );
    }

    menu = menu.separator();

    let pid_close = pid.clone();
    menu = menu.item(
        MenuItem::new("Close project")
            .description("Its servers keep running")
            .on_select_tx(move |s: &mut AppState, tx: &mut Tx| {
                close_project_menu(s);
                projects::close(s, &pid_close);
                tx.wake_after(Duration::ZERO);
            }),
    );

    let trigger = menu.build(vcx.th.kit, vcx.layer);
    vcx.layer.push(trigger);
}

/// Modal dialog for creating a new managed project (with optional ClickHouse Cloud organization
/// attachment, recent folders list, and a button to link an existing folder via
/// `projects::open_folder`).
pub fn new_project_overlay(s: &AppState, vcx: &mut ViewCtx<'_>) {
    if !s.sidebar_v2.new_project.open {
        return;
    }
    let k = vcx.th.kit;
    let d = &s.sidebar_v2.new_project;
    let root = projects::managed_projects_root(s);
    let preview_name = if d.name_edit.text.trim().is_empty() {
        "<name>"
    } else {
        d.name_edit.text.trim()
    };
    let preview_path = abbreviate_home(&root.join(preview_name));

    let mut body = col()
        .key("sidebar-v2/new-project")
        .w_full()
        .gap(12.0)
        .padding(16.0)
        .child(
            text(format!(
                "Creates a managed project folder at {preview_path}."
            ))
            .font(k.ty.ui)
            .color(k.c.text_muted)
            .wrap(),
        )
        .child(
            col()
                .gap(6.0)
                .child(
                    text("Project name")
                        .font(k.ty.small_medium)
                        .color(k.c.text_base),
                )
                .child(
                    TextInput::new(&d.name_edit)
                        .label("Project name")
                        .placeholder("acme-shop")
                        .width(None)
                        .on_edit(|s: &mut AppState| &mut s.sidebar_v2.new_project.name_edit)
                        .on_submit(|s: &mut AppState, tx: &mut Tx| {
                            let _ = submit_new_project_dialog(s);
                            tx.wake_after(Duration::ZERO);
                        })
                        .build(k)
                        .w_full()
                        .key("sidebar-v2/new-project/name"),
                ),
        );

    // Optional ClickHouse Cloud organization attachment (D-19: 1:1 project <-> org).
    let available_orgs = unassigned::unassigned_orgs(s);
    if s.cloud_auth.signed_in() && !available_orgs.is_empty() {
        let mut org_list = col()
            .key("sidebar-v2/new-project/orgs")
            .role("radiogroup")
            .label("ClickHouse Cloud organization")
            .w_full()
            .gap(4.0);
        org_list = org_list.child(org_choice_row(
            k,
            "sidebar-v2/new-project/org/none".to_owned(),
            "None (local only)",
            None,
            d.selected_org.is_none(),
        ));
        for org in available_orgs {
            let name = if org.name.is_empty() {
                org.id.clone()
            } else {
                org.name.clone()
            };
            let selected = d.selected_org.as_deref() == Some(org.id.as_str());
            org_list = org_list.child(org_choice_row(
                k,
                format!(
                    "sidebar-v2/new-project/org/{}",
                    cloud_rows::org_key(&org.id)
                ),
                &name,
                Some(org.id.clone()),
                selected,
            ));
        }
        body = body.child(
            col()
                .gap(6.0)
                .child(
                    text("ClickHouse Cloud organization (optional)")
                        .font(k.ty.small_medium)
                        .color(k.c.text_base),
                )
                .child(org_list),
        );
    } else if !s.cloud_auth.signed_in() {
        body = body.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .padding(8.0)
                .radius(k.radius.md)
                .fill(k.c.layer_01)
                .border(1.0, k.c.border_muted)
                .child(
                    text("Want to attach a ClickHouse Cloud organization?")
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .wrap()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .child(
                    Button::new("Sign in (top right)")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                            close_new_project_dialog(s);
                            cloud_auth::open_popover(s);
                            tx.wake_after(Duration::ZERO);
                        })
                        .build(k)
                        .key("sidebar-v2/new-project/sign-in"),
                ),
        );
    }

    // Recent closed folders (replaces the v1 toolbar picker's Recent list).
    let recents: Vec<&RecentProject> = s.projects.projects.closed_recents().take(5).collect();
    if !recents.is_empty() {
        let mut recent_col = col()
            .key("sidebar-v2/new-project/recents")
            .w_full()
            .gap(4.0);
        for r in recents {
            recent_col = recent_col.child(recent_row(k, r));
        }
        body = body.child(
            col()
                .gap(6.0)
                .child(
                    text("Recent folders")
                        .font(k.ty.small_medium)
                        .color(k.c.text_faint),
                )
                .child(recent_col),
        );
    }

    if let Some(err) = &d.error {
        body = body.child(
            text(err.clone())
                .key("sidebar-v2/new-project/error")
                .role("alert")
                .font(k.ty.small)
                .color(k.c.danger.fg)
                .wrap(),
        );
    }

    let footer = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            Button::new("Use an existing folder…")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                    close_new_project_dialog(s);
                    projects::open_folder(s, tx);
                })
                .build(k)
                .key("sidebar-v2/new-project/link-folder"),
        )
        .child(el().grow(1.0).min_w(0.0))
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Outline)
                .on_press(close_new_project_dialog)
                .build(k)
                .key("sidebar-v2/new-project/cancel"),
        )
        .child(
            Button::new("Create project")
                .variant(ButtonVariant::Submit)
                .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                    let _ = submit_new_project_dialog(s);
                    tx.wake_after(Duration::ZERO);
                })
                .build(k)
                .key("sidebar-v2/new-project/create"),
        );

    body = body.child(footer);

    Dialog::new("sidebar-v2/new-project-dialog", "New project")
        .open(true)
        .fit()
        .width(460.0)
        .on_close(close_new_project_dialog)
        .child(body)
        .mount(k, vcx.layer);
}

fn org_choice_row(
    k: &rune_kit::Kit,
    key: String,
    label: &str,
    org_id: Option<String>,
    selected: bool,
) -> El {
    let check = icon(k.glyph.check_small, 14.0)
        .color(k.c.icon_base)
        .opacity(if selected { 1.0 } else { 0.0 })
        .a11y_hidden();
    let mut r = row()
        .key(key)
        .role("radio")
        .label(label.to_owned())
        .checked(selected)
        .focusable(true)
        .w_full()
        .h(28.0)
        .px(8.0)
        .gap(8.0)
        .radius(k.radius.md)
        .center_y()
        .hover(k.c.hover)
        .child(el().size(16.0, 16.0).center().child(check))
        .child(
            text(label.to_owned())
                .font(if selected {
                    k.ty.ui_medium
                } else {
                    k.ty.ui_compact
                })
                .color(if selected {
                    k.c.text_strong
                } else {
                    k.c.text_base
                })
                .truncate()
                .shrink()
                .a11y_hidden(),
        )
        .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
            select_new_project_org(s, org_id.clone());
            tx.wake_after(Duration::ZERO);
        });
    if selected {
        r = r.fill(k.c.layer_02).border(1.0, k.c.border_focus);
    } else {
        r = r.border(1.0, k.c.border_muted);
    }
    r
}

fn recent_row(k: &rune_kit::Kit, r: &RecentProject) -> El {
    let id = r.id();
    let display = r.display();
    let key = format!("sidebar-v2/new-project/recent/{id}");
    if !r.missing {
        let path = r.path.clone();
        return row()
            .key(key)
            .role("button")
            .label(format!("Open {display}"))
            .focusable(true)
            .w_full()
            .h(26.0)
            .px(8.0)
            .radius(k.radius.md)
            .center_y()
            .hover(k.c.hover)
            .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                match projects::open(s, &path) {
                    Ok(()) => close_new_project_dialog(s),
                    Err(e) => {
                        s.sidebar_v2.new_project.error = Some(e.to_string());
                        s.sidebar_v2.changed();
                    }
                }
                tx.wake_after(Duration::ZERO);
            })
            .child(
                text(display)
                    .font(k.ty.ui_compact)
                    .color(k.c.text_base)
                    .truncate()
                    .shrink()
                    .a11y_hidden(),
            );
    }
    let remove_id = id.clone();
    row()
        .key(key.clone())
        .w_full()
        .h(26.0)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .child(
            text(format!("{display} (missing)"))
                .font(k.ty.small)
                .color(k.c.text_faint)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .child(
            Button::new("Remove")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                    projects::remove_recent(s, &remove_id);
                    s.sidebar_v2.changed();
                    tx.wake_after(Duration::ZERO);
                })
                .build(k)
                .key(format!("{key}/remove")),
        )
}
