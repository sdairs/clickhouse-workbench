//! The inspector for a selected service row: provider · region, status · version, replicas ·
//! memory, idle, the HTTPS endpoint, Open and the registered actions, and the `service list`
//! command. A selected "Couldn't refresh" footer shows the failure instead.

use std::time::Duration;

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize};
use wb_core::{Location, Protocol, ScopeHealth, Target, TargetId};

use crate::feature::{Inspector, Selection, ViewCtx};
use crate::features::env_tags::badge;
use crate::state::AppState;
use crate::theme;

use super::overview::num;
use super::{FEATURE_ID, page, rows};

/// `cloud service list --org-id <org> --json`, as shown.
pub fn list_command(org: &str) -> String {
    format!("clickhousectl cloud service list --org-id {org} --json")
}

/// "3 replicas · 8–16 GiB".
pub fn size_line(t: &Target) -> Option<String> {
    let f = &t.facts;
    let reps = f
        .replicas
        .map(|n| format!("{n} replica{}", if n == 1 { "" } else { "s" }));
    let mem = f.memory_gb.map(|(lo, hi)| {
        if lo == hi {
            format!("{} GiB", num(lo))
        } else {
            format!("{}–{} GiB", num(lo), num(hi))
        }
    });
    let parts: Vec<String> = [reps, mem].into_iter().flatten().collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// "idle after 15 min" / "never idles".
pub fn idle_line(t: &Target) -> Option<String> {
    match (t.facts.idle_scaling, t.facts.idle_timeout_min) {
        (Some(true), Some(m)) => Some(format!("idle after {} min", num(m))),
        (Some(true), None) => Some("idles when unused".to_owned()),
        (Some(false), _) => Some("never idles".to_owned()),
        (None, _) => None,
    }
}

pub fn inspect(s: &AppState, sel: &Selection, vcx: &mut ViewCtx<'_>) -> Option<Inspector> {
    let Selection::Item { feature, id } = sel else {
        return None;
    };
    if *feature != FEATURE_ID {
        return None;
    }
    if let Some(org) = id.strip_prefix("stale:") {
        return Some(stale(s, org, vcx));
    }
    let tid = TargetId::from_key(id)?;
    let TargetId::CloudService { org, .. } = &tid else {
        return None;
    };
    let t = s.inventory.store.get(&tid)?;
    let k = vcx.th.kit;
    let line = |s: String| text(s).font(k.ty.ui).color(k.c.text_base).wrap();
    let mut body = col().key("cloud_services/inspector").w_full().gap(8.0);
    if let Location::Cloud { provider, region } = &t.location {
        body = body.child(line(format!("{provider} · {region}")));
    }
    let (hue, pulse) = rows::status_hue(t);
    let state = t
        .facts
        .cloud_state
        .clone()
        .unwrap_or_else(|| "unknown".to_owned());
    let status = match &t.version {
        Some(v) => format!("{state} · {v}"),
        None => state,
    };
    let mut status_row = row()
        .gap(6.0)
        .center_y()
        .child(theme::status_dot(vcx.th.t, hue, pulse))
        .child(line(status));
    if let Some(b) = badge::env_badge(t.env.as_ref(), vcx.th) {
        status_row = status_row.child(b);
    }
    body = body.child(status_row);
    for l in [size_line(t), idle_line(t)].into_iter().flatten() {
        body = body.child(line(l));
    }
    if let Some(e) = t.endpoints.iter().find(|e| e.protocol == Protocol::Https) {
        body = body.child(
            text(format!("https://{}:{}", e.host, e.port))
                .key("cloud_services/inspector/https")
                .font(k.ty.mono)
                .color(k.c.text_base)
                .selectable(true)
                .selection_color(k.selection())
                .truncate()
                .help_when_truncated(format!("https://{}:{}", e.host, e.port)),
        );
    }
    let open_id = tid.clone();
    let mut actions = row()
        .key("cloud_services/inspector/actions")
        .gap(6.0)
        .wrap()
        .child(
            Button::new("Open")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                    page::open(s, &open_id);
                    tx.wake_after(Duration::ZERO);
                })
                .build(k)
                .key("cloud_services/inspector/open"),
        );
    for aid in page::HEADER_ACTIONS {
        let Some(a) = crate::action::find(aid) else {
            continue;
        };
        if (a.enabled)(s).is_err() {
            continue;
        }
        let run = a.run;
        actions = actions.child(
            Button::new(a.title)
                .control_size(ControlSize::Small)
                .on_press_tx(move |s: &mut AppState, tx| run(s, tx))
                .build(k)
                .key(format!("cloud_services/inspector/action/{}", a.id)),
        );
    }
    body = body.child(actions);
    Some(Inspector {
        title: t.display_name.clone(),
        body,
        commands: vec![list_command(org)],
    })
}

fn stale(s: &AppState, org: &str, vcx: &ViewCtx<'_>) -> Inspector {
    let k = vcx.th.kit;
    let name = s
        .inventory
        .orgs
        .iter()
        .find(|o| o.id == org)
        .map_or(org.to_owned(), |o| o.name.clone());
    let health = s
        .inventory
        .store
        .health(&wb_core::Scope::CloudOrg(org.to_owned()));
    let msg: El = match health {
        ScopeHealth::Stale { since, code } => col()
            .key("cloud_services/inspector")
            .gap(6.0)
            .child(
                text(format!("The last service list failed: {code}"))
                    .font(k.ty.ui)
                    .color(k.c.text_base)
                    .wrap(),
            )
            .child(
                text(format!(
                    "Showing what it listed {}.",
                    super::overview::age(s.cloud_services.now - since)
                ))
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap(),
            ),
        _ => text("Refreshed").font(k.ty.ui).color(k.c.text_muted),
    };
    Inspector {
        title: format!("Cloud · {name}"),
        body: msg,
        commands: vec![list_command(org)],
    }
}
