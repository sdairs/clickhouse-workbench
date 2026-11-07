//! The Local sidebar sections. WB-011's `projects` builds one "Local · <project>" section per
//! open project and asks [`fill`] for its rows; this feature adds "Local · all projects"
//! ([`sections`], collapsed by default) for running servers in projects that aren't open.
//!
//! A project section: its targets ([`rows::ordered`], ClickHouse first), "Checking for servers…"
//! before the first refresh, "No local servers — Start one" when empty, and while its
//! ClickHouse list is stale the rows dimmed with a "Couldn't refresh · <age>" footer (Retry, Copy
//! command). A section that never refreshed shows only that footer.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rune::{El, PointerPress, Tx, row, text};
use rune_kit::shell::RowStatus;
use rune_kit::{
    Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, SidebarRow, SidebarSection,
};
use wb_core::projects::{Project, abbreviate_home, project_id};
use wb_core::{Engine, Lane, RefreshKind, Scope, ScopeHealth, Source, Target};

use crate::feature::{Selection, ViewCtx};
use crate::features::env_tags::{badge, suggest_ui};
use crate::shell;
use crate::state::AppState;
use crate::theme;

use super::rows::{self, RowBuilder, RowCtx};
use super::{FEATURE_ID, GLOBAL, MenuOpen};

/// Opacity of a stale section's rows.
pub const DIMMED: f32 = 0.55;
/// The lifecycle action the empty row runs once WB-013 registers it.
pub const START_ACTION: &str = "local.start";

/// ClickHouse rows (WB-012). WB-015 registers Postgres beside it in `rows::BUILDERS`.
pub static CLICKHOUSE_ROWS: RowBuilder = RowBuilder {
    engine: Engine::ClickHouse,
    build: server_row,
};

/// The ClickHouse scope of a project: its health is the section's.
pub fn scope(project: &Path) -> Scope {
    Scope::LocalProject {
        project: project.to_owned(),
        engine: Engine::ClickHouse,
    }
}

/// The ClickHouse lane of a project's refresh.
fn lane(project: &Path) -> Lane {
    Lane {
        kind: RefreshKind::LocalProject(project.to_owned()),
        engine: Some(Engine::ClickHouse),
    }
}

/// The selection id of a stale footer: `stale:<project-id>` or `stale:global`.
pub fn stale_id(part: &str) -> String {
    format!("stale:{part}")
}

/// "45 s ago", "3 min ago": the Cloud footer's wording (WB-017).
pub fn age(secs: f64) -> String {
    crate::features::cloud_services::overview::age(secs)
}

pub(super) fn selected(s: &AppState, id: &str) -> bool {
    matches!(&s.shell.selection, Selection::Item { feature, id: i } if *feature == FEATURE_ID && i == id)
}

pub(super) fn select(s: &mut AppState, id: String) {
    s.shell.selection = Selection::Item {
        feature: FEATURE_ID,
        id,
    };
}

/// A project section's rows and count, into the section WB-011 built.
pub fn fill(
    s: &AppState,
    p: &Project,
    section: SidebarSection,
    vcx: &mut ViewCtx<'_>,
) -> SidebarSection {
    let store = &s.inventory.store;
    let health = store.health(&scope(&p.path));
    let stale = matches!(health, ScopeHealth::Stale { .. });
    let list = rows::ordered(store.iter(), &p.path);
    let pending = rows::pending_starts(s, &p.path);
    let landed = s.inventory.scheduler.completed_once(&lane(&p.path));
    // No count before anything landed: "0" would claim an answer.
    let mut sec = if landed || !list.is_empty() || !pending.is_empty() {
        section.count(list.len() + pending.len())
    } else {
        section
    };
    for t in &list {
        let Some(b) = rows::builder(t.kind) else {
            continue;
        };
        let ctx = RowCtx {
            key: rows::row_key(&t.id),
            stale,
        };
        sec = sec.row((b.build)(s, t, &ctx, vcx));
    }
    for (id, ov) in &pending {
        sec = sec.row(pending_row(s, id, ov, vcx));
    }
    if list.is_empty() && pending.is_empty() && !stale {
        sec = sec.row(if landed {
            empty_row(s, p, vcx)
        } else {
            loading_row(
                vcx,
                format!("local_servers/loading/{}", p.id),
                "Checking for servers…",
            )
        });
    }
    if let ScopeHealth::Stale { since, code } = &health {
        let retry = RefreshKind::LocalProject(p.path.clone());
        let command = super::inspector::list_command(&p.path);
        sec = sec.row(stale_row(s, &p.id.0, *since, code, retry, command, vcx));
    }
    sec
}

/// A server row: status dot, name, detail, env badge (or suggestion), spinner while a job runs.
/// Pressing it selects it (and activates its project); right-click opens the Target menu.
fn server_row(s: &AppState, t: &Target, ctx: &RowCtx, vcx: &mut ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let sel_id = t.id.key();
    let is_sel = selected(s, &sel_id);
    let overlay = rows::job_overlay(s, &t.id);
    let status = rows::row_status(t, overlay.as_ref());
    let (hue, pulse) = rows::status_hue(status);
    let dot = theme::status_dot(th.t, hue, pulse).key(format!("{}/dot", ctx.key));
    let mut r = SidebarRow::new(t.display_name.clone())
        .avatar(dot)
        .detail(rows::row_detail_at(t, overlay.as_ref()))
        .selected(is_sel);
    if let Some(b) = badge::row_badge(&ctx.key, t.env.as_ref(), th) {
        r = r.trailing(row().gap(4.0).center_y().child(b));
    } else if let Some(sg) = suggest_ui::row_suggestion(s, vcx, &ctx.key, t) {
        r = r.trailing(row().gap(4.0).center_y().child(sg));
    }
    if overlay.is_some() {
        r = r.status(RowStatus::Busy);
    }
    let (on_sel, on_menu) = (t.id.clone(), t.id.clone());
    r = r.on_select(move |s: &mut AppState, _: &mut Tx| {
        select(s, on_sel.key());
        activate_project_of(s, &on_sel);
    });
    let mut el = shell::sidebar_row(th, r.build(k), is_sel)
        .key(ctx.key.clone())
        .description(format!(
            "{} · {}",
            rows::status_word(status),
            t.display_name
        ))
        .on_secondary_press(move |s: &mut AppState, press: PointerPress, tx: &mut Tx| {
            select(s, on_menu.key());
            s.local_servers.menu = Some(MenuOpen {
                target: on_menu.clone(),
                at: Some(press),
            });
            tx.wake_after(Duration::ZERO);
        });
    if ctx.stale {
        el = el.opacity(DIMMED);
    }
    el
}

/// A server a running Start job is creating, before any list has it (FU-12 13): the pulsing ◐,
/// its name and the job's step, busy. It becomes the real row when the refresh lands.
fn pending_row(
    s: &AppState,
    id: &wb_core::TargetId,
    ov: &rows::JobOverlay,
    vcx: &ViewCtx<'_>,
) -> El {
    let th = vcx.th;
    let key = rows::row_key(id);
    let (hue, pulse) = rows::status_hue(ov.status);
    let name = match id {
        wb_core::TargetId::LocalClickHouse { name, .. } => name.clone(),
        _ => String::new(),
    };
    let dot = theme::status_dot(th.t, hue, pulse).key(format!("{key}/dot"));
    let r = SidebarRow::new(name.clone())
        .avatar(dot)
        .detail(ov.label.clone())
        .status(RowStatus::Busy)
        .build(th.kit);
    let _ = s;
    shell::sidebar_row(th, r, false)
        .key(key)
        .description(format!("{} · {name}", rows::status_word(ov.status)))
}

/// Selecting a row of an open project that isn't active activates it (WB-011's summary row did).
fn activate_project_of(s: &mut AppState, id: &wb_core::TargetId) {
    let Some(t) = s.inventory.store.get(id) else {
        return;
    };
    let Some(path) = rows::project_of(t).map(Path::to_owned) else {
        return;
    };
    let Some(p) = s.projects.projects.by_path(&path).map(|p| p.id.clone()) else {
        return;
    };
    if s.projects.active().map(|a| &a.id) != Some(&p) {
        crate::features::projects::activate(s, &p);
    }
}

/// A row with the `?` dot and a muted line: before the first refresh lands.
fn loading_row(vcx: &ViewCtx<'_>, key: String, line: &str) -> El {
    let th = vcx.th;
    let dot = theme::status_dot(th.t, theme::StatusHue::Unknown, false).key(format!("{key}/dot"));
    let r = SidebarRow::new(line).avatar(dot).build(th.kit);
    shell::sidebar_row(th, r, false).key(key).opacity(0.8)
}

/// "No local servers — Start one": runs `local.start` (WB-013) when registered, else disabled.
fn empty_row(s: &AppState, p: &Project, vcx: &ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let key = format!("local_servers/empty/{}", p.id);
    let label = "No local servers — Start one";
    let Some(start) = crate::action::find(START_ACTION) else {
        let r = SidebarRow::new(label).build(k);
        return shell::sidebar_row(th, r, false)
            .key(key)
            .opacity(DIMMED)
            .disabled(true)
            .help("Starting servers arrives with the local lifecycle actions");
    };
    if let Err(why) = (start.enabled)(s) {
        let r = SidebarRow::new(label).build(k);
        return shell::sidebar_row(th, r, false)
            .key(key)
            .opacity(DIMMED)
            .disabled(true)
            .help(why);
    }
    let run = start.run;
    let r = SidebarRow::new(label)
        .on_select(move |s: &mut AppState, tx: &mut Tx| run(s, tx))
        .build(k);
    shell::sidebar_row(th, r, false).key(key)
}

/// "Couldn't refresh · <age>" with Retry and Copy command; selecting it shows the error in the
/// inspector.
fn stale_row(
    s: &AppState,
    part: &str,
    since: f64,
    code: &str,
    retry: RefreshKind,
    command: String,
    vcx: &ViewCtx<'_>,
) -> El {
    let th = vcx.th;
    let k = th.kit;
    let id = stale_id(part);
    let is_sel = selected(s, &id);
    let key = format!("local_servers/stale/{part}");
    let when = age(s.local_servers.now - since);
    let label = format!("Couldn't refresh · {when}");
    let retry_btn = Button::new("Retry")
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
            s.inventory.scheduler.refresh_now(&retry);
            tx.wake_after(Duration::ZERO);
        })
        .build(k)
        .key(format!("{key}/retry"));
    let copy = IconButton::new(k.glyph.copy)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("Copy command")
        .help("Copy command")
        .on_press_tx(move |_: &mut AppState, tx: &mut Tx| tx.copy(command.clone()))
        .build(k)
        .key(format!("{key}/copy"));
    let r = shell::refresh_failed_row(th, &when)
        .trailing(row().gap(2.0).center_y().child(retry_btn).child(copy))
        .selected(is_sel)
        .on_select(move |s: &mut AppState, _: &mut Tx| select(s, id.clone()))
        .build(k);
    shell::sidebar_row(th, r, is_sel)
        .key(key)
        .role("listitem")
        .label(label.clone())
        .description(format!("{label} ({code})"))
}

/// The global targets that belong to no open project, by project path.
pub fn elsewhere(s: &AppState) -> BTreeMap<PathBuf, Vec<&Target>> {
    let mut out: BTreeMap<PathBuf, Vec<&Target>> = BTreeMap::new();
    for t in s.inventory.store.iter() {
        if t.source != Source::LocalGlobal || t.kind != Engine::ClickHouse {
            continue;
        }
        let Some(p) = rows::project_of(t) else {
            continue;
        };
        if s.projects.projects.by_path(p).is_none() {
            out.entry(p.to_owned()).or_default().push(t);
        }
    }
    for v in out.values_mut() {
        rows::sort(v);
    }
    out
}

/// The `SidebarSpec` sections: "Local · all projects".
pub fn sections(s: &AppState, vcx: &mut ViewCtx<'_>) -> Vec<SidebarSection> {
    vec![global(s, vcx)]
}

fn global(s: &AppState, vcx: &mut ViewCtx<'_>) -> SidebarSection {
    let open = s.local_servers.global_open;
    let mut sec = SidebarSection::new("Local · all projects")
        .key("local_servers/section/global")
        .collapsed(!open)
        .on_toggle(|s: &mut AppState, tx: &mut Tx| {
            super::set_global_open(s, !s.local_servers.global_open);
            tx.wake_after(Duration::ZERO);
        });
    if !open {
        return sec;
    }
    let th = vcx.th;
    let k = th.kit;
    let health = s.inventory.store.health(&Scope::LocalGlobal);
    let stale = matches!(health, ScopeHealth::Stale { .. });
    let groups = elsewhere(s);
    let n: usize = groups.values().map(Vec::len).sum();
    let landed = s.inventory.scheduler.completed_once(&Lane {
        kind: GLOBAL,
        engine: None,
    });
    if landed || n > 0 {
        sec = sec.count(n);
    }
    for (path, list) in &groups {
        let header = text(abbreviate_home(path))
            .font(k.ty.small_medium)
            .color(k.c.text_faint)
            .truncate();
        sec = sec.row(
            row()
                .key(format!("local_servers/global/project/{}", project_id(path)))
                .role("heading")
                .label(abbreviate_home(path))
                .w_full()
                .h(22.0)
                .pl(12.0)
                .pt(4.0)
                .center_y()
                .child(header.a11y_hidden()),
        );
        for t in list {
            let ctx = RowCtx {
                key: rows::global_key(&t.id),
                stale,
            };
            sec = sec.row(server_row(s, t, &ctx, vcx));
        }
    }
    if n == 0 && !stale {
        sec = sec.row(if landed {
            let r = SidebarRow::new("No servers running in other projects").build(k);
            shell::sidebar_row(th, r, false)
                .key("local_servers/global/empty")
                .opacity(DIMMED)
        } else {
            loading_row(
                vcx,
                "local_servers/global/loading".to_owned(),
                "Checking for servers…",
            )
        });
    }
    if let ScopeHealth::Stale { since, code } = &health {
        let command = super::inspector::GLOBAL_COMMAND.to_owned();
        sec = sec.row(stale_row(s, "global", *since, code, GLOBAL, command, vcx));
    }
    sec
}
