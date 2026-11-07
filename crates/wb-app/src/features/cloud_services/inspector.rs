//! The inspector for a selected service row: provider · region, status · version, replicas ·
//! memory, idle, the HTTPS endpoint, Open and the registered actions, and the `service get`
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

/// One "Label  value" line of the inspector grid: the local servers' layout (FU-05 #10), which
/// every target inspector uses (Cloud ClickHouse, Cloud Postgres, Remote).
pub fn field(vcx: &ViewCtx<'_>, key: String, label: &str, value: El) -> El {
    let k = vcx.th.kit;
    row()
        .key(key)
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            text(label.to_owned())
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .w(72.0),
        )
        .child(value)
}

/// A grid value: selectable, truncated.
pub fn value(vcx: &ViewCtx<'_>, v: impl Into<String>) -> El {
    let k = vcx.th.kit;
    text(v.into())
        .font(k.ty.ui)
        .color(k.c.text_base)
        .selectable(true)
        .selection_color(k.selection())
        .truncate()
        .shrink()
}

/// A grid value in mono (a URL, a host): truncated, the whole of it in the tooltip.
pub fn mono_value(vcx: &ViewCtx<'_>, v: impl Into<String>) -> El {
    let k = vcx.th.kit;
    let v = v.into();
    text(v.clone())
        .font(k.ty.mono)
        .color(k.c.text_base)
        .selectable(true)
        .selection_color(k.selection())
        .truncate()
        .help_when_truncated(v)
        .shrink()
}

/// A status value: the 02-ux dot, the words, and the env badge.
pub fn status_value(
    vcx: &ViewCtx<'_>,
    hue: crate::theme::StatusHue,
    pulse: bool,
    words: String,
    env: Option<&wb_core::EnvTag>,
) -> El {
    let mut r = row()
        .gap(6.0)
        .center_y()
        .shrink()
        .child(theme::status_dot(vcx.th.t, hue, pulse))
        .child(value(vcx, words));
    if let Some(b) = badge::env_badge(env, vcx.th) {
        r = r.child(b);
    }
    r
}

/// The inspector's action row: one wrapping row, one gap.
pub fn action_row(key: &str, buttons: impl IntoIterator<Item = El>) -> El {
    row()
        .key(key.to_owned())
        .w_full()
        .gap(6.0)
        .flex_wrap()
        .children(buttons)
}

/// The label/value grid for a Cloud service.
pub fn grid(t: &Target, vcx: &ViewCtx<'_>) -> El {
    let f = |key: &str| format!("cloud_services/inspector/{key}");
    let mut body = col().key("cloud_services/inspector").w_full().gap(8.0);
    let (hue, pulse) = rows::status_hue(t);
    let state = t
        .facts
        .cloud_state
        .clone()
        .unwrap_or_else(|| "unknown".to_owned());
    body = body.child(field(
        vcx,
        f("status"),
        "Status",
        status_value(vcx, hue, pulse, state, t.env.as_ref()),
    ));
    if let Some(v) = &t.version {
        body = body.child(field(vcx, f("version"), "Version", value(vcx, v.clone())));
    }
    if let Location::Cloud { provider, region } = &t.location {
        body = body.child(field(
            vcx,
            f("location"),
            "Location",
            value(vcx, format!("{provider} · {region}")),
        ));
    }
    if let Some(l) = size_line(t) {
        body = body.child(field(vcx, f("size"), "Size", value(vcx, l)));
    }
    if let Some(l) = idle_line(t) {
        body = body.child(field(vcx, f("idle"), "Idle", value(vcx, l)));
    }
    if let Some(e) = t.endpoints.iter().find(|e| e.protocol == Protocol::Https) {
        body = body.child(field(
            vcx,
            f("endpoint"),
            "HTTPS",
            mono_value(vcx, format!("https://{}:{}", e.host, e.port))
                .key("cloud_services/inspector/https"),
        ));
    }
    body
}

/// Open (the service page).
pub fn open_button(vcx: &ViewCtx<'_>, tid: &TargetId) -> El {
    let open_id = tid.clone();
    Button::new("Open")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Small)
        .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
            page::open(s, &open_id);
            tx.wake_after(Duration::ZERO);
        })
        .build(vcx.th.kit)
        .key("cloud_services/inspector/open")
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
    let TargetId::CloudService { org, id: svc } = &tid else {
        return None;
    };
    let t = s.inventory.store.get(&tid)?;
    let k = vcx.th.kit;
    let mut buttons = vec![open_button(vcx, &tid)];
    for aid in page::HEADER_ACTIONS {
        let Some(a) = crate::action::find(aid) else {
            continue;
        };
        if (a.enabled)(s).is_err() {
            continue;
        }
        let run = a.run;
        buttons.push(
            Button::new(a.title)
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .on_press_tx(move |s: &mut AppState, tx| run(s, tx))
                .build(k)
                .key(format!("cloud_services/inspector/action/{}", a.id)),
        );
    }
    let body = col()
        .w_full()
        .gap(12.0)
        .child(grid(t, vcx))
        .child(action_row("cloud_services/inspector/actions", buttons));
    Some(Inspector {
        title: t.display_name.clone(),
        body,
        // One card, the read behind this inspector (FU-12 4).
        commands: vec![page::get_command(org, svc)],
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
