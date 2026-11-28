//! Collapsible Projects sidebar section (`SidebarSpec { order: 50 }`) and New Managed Project
//! dialog (`design/07-ux-v2.md` "Sidebar").
//!
//! Each open project renders as a collapsible row (`sidebar-v2/project/<id>`):
//! - Clicking the project row opens its Project Home tab (`project_home::open`).
//! - Clicking the right-side Cloud access indicator (`sidebar-v2/project/<id>/access`: lock for
//!   read-only, key for read/write, local dot for local-only) opens Cloud access
//!   (`project_home::open_section(..., Section::CloudAccess)`).
//! - Expanding a project lists its `Local` servers (ClickHouse & Postgres) and its attached
//!   `Cloud` organization's services, triggering D-18 lazy Cloud fetching on expand.
//! - Service/server rows show ONLY state dot, name, and a confirmed `prod` tag; version, size
//!   and other details move to the hover tooltip (`.help(...)`).

use std::path::PathBuf;
use std::time::Duration;

use rune::{El, Icon, TextEdit, Tx, col, el, icon, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Dialog, IconButton, IconButtonVariant, SidebarRow,
    SidebarSection, TextInput,
};
use wb_core::projects::{Project, ProjectCloudAccess, ProjectId, abbreviate_home};
use wb_core::{Engine, EnvTag, Location, Protocol, RefreshKind, Scope, Target, TargetId};

use super::scope::focused_project;
use crate::feature::{Selection, ViewCtx};
use crate::features::cloud_postgres::{page as pg_page, rows as pg_rows, status as pg_status};
use crate::features::cloud_services::{page as cloud_page, rows as cloud_rows};
use crate::features::env_tags::badge;
use crate::features::local_postgres::rows as local_pg_rows;
use crate::features::local_servers::rows as local_rows;
use crate::features::project_home::{self, Section};
use crate::features::projects;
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

/// Opens the New Managed Project dialog.
pub fn open_new_project_dialog(s: &mut AppState) {
    s.sidebar_v2.new_project.open = true;
    s.sidebar_v2.new_project.name_edit = TextEdit::new("");
    s.sidebar_v2.new_project.error = None;
    s.sidebar_v2.changed();
}

/// Closes the New Managed Project dialog without creating a project.
pub fn close_new_project_dialog(s: &mut AppState) {
    s.sidebar_v2.new_project.open = false;
    s.sidebar_v2.new_project.error = None;
    s.sidebar_v2.changed();
}

/// Validates the dialog's name and creates a managed project under `<WB_HOME>/projects/<name>`.
pub fn submit_new_project_dialog(s: &mut AppState) -> Result<PathBuf, String> {
    let raw = s.sidebar_v2.new_project.name_edit.text.trim().to_owned();
    if raw.is_empty() {
        let msg = "Enter a project name.".to_owned();
        s.sidebar_v2.new_project.error = Some(msg.clone());
        s.sidebar_v2.changed();
        return Err(msg);
    }
    match projects::create_managed_project(s, &raw) {
        Ok(path) => {
            s.sidebar_v2.new_project.open = false;
            s.sidebar_v2.new_project.name_edit = TextEdit::new("");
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
}

/// Builds the `"Projects"` sidebar section.
pub fn section(s: &AppState, vcx: &mut ViewCtx<'_>) -> SidebarSection {
    let th = vcx.th;
    let k = th.kit;
    let add = IconButton::new(&PLUS)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("New project")
        .help("Create a managed project or link an existing folder")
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
    let access_el = access_badge(p, access, vcx);

    let open_path = p.path.clone();
    let mut r = SidebarRow::new(p.name.clone())
        .avatar(toggle)
        .trailing(access_el)
        .on_select(move |s: &mut AppState, tx: &mut Tx| {
            project_home::open(s, &open_path);
            tx.wake_after(Duration::ZERO);
        });
    if is_focused {
        r = r.title_style(k.ty.ui_medium);
    }

    let state_word = if expanded { "expanded" } else { "collapsed" };
    shell::sidebar_row(th, r.build(k), is_focused)
        .key(key)
        .description(format!("{}, {}", access.label(), state_word))
        .help(format!("{} · {}", p.display, access.label()))
}

fn access_badge(p: &Project, access: ProjectCloudAccess, vcx: &ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let key = project_access_key(&p.id);
    let path = p.path.clone();
    let help = format!("{} — open Cloud access", access.label());

    let inner = match access {
        ProjectCloudAccess::CloudReadOnly => {
            icon(k.glyph.lock, 12.0).color(k.c.text_muted).a11y_hidden()
        }
        ProjectCloudAccess::CloudReadWrite => {
            icon(&KEY_ICON, 12.0).color(k.c.success.fg).a11y_hidden()
        }
        ProjectCloudAccess::LocalOnly => {
            theme::status_dot(th.t, StatusHue::Stopped, false).a11y_hidden()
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
    // Local group (ClickHouse & Postgres in this project)
    sec = sec.row(group_heading(
        vcx,
        format!("sidebar-v2/project/{}/local", p.id),
        "Local".to_owned(),
    ));
    let locals = local_rows::ordered(s.inventory.store.iter(), &p.path);
    if locals.is_empty() {
        let empty = SidebarRow::new("No local servers")
            .depth(2)
            .build(vcx.th.kit);
        sec = sec.row(
            shell::sidebar_row(vcx.th, empty, false)
                .key(format!("sidebar-v2/project/{}/local/empty", p.id))
                .opacity(0.65),
        );
    } else {
        for t in locals {
            sec = sec.row(local_server_row(s, t, vcx));
        }
    }

    // Cloud group (only when this project has an attached Cloud org)
    if let Some(org_id) = p.cloud_org_id.as_deref() {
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
        } else {
            let empty = SidebarRow::new("No services").depth(2).build(vcx.th.kit);
            sec = sec.row(
                shell::sidebar_row(vcx.th, empty, false)
                    .key(format!("sidebar-v2/project/{}/cloud/empty", p.id))
                    .opacity(0.65),
            );
        }
        return sec;
    }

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
    sec
}

/// Builds a clean UX v2 local server row: state dot, name, confirmed `prod` tag ONLY.
/// Version, ports, engine and other metadata live in the hover tooltip.
fn local_server_row(s: &AppState, t: &Target, vcx: &ViewCtx<'_>) -> El {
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
        .depth(2)
        .selected(is_sel);

    // UX v2: confirmed `prod` tag ONLY on rows (no suggested tags, no non-prod chips, no version).
    if matches!(t.env, Some(EnvTag::Prod))
        && let Some(b) = badge::row_badge(&key, t.env.as_ref(), th)
    {
        r = r.trailing(b);
    }

    let sel_id = t.id.key();
    let feature_id = match t.kind {
        Engine::ClickHouse => crate::features::local_servers::FEATURE_ID,
        Engine::Postgres => crate::features::local_postgres::FEATURE_ID,
    };
    let project_path = local_rows::project_of(t).map(std::path::Path::to_path_buf);
    r = r.on_select(move |s: &mut AppState, _: &mut Tx| {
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
    });

    let tooltip = local_tooltip(s, t);
    shell::sidebar_row(th, r.build(k), is_sel)
        .key(key)
        .description(format!(
            "{} · {}",
            local_rows::status_word(status),
            t.display_name
        ))
        .help(tooltip)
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
            wb_core::ScopeHealth::Stale { .. }
        ),
        TargetId::CloudPostgres { org, .. } => matches!(
            s.inventory
                .store
                .health(&Scope::CloudPostgresOrg(org.clone())),
            wb_core::ScopeHealth::Stale { .. }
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

/// Modal dialog for creating a new managed project (with a secondary button to link an existing
/// folder via `projects::open_folder`).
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
                        .on_edit(|s: &mut AppState| &mut s.sidebar_v2.new_project.name_edit)
                        .on_submit(|s: &mut AppState, tx: &mut Tx| {
                            let _ = submit_new_project_dialog(s);
                            tx.wake_after(Duration::ZERO);
                        })
                        .build(k)
                        .key("sidebar-v2/new-project/name"),
                ),
        );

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
        .width(440.0)
        .on_close(close_new_project_dialog)
        .child(body)
        .mount(k, vcx.layer);
}
