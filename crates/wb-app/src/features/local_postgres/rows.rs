//! Postgres rows in a project's Local section, registered in WB-012's `rows::BUILDERS` (after
//! ClickHouse, so they come after its rows).
//!
//! | Condition | Status | Detail |
//! | --- | --- | --- |
//! | `running: true` | Running | `pg18 · :5433` |
//! | `running: false` | Stopped | `pg17` |
//! | the list failed with `docker_unavailable` | Unknown, "Docker not running" | `pg17 · Docker?` |
//! | a job is starting / stopping it | Starting / Stopping | the step |
//!
//! While Docker is down, one "Docker isn't running" row (`local_postgres/docker/<project-id>`)
//! follows the project's last Postgres row; selecting it shows the envelope's `message` and Retry
//! in the inspector. Any other failed refresh dims the rows, as WB-012 does for ClickHouse.

use std::path::Path;
use std::time::Duration;

use rune::{El, PointerPress, Tx, col, row};
use rune_kit::{Button, ButtonVariant, ControlSize, SidebarRow};
use wb_core::projects::project_id;
use wb_core::{Engine, Protocol, Scope, ScopeHealth, Status, Target, TargetId};

use super::{FEATURE_ID, MenuOpen, select};
use crate::feature::{Selection, ViewCtx};
use crate::features::env_tags::{badge, suggest_ui};
use crate::features::local_servers::rows::{self as ch_rows, RowBuilder, RowCtx};
use crate::shell;
use crate::state::AppState;
use crate::theme;

/// WB-015's row builder.
pub static POSTGRES_ROWS: RowBuilder = RowBuilder {
    engine: Engine::Postgres,
    build: pg_row,
};

/// What an Unknown row says while Docker is down.
pub const DOCKER_DETAIL: &str = "Docker?";
pub const DOCKER_REASON: &str = "Docker not running";

/// `local_postgres/row/<target key>`.
pub fn row_key(id: &TargetId) -> String {
    format!("{FEATURE_ID}/row/{}", id.key())
}

/// `local_postgres/docker/<project-id>`.
pub fn docker_key(project: &Path) -> String {
    format!("{FEATURE_ID}/docker/{}", project_id(project))
}

/// The selection id of the Docker row: `docker:<project-id>`.
pub fn docker_id(project: &Path) -> String {
    format!("docker:{}", project_id(project))
}

/// The Postgres scope of a project.
pub fn scope(project: &Path) -> Scope {
    Scope::LocalProject {
        project: project.to_owned(),
        engine: Engine::Postgres,
    }
}

/// Whether the project's Postgres list last failed with `docker_unavailable`.
pub fn docker_down(s: &AppState, project: &Path) -> bool {
    matches!(
        s.inventory.store.health(&scope(project)),
        ScopeHealth::Stale { code, .. } if code == super::DOCKER_UNAVAILABLE
    )
}

/// `(name, major)` of a local Postgres target: chctl's key is `<name>-pg<major>`.
pub fn name_major(t: &Target) -> Option<(String, String)> {
    let TargetId::LocalPostgres { key, .. } = &t.id else {
        return None;
    };
    let (_, major) = key.rsplit_once("-pg")?;
    Some((t.display_name.clone(), major.to_owned()))
}

/// The selected local Postgres instance, whichever feature selected it.
pub fn selected_pg(s: &AppState) -> Option<&Target> {
    let Selection::Item { id, .. } = &s.shell.selection else {
        return None;
    };
    let id = TargetId::from_key(id)?;
    if !matches!(id, TargetId::LocalPostgres { .. }) {
        return None;
    }
    s.inventory.store.get(&id)
}

/// The status a row shows: a job's, else Unknown while Docker is down, else the target's.
pub fn status(s: &AppState, t: &Target) -> Status {
    if let Some(o) = ch_rows::job_overlay(s, &t.id) {
        return o.status;
    }
    match ch_rows::project_of(t) {
        Some(p) if docker_down(s, p) => Status::Unknown,
        _ => t.status,
    }
}

/// The detail column from the target alone (WB-015's table): `pg18 · :5433`, `pg17`.
pub fn detail(t: &Target) -> String {
    let major = name_major(t).map(|(_, m)| m).unwrap_or_default();
    match (t.status, ch_rows::port(t, Protocol::Postgres)) {
        (Status::Running, Some(p)) => format!("pg{major} · :{p}"),
        _ => format!("pg{major}"),
    }
}

/// One Postgres marker everywhere a Postgres row is drawn (sidebar and Fleet, FU-11 item 4): the
/// `pgNN` detail when the row shows it, else the `PG` chip.
pub fn needs_pg_chip(detail: &str) -> bool {
    let d = detail.strip_prefix("pg").unwrap_or("");
    !d.starts_with(|c: char| c.is_ascii_digit())
}

/// The detail a row shows: the job's step, `Docker?` while Docker is down, else [`detail`].
pub fn detail_at(s: &AppState, t: &Target) -> String {
    if let Some(o) = ch_rows::job_overlay(s, &t.id) {
        return o.label;
    }
    match ch_rows::project_of(t) {
        Some(p) if docker_down(s, p) => DOCKER_DETAIL.to_owned(),
        _ => detail(t),
    }
}

/// The sidebar row's detail: [`detail_at`], but while Docker is down the last-known version
/// stays, so two instances read apart (FU-18 23): `pg17 · Docker?`.
pub fn sidebar_detail(s: &AppState, t: &Target) -> String {
    let d = detail_at(s, t);
    match name_major(t) {
        Some((_, major)) if d == DOCKER_DETAIL && !major.is_empty() => {
            format!("pg{major} · {DOCKER_DETAIL}")
        }
        _ => d,
    }
}

/// The project's Postgres targets in WB-012's order.
pub fn in_project<'a>(s: &'a AppState, project: &Path) -> Vec<&'a Target> {
    let mut v: Vec<&Target> = s
        .inventory
        .store
        .iter()
        .filter(|t| t.kind == Engine::Postgres && ch_rows::project_of(t) == Some(project))
        .collect();
    ch_rows::sort(&mut v);
    v
}

fn selected(s: &AppState, id: &str) -> bool {
    matches!(&s.shell.selection, Selection::Item { feature, id: i } if *feature == FEATURE_ID && i == id)
}

/// Selecting a row of an open project that isn't active activates it (as WB-012's rows do).
fn activate_project_of(s: &mut AppState, id: &TargetId) {
    let Some(path) = s
        .inventory
        .store
        .get(id)
        .and_then(ch_rows::project_of)
        .map(Path::to_owned)
    else {
        return;
    };
    let Some(p) = s.projects.projects.by_path(&path).map(|p| p.id.clone()) else {
        return;
    };
    if s.projects.active().map(|a| &a.id) != Some(&p) {
        crate::features::projects::activate(s, &p);
    }
}

/// A Postgres row; the project's last one is followed by the Docker row while Docker is down.
fn pg_row(s: &AppState, t: &Target, _ctx: &RowCtx, vcx: &mut ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let key = row_key(&t.id);
    let sel_id = t.id.key();
    let is_sel = selected(s, &sel_id);
    let busy = ch_rows::job_overlay(s, &t.id).is_some();
    let st = status(s, t);
    // A running job shows as the shared transition dot, pulsing, not a trailing spinner (FU-11
    // item 15).
    let (hue, pulse) = if busy {
        (crate::theme::StatusHue::Transition, true)
    } else {
        ch_rows::status_hue(st)
    };
    let dot = theme::status_dot(th.t, hue, pulse).key(format!("{key}/dot"));
    let detail = sidebar_detail(s, t);
    let chip = needs_pg_chip(&detail);
    let mut r = SidebarRow::new(t.display_name.clone())
        .avatar(dot)
        .detail(detail)
        .selected(is_sel);
    if chip {
        r = r.badge("PG");
    }
    if let Some(b) = badge::row_badge(&key, t.env.as_ref(), th) {
        r = r.trailing(row().gap(4.0).center_y().child(b));
    } else if let Some(sg) = suggest_ui::row_suggestion(s, vcx, &key, t) {
        r = r.trailing(row().gap(4.0).center_y().child(sg));
    }
    let project = ch_rows::project_of(t).map(Path::to_owned);
    let down = project.as_deref().is_some_and(|p| docker_down(s, p));
    let word = if down && !busy {
        DOCKER_REASON
    } else {
        ch_rows::status_word(st)
    };
    let (on_sel, on_menu) = (t.id.clone(), t.id.clone());
    r = r.on_select(move |s: &mut AppState, _: &mut Tx| {
        select(s, on_sel.key());
        activate_project_of(s, &on_sel);
    });
    let mut el = shell::sidebar_row(th, r.build(k), is_sel)
        .key(key)
        .description(format!("{word} · {} · Postgres", t.display_name))
        .on_secondary_press(move |s: &mut AppState, press: PointerPress, tx: &mut Tx| {
            select(s, on_menu.key());
            s.local_postgres.menu = Some(MenuOpen {
                target: on_menu.clone(),
                at: Some(press),
            });
            tx.wake_after(Duration::ZERO);
        });
    let stale = project.as_deref().is_some_and(|p| {
        !down
            && matches!(
                s.inventory.store.health(&scope(p)),
                ScopeHealth::Stale { .. }
            )
    });
    if stale {
        el = el.opacity(crate::features::local_servers::sections::DIMMED);
    }
    let Some(p) = project.filter(|p| down && in_project(s, p).last().map(|l| &l.id) == Some(&t.id))
    else {
        return el;
    };
    col().w_full().child(el).child(docker_row(s, &p, vcx))
}

/// "Docker isn't running" with Retry; selecting it shows chctl's message in the inspector.
fn docker_row(s: &AppState, project: &Path, vcx: &ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let key = docker_key(project);
    let id = docker_id(project);
    let is_sel = selected(s, &id);
    let retry_kind = wb_core::RefreshKind::LocalProject(project.to_owned());
    let retry = Button::new("Retry")
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
            s.inventory.scheduler.refresh_now(&retry_kind);
            tx.wake_after(Duration::ZERO);
        })
        .build(k)
        .key(format!("{key}/retry"));
    let dot = theme::status_dot(th.t, theme::StatusHue::Failed, false).key(format!("{key}/dot"));
    let r = SidebarRow::new("Docker isn't running")
        .avatar(dot)
        .trailing(row().gap(2.0).center_y().child(retry))
        .selected(is_sel)
        .on_select(move |s: &mut AppState, _: &mut Tx| select(s, id.clone()))
        .build(k);
    shell::sidebar_row(th, r, is_sel)
        .key(key)
        .role("listitem")
        .label("Docker isn't running")
        .description("Postgres instances can't be checked until Docker runs")
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use std::path::PathBuf;

    use wb_chctl::models::local_servers::ServerList;
    use wb_core::map;

    use super::*;

    fn acme() -> PathBuf {
        PathBuf::from("/fixture/acme")
    }

    fn mixed() -> Vec<Target> {
        let p = wb_chctl::fake::fixtures_dir()
            .join("chctl")
            .join("local-postgres-list.mixed.json");
        let l: ServerList = wb_chctl::decode(&std::fs::read_to_string(p).unwrap()).unwrap();
        map::local(&acme(), &l, 0.0)
    }

    #[test]
    fn one_name_two_majors_are_two_rows_with_their_details() {
        let ts = mixed();
        assert_eq!(ts.len(), 2);
        let keys: Vec<String> = ts.iter().map(|t| row_key(&t.id)).collect();
        assert_ne!(keys[0], keys[1]);
        let mut by: Vec<(String, String)> = ts
            .iter()
            .map(|t| (name_major(t).unwrap().1, detail(t)))
            .collect();
        by.sort();
        assert_eq!(
            by,
            [
                ("17".to_owned(), "pg17".to_owned()),
                ("18".to_owned(), "pg18 · :5433".to_owned())
            ]
        );
        assert!(ts.iter().all(|t| t.display_name == "default"));
    }
}
