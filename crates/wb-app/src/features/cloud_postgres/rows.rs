//! The Postgres rows of an organization's sidebar section (WB-017's `ORG_ROWS` hook), after its
//! ClickHouse rows, and the inspector for a selected one.
//!
//! - Primaries by name, each followed by the replicas the app has a recorded link for (depth 1).
//! - The Cloud API reports no link from a replica to its primary, so every other replica sits in
//!   a "Read replicas" group at the end of the org ("replica · primary unknown"); the inspector
//!   says why.
//! - A stale Postgres list keeps its rows, dimmed, with a "Couldn't refresh Postgres" row.

use std::time::Duration;

use rune::{El, Tx, col, row, text};
use rune_kit::shell::RowStatus;
use rune_kit::{Button, ButtonVariant, ControlSize, SidebarHeader, SidebarRow};
use wb_core::{Location, Scope, ScopeHealth, Target, TargetId};

use super::{FEATURE_ID, actions, page, source, status};
use crate::feature::{Inspector, Selection, ViewCtx};
use crate::features::cloud_services::{overview, rows as ch_rows};
use crate::features::env_tags::{badge, suggest_ui};
use crate::shell;
use crate::state::AppState;
use crate::theme;

/// `cloud_postgres/row/<target key>`.
pub fn row_key(id: &TargetId) -> String {
    format!("cloud_postgres/row/{}", id.key())
}

/// `cloud_postgres/replicas/<org>`.
pub fn replicas_key(org: &str) -> String {
    format!("cloud_postgres/replicas/{}", ch_rows::org_key(org))
}

fn stale_key(org: &str) -> String {
    format!("cloud_postgres/stale/{}", ch_rows::org_key(org))
}

/// Where a row sits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// A primary (or a service that doesn't say), at depth 0.
    Primary,
    /// A replica under its recorded primary, at depth 1.
    Linked,
    /// A replica in the "Read replicas" group.
    Unlinked,
}

/// The Postgres services of `org` in sidebar order, with where each sits.
pub fn ordered<'a>(
    targets: impl Iterator<Item = &'a Target>,
    org: &str,
    replica_of: &std::collections::BTreeMap<String, String>,
) -> Vec<(Place, &'a Target)> {
    let scope = Scope::CloudPostgresOrg(org.to_owned());
    let mut mine: Vec<&Target> = targets.filter(|t| scope.contains(t)).collect();
    mine.sort_by(|a, b| {
        (a.display_name.as_str(), a.id.key()).cmp(&(b.display_name.as_str(), b.id.key()))
    });
    let id_of = |t: &Target| match &t.id {
        TargetId::CloudPostgres { id, .. } => id.clone(),
        _ => String::new(),
    };
    let primaries: Vec<&Target> = mine
        .iter()
        .copied()
        .filter(|t| !status::is_replica(t))
        .collect();
    let primary_ids: Vec<String> = primaries.iter().map(|t| id_of(t)).collect();
    let linked = |t: &Target| -> Option<String> {
        let p = replica_of.get(&id_of(t))?;
        primary_ids.contains(p).then(|| p.clone())
    };
    let mut out = Vec::with_capacity(mine.len());
    for p in &primaries {
        out.push((Place::Primary, *p));
        let pid = id_of(p);
        for r in mine.iter().filter(|t| status::is_replica(t)) {
            if linked(r).as_deref() == Some(pid.as_str()) {
                out.push((Place::Linked, *r));
            }
        }
    }
    for r in mine.iter().filter(|t| status::is_replica(t)) {
        if linked(r).is_none() {
            out.push((Place::Unlinked, *r));
        }
    }
    out
}

fn is_selected(s: &AppState, id: &str) -> bool {
    matches!(&s.shell.selection, Selection::Item { feature, id: i } if *feature == FEATURE_ID && i == id)
}

fn select_id(s: &mut AppState, id: String) {
    s.shell.selection = Selection::Item {
        feature: FEATURE_ID,
        id,
    };
}

/// WB-017's org-section hook: how many Postgres services `org` has, and their rows.
pub fn org_rows(s: &AppState, org: &str, vcx: &mut ViewCtx<'_>) -> (usize, Vec<El>) {
    let list = ordered(s.inventory.store.iter(), org, &s.cloud_postgres.replica_of);
    let health = s
        .inventory
        .store
        .health(&Scope::CloudPostgresOrg(org.to_owned()));
    let stale = matches!(health, ScopeHealth::Stale { .. });
    let mut out = Vec::new();
    let unlinked = list.iter().filter(|(p, _)| *p == Place::Unlinked).count();
    let mut header_done = false;
    for (place, t) in &list {
        if *place == Place::Unlinked && !header_done {
            header_done = true;
            let k = vcx.th.kit;
            let key = replicas_key(org);
            let sel_id = format!("replicas:{org}");
            let header = SidebarHeader::new("Read replicas")
                .count(unlinked)
                .build(k)
                .key(key.clone());
            let el = row()
                .key(format!("{key}/group"))
                .w_full()
                .child(header)
                .on_press(move |s: &mut AppState| select_id(s, sel_id.clone()));
            out.push(if stale { el.opacity(0.55) } else { el });
        }
        out.push(row_el(s, *place, t, stale, vcx));
    }
    if let ScopeHealth::Stale { since, code } = &health {
        out.push(stale_row(s, org, *since, code, vcx));
    }
    (list.len(), out)
}

fn row_el(s: &AppState, place: Place, t: &Target, stale: bool, vcx: &mut ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let key = row_key(&t.id);
    let is_sel = is_selected(s, &t.id.key());
    let (hue, pulse) = ch_rows::status_hue(t);
    let detail = match place {
        Place::Primary => status::row_detail(t),
        Place::Linked => status::replica_detail(t, true),
        Place::Unlinked => status::replica_detail(t, false),
    };
    // The "Read replicas" header groups the unlinked ones; a linked one sits under its primary.
    let depth = if place == Place::Linked { 1 } else { 0 };
    let mut r = SidebarRow::new(t.display_name.clone())
        .avatar(theme::status_dot(th.t, hue, pulse))
        .depth(depth)
        .selected(is_sel);
    let env = badge::row_badge(&key, t.env.as_ref(), th)
        .or_else(|| suggest_ui::row_suggestion(s, vcx, &key, t));
    let busy = status::transitional(t) || actions::job_running(s, &t.id);
    // A row in the "Read replicas" group has no indent and the longest detail, so its detail
    // truncates before the name does: the header and the inspector already say what it means.
    let shrink_detail = place == Place::Unlinked && !detail.is_empty();
    if shrink_detail {
        r = r.trailing(trailing_detail(k, &detail, env));
    } else {
        r = r.detail(detail.clone()).badge("PG");
        if let Some(e) = env {
            r = r.trailing(e);
        }
    }
    if busy {
        r = r.status(RowStatus::Busy);
    }
    let (on_sel, on_dbl) = (t.id.clone(), t.id.clone());
    r = r
        .on_select(move |s: &mut AppState, tx: &mut Tx| {
            if is_selected(s, &on_sel.key()) {
                page::open(s, &on_sel);
                tx.wake_after(Duration::ZERO);
            } else {
                select_id(s, on_sel.key());
            }
        })
        .on_double_click(move |s: &mut AppState, tx: &mut Tx| {
            select_id(s, on_dbl.key());
            page::open(s, &on_dbl);
            tx.wake_after(Duration::ZERO);
        });
    let mut built = r.build(k);
    if shrink_detail {
        // What the kit row says when it draws the detail and badge itself.
        let mut said = vec![detail.as_str(), "PG"];
        if busy {
            said.push("Working");
        }
        built = built.description(said.join(", "));
    }
    let mut el = shell::sidebar_row(th, built, is_sel).key(key);
    if stale {
        el = el.opacity(0.55);
    }
    el
}

/// The detail, the `PG` badge and the env tag as one trailing group whose detail truncates.
/// Its width is capped so the name keeps the larger share of a narrow sidebar.
fn trailing_detail(k: &rune_kit::Kit, detail: &str, env: Option<El>) -> El {
    let c = &k.c;
    let badge = row()
        .a11y_hidden()
        .key("badge")
        .h(16.0)
        .px(5.0)
        .center()
        .radius(8.0)
        .fill(c.layer_03)
        .child(text("PG").font(k.ty.small_medium).color(c.text_muted));
    row()
        .key("trailing")
        .gap(6.0)
        .center_y()
        .shrink()
        .child(
            text(detail.to_owned())
                .key("detail")
                .font(k.ty.small)
                .color(c.text_faint)
                .truncate()
                .shrink()
                .max_w(DETAIL_MAX_W)
                .a11y_hidden(),
        )
        .child(badge)
        .children(env)
}

/// The widest a "Read replicas" row's detail gets before it truncates.
const DETAIL_MAX_W: f32 = 32.0;

fn stale_row(s: &AppState, org: &str, since: f64, code: &str, vcx: &ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let age = overview::age(s.cloud_postgres.now - since);
    let retry_org = org.to_owned();
    let retry = Button::new("Retry")
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
            s.inventory.scheduler.refresh_now(&source::kind(&retry_org));
            tx.wake_after(Duration::ZERO);
        })
        .build(k)
        .key(format!("{}/retry", stale_key(org)));
    let label = format!("Couldn't refresh Postgres · {age}");
    let r = SidebarRow::new(label.clone()).trailing(retry).build(k);
    shell::sidebar_row(th, r, false)
        .key(stale_key(org))
        .role("listitem")
        .description(format!("{label} ({code})"))
}

/// The inspector for a selected Postgres row or the "Read replicas" group.
pub fn inspect(s: &AppState, sel: &Selection, vcx: &mut ViewCtx<'_>) -> Option<Inspector> {
    let Selection::Item { id, .. } = sel else {
        return None;
    };
    let k = vcx.th.kit;
    let line = |s: String| text(s).font(k.ty.ui).color(k.c.text_base).wrap();
    let muted = |s: String| text(s).font(k.ty.ui).color(k.c.text_muted).wrap();
    if let Some(org) = id.strip_prefix("replicas:") {
        return Some(Inspector {
            title: "Read replicas".to_owned(),
            body: col()
                .key("cloud_postgres/inspector")
                .w_full()
                .gap(8.0)
                .child(line(REPLICA_WHY.to_owned())),
            commands: vec![source::command(&source::list_args(org))],
        });
    }
    let tid = TargetId::from_key(id)?;
    let TargetId::CloudPostgres { org, id: pg } = &tid else {
        return None;
    };
    let t = s.inventory.store.get(&tid)?;
    let mut body = col().key("cloud_postgres/inspector").w_full().gap(8.0);
    if let Location::Cloud { provider, region } = &t.location {
        body = body.child(line(format!("Postgres · {provider} · {region}")));
    }
    let (hue, pulse) = ch_rows::status_hue(t);
    let st = status::state(t);
    let st = if st.is_empty() { "unknown" } else { st };
    let mut status_row = row()
        .gap(6.0)
        .center_y()
        .child(theme::status_dot(vcx.th.t, hue, pulse))
        .child(line(match &t.version {
            Some(v) => format!("{st} · Postgres {v}"),
            None => st.to_owned(),
        }));
    if let Some(b) = badge::env_badge(t.env.as_ref(), vcx.th) {
        status_row = status_row.child(b);
    }
    body = body.child(status_row);
    if let Some(size) = &t.facts.profile {
        body = body.child(line(format!("Size {size}")));
    }
    if status::is_replica(t) {
        let linked = s.cloud_postgres.replica_of.contains_key(pg);
        body = body.child(line("Read replica".to_owned()));
        if !linked {
            body = body.child(muted(REPLICA_WHY.to_owned()));
        }
    }
    if let Some(msg) = s.cloud_postgres.delete_errors.get(&tid.key()) {
        body = body.child(
            col()
                .key("cloud_postgres/inspector/delete-error")
                .role("alert")
                .label(msg.clone())
                .w_full()
                .padding(8.0)
                .radius(6.0)
                .fill(k.c.danger.bg)
                .border(1.0, k.c.danger.border)
                .child(
                    text(format!("Delete failed: {msg}"))
                        .font(k.ty.ui)
                        .color(k.c.danger.fg)
                        .wrap()
                        .a11y_hidden(),
                ),
        );
    }
    let open_id = tid.clone();
    let mut buttons = row()
        .key("cloud_postgres/inspector/actions")
        .w_full()
        .gap(6.0)
        .flex_wrap()
        .child(
            Button::new("Open")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                    page::open(s, &open_id);
                    tx.wake_after(Duration::ZERO);
                })
                .build(k)
                .key("cloud_postgres/inspector/open"),
        );
    for b in actions::buttons(s, &tid, "cloud_postgres/inspector", vcx) {
        buttons = buttons.child(b);
    }
    body = body.child(buttons);
    Some(Inspector {
        title: t.display_name.clone(),
        body,
        commands: vec![
            source::command(&source::get_args(org, pg)),
            source::command(&source::list_args(org)),
        ],
    })
}

/// Why replicas sit apart.
pub const REPLICA_WHY: &str = "ClickHouse Cloud reports which services are read replicas but \
     not which primary each one follows, so replicas the app didn't create are listed here.";
