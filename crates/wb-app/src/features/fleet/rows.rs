//! A card's rows (WB-023): status dot, name, `PG` for Postgres, env badge, short version,
//! detail; plus the "Checking…" and "Couldn't refresh" rows and the header's status counts.
//! See [`cards`](super::cards) for what each column says.

use std::time::Duration;

use rune::{El, Tx, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, SidebarRow};
use wb_core::remotes::{HealthState, row_detail, uptime_text};
use wb_core::{
    Engine, Location, Protocol, RefreshKind, Scope, ScopeHealth, Status, Target, TargetId,
};

use crate::feature::{Selection, ViewCtx};
use crate::features::env_tags::{badge, suggest_ui};
use crate::features::{cloud_services, local_postgres, local_servers};
use crate::shell;
use crate::state::AppState;
use crate::theme::{self, StatusHue};

use super::cards::{open_target, select_target};

/// A stale card's rows (the sidebar's dimming).
const DIMMED: f32 = local_servers::sections::DIMMED;

/// The status a Fleet row shows and counts: the sidebar's (a local Postgres row is unknown while
/// Docker is down, FU-11), else the target's.
pub fn shown_status(s: &AppState, t: &Target) -> Status {
    match t.id {
        TargetId::LocalPostgres { .. } => local_postgres::rows::status(s, t),
        _ => t.status,
    }
}

/// Whether the list `t` came from failed its last refresh (its sidebar rows are dimmed): a
/// Postgres list, which the card's own stale row (the ClickHouse list) doesn't cover.
pub fn source_stale(s: &AppState, t: &Target) -> bool {
    let scope = match &t.id {
        TargetId::CloudPostgres { org, .. } => Scope::CloudPostgresOrg(org.clone()),
        TargetId::LocalPostgres { project, .. } => local_postgres::rows::scope(project),
        _ => return false,
    };
    matches!(s.inventory.store.health(&scope), ScopeHealth::Stale { .. })
}

/// Whether `t` is a hibernating Cloud target: unknown in the status vocabulary (its glyph stays
/// `?`), but counted as "hibernating", not "unknown" (FU-17).
pub fn hibernating(t: &Target) -> bool {
    t.facts
        .cloud_state
        .as_deref()
        .or(t.facts.raw_state.as_deref())
        .is_some_and(|w| w.eq_ignore_ascii_case("hibernating"))
}

/// `["3 running", "1 stopped"]`, in a fixed status order, by [`shown_status`]; hibernating
/// rows count as "hibernating", before "unknown".
pub fn counts(s: &AppState, rows: &[&Target]) -> Vec<String> {
    const ORDER: [Status; 11] = [
        Status::Running,
        Status::Idle,
        Status::Starting,
        Status::Awaking,
        Status::Provisioning,
        Status::Stopping,
        Status::Stopped,
        Status::Degraded,
        Status::Failed,
        Status::Unreachable,
        Status::Unknown,
    ];
    let mut out: Vec<String> = Vec::new();
    for st in ORDER {
        let of = |t: &&&Target| shown_status(s, t) == st;
        if st == Status::Unknown {
            let h = rows.iter().filter(of).filter(|t| hibernating(t)).count();
            if h > 0 {
                out.push(format!("{h} hibernating"));
            }
        }
        let n = rows
            .iter()
            .filter(of)
            .filter(|t| st != Status::Unknown || !hibernating(t))
            .count();
        if n > 0 {
            out.push(format!("{n} {}", super::state_word(st)));
        }
    }
    out
}

/// `25.8.1.8909` → `25.8`.
fn short_version(v: &str) -> String {
    local_servers::rows::short_version(v)
}

/// `17-alpine` → `pg17`.
fn pg_word(v: &str) -> String {
    let digits: String = v
        .strip_prefix("postgres:")
        .unwrap_or(v)
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    if digits.is_empty() {
        String::new()
    } else {
        format!("pg{digits}")
    }
}

/// "8 GiB" or "8–16 GiB".
fn memory(min: f64, max: f64) -> String {
    let n = |x: f64| {
        if x.fract() == 0.0 {
            format!("{x:.0}")
        } else {
            format!("{x}")
        }
    };
    if (min - max).abs() < f64::EPSILON {
        format!("{} GiB", n(min))
    } else {
        format!("{}–{} GiB", n(min), n(max))
    }
}

/// The short version column: running ClickHouse only.
pub fn version_of(t: &Target) -> String {
    if t.status != Status::Running || t.kind == Engine::Postgres {
        return String::new();
    }
    t.version.as_deref().map(short_version).unwrap_or_default()
}

/// The detail column (see the module docs). `health` is a remote's probe state.
pub fn detail_of(t: &Target, health: Option<&HealthState>, now: std::time::SystemTime) -> String {
    if let Some(h) = health {
        return match h {
            HealthState::Ok { uptime, .. } => {
                let up = uptime_text(*uptime);
                let mut words = up.split(' ');
                match (words.next(), words.next()) {
                    (Some(n), Some(unit)) => format!("up {n} {unit}"),
                    _ => format!("up {up}"),
                }
            }
            HealthState::Unknown => String::new(),
            other => row_detail(other, now),
        };
    }
    if t.status != Status::Running {
        return match t.status {
            Status::Degraded => t
                .facts
                .cloud_state
                .clone()
                .unwrap_or_else(|| "degraded".to_owned()),
            Status::Unknown => t.facts.raw_state.clone().unwrap_or_default(),
            st => super::state_word(st).to_owned(),
        };
    }
    if t.kind == Engine::Postgres {
        return t.version.as_deref().map(pg_word).unwrap_or_default();
    }
    match &t.location {
        Location::Local { .. } => local_servers::rows::port(t, Protocol::Http)
            .map(|p| format!(":{p}"))
            .unwrap_or_default(),
        Location::Cloud { .. } => {
            let mem = t.facts.memory_gb.map(|(a, b)| memory(a, b));
            match (t.facts.replicas, mem) {
                (Some(r), Some(m)) => format!("{r} × {m}"),
                (None, Some(m)) => m,
                (Some(r), None) => format!("{r} replicas"),
                (None, None) => String::new(),
            }
        }
        Location::Remote { .. } => String::new(),
    }
}

/// `fleet/card/<card>/row/<target key>`.
pub fn row_key(card: &str, id: &TargetId) -> String {
    format!("fleet/card/{card}/row/{}", id.key())
}

fn is_selected(s: &AppState, id: &TargetId) -> bool {
    matches!(&s.shell.selection, Selection::Item { id: i, .. } if *i == id.key())
}

/// The estimated width of `name` in the row font, so the name keeps its width before the
/// detail gives way (FU-08: names win).
fn name_floor(name: &str) -> f32 {
    (name.chars().count() as f32 * 7.0 + 2.0).min(150.0)
}

/// The kit sidebar's indent per level, so a nested row lines up with the sidebar's.
pub const INDENT: f32 = 16.0;

/// A faint group heading inside a card ("Read replicas", as the sidebar's group).
pub(super) fn group_row(card: &str, label: &str, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    row()
        .key(format!(
            "fleet/card/{card}/group/{}",
            label.to_lowercase().replace(' ', "-")
        ))
        .role("heading")
        .label(label.to_owned())
        .w_full()
        .h(24.0)
        .px(8.0)
        .center_y()
        .child(
            text(label.to_owned())
                .font(k.ty.small_medium)
                .color(k.c.text_muted)
                .a11y_hidden(),
        )
}

pub(super) fn target_row(
    s: &AppState,
    card: &str,
    t: &Target,
    depth: u8,
    dim: bool,
    vcx: &mut ViewCtx<'_>,
) -> El {
    let th = vcx.th;
    let k = th.kit;
    let key = row_key(card, &t.id);
    let sel = is_selected(s, &t.id);
    let overlay = match t.location {
        Location::Local { .. } => local_servers::rows::job_overlay(s, &t.id),
        _ => None,
    };
    let status = local_servers::rows::row_status(t, overlay.as_ref());
    let health = match &t.id {
        TargetId::Remote { id } => Some(s.remotes.probes.health(*id)),
        _ => None,
    };
    let detail = match (&overlay, &t.id) {
        (Some(o), _) => o.label.clone(),
        // The sidebar's detail: `pg18 · :5432` running, `Docker?` while Docker is down.
        (None, TargetId::LocalPostgres { .. }) => local_postgres::rows::detail_at(s, t),
        (None, _) => detail_of(t, health, super::wall_now(s)),
    };
    let status = if overlay.is_none() {
        shown_status(s, t)
    } else {
        status
    };
    let (hue, pulse) = local_servers::rows::status_hue(status);
    let version = if overlay.is_some() {
        String::new()
    } else {
        version_of(t)
    };
    let ink = if sel { k.c.text_base } else { k.c.text_muted };
    let name = text(t.display_name.clone())
        .key("name")
        .font(k.ty.ui)
        .color(ink)
        .truncate()
        .help_when_truncated(t.display_name.clone())
        .shrink()
        .min_w(name_floor(&t.display_name))
        .a11y_hidden();
    let mut r = row()
        .key(key.clone())
        .role("listitem")
        .label(t.display_name.clone())
        .description(row_said(t, status, &detail))
        .w_full()
        .h(28.0)
        .pl(8.0 + INDENT * f32::from(depth))
        .pr(8.0)
        .gap(6.0)
        .center_y()
        .radius(k.radius.md)
        .child(
            row()
                .size(16.0, 16.0)
                .center()
                .child(theme::status_dot(th.t, hue, pulse))
                .key(format!("{key}/dot")),
        )
        .child(name);
    // One Postgres marker, the sidebar's rule: the `pg17` detail, else the PG chip.
    if t.kind == Engine::Postgres && crate::features::local_postgres::rows::needs_pg_chip(&detail) {
        r = r.child(pg_badge(k));
    }
    if let Some(b) = badge::row_badge(&key, t.env.as_ref(), th) {
        r = r.child(b);
    } else if let Some(sg) = suggest_ui::row_suggestion(s, vcx, &key, t) {
        // The sidebar's dashed suggestion, so "n targets look like prod" can be traced (FU-17).
        r = r.child(sg);
    }
    r = r.child(el().grow(1.0).min_w(0.0));
    if !version.is_empty() {
        r = r.child(
            text(version)
                .key("version")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .a11y_hidden(),
        );
    }
    if !detail.is_empty() {
        r = r.child(
            text(detail)
                .key("detail")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .truncate()
                .shrink()
                .a11y_hidden(),
        );
    }
    let (on_sel, on_open) = (t.id.clone(), t.id.clone());
    r = r
        .on_press(move |s: &mut AppState| select_target(s, &on_sel))
        .on_double_press_tx(move |s: &mut AppState, tx: &mut Tx| open_target(s, &on_open, tx));
    let r = if sel {
        k.interactive(r).fill(k.c.pressed)
    } else {
        k.interactive(r)
    };
    let el = shell::sidebar_row(th, r, sel);
    if dim { el.opacity(DIMMED) } else { el }
}

pub(super) fn loading_row(card: &str, line: &str, vcx: &ViewCtx<'_>) -> El {
    let th = vcx.th;
    let key = format!("fleet/card/{card}/loading");
    let dot = theme::status_dot(th.t, StatusHue::Unknown, false);
    let r = SidebarRow::new(line).avatar(dot).build(th.kit);
    shell::sidebar_row(th, r, false).key(key).opacity(0.8)
}

pub(super) fn stale_row(
    s: &AppState,
    card: &str,
    slug: &str,
    (since, code, retry, command): &(f64, String, RefreshKind, String),
    vcx: &ViewCtx<'_>,
) -> El {
    let th = vcx.th;
    let k = th.kit;
    let age = cloud_services::overview::age(s.fleet.now - since);
    let key = format!("fleet/card/{card}/{slug}");
    let kind = retry.clone();
    let retry_b = Button::new("Retry")
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
            s.inventory.scheduler.refresh_now(&kind);
            tx.wake_after(Duration::ZERO);
        })
        .build(k)
        .key(format!("{key}/retry"));
    let cmd = command.clone();
    let copy = IconButton::new(k.glyph.copy)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("Copy command")
        .help("Copy command")
        .on_press_tx(move |_: &mut AppState, tx: &mut Tx| tx.copy(cmd.clone()))
        .build(k)
        .key(format!("{key}/copy"));
    let label = format!("Couldn't refresh · {age}");
    let r = shell::refresh_failed_row(th, &age)
        .trailing(row().gap(2.0).center_y().child(retry_b).child(copy))
        .build(k);
    shell::sidebar_row(th, r, false)
        .key(key)
        .role("listitem")
        .label(label.clone())
        .description(format!("{label} ({code})"))
}

/// What a row says to assistive tech: the state, the detail, and `PG` for Postgres.
fn row_said(t: &Target, status: Status, detail: &str) -> String {
    let pg = if t.kind == Engine::Postgres {
        " · PG"
    } else {
        ""
    };
    format!("{} · {detail}{pg}", super::state_word(status))
}

/// The sidebar's `PG` pill (WB-015/WB-017 rows), so a Postgres row reads apart from a
/// ClickHouse row of the same name.
fn pg_badge(k: &rune_kit::Kit) -> El {
    row()
        .key("pg")
        .a11y_hidden()
        .h(16.0)
        .px(5.0)
        .center()
        .radius(8.0)
        .fill(k.c.layer_03)
        .child(text("PG").font(k.ty.small_medium).color(k.c.text_muted))
}
