//! The inspector for a selected service row: provider · region, status · version, replicas ×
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

/// "3 × 8–16 GiB": the Fleet rows' format, one size format everywhere (FU-18 28).
pub fn size_line(t: &Target) -> Option<String> {
    let f = &t.facts;
    let mem = f.memory_gb.map(|(lo, hi)| {
        if lo == hi {
            format!("{} GiB", num(lo))
        } else {
            format!("{}–{} GiB", num(lo), num(hi))
        }
    });
    match (f.replicas, mem) {
        (Some(n), Some(m)) => Some(format!("{n} × {m}")),
        (Some(n), None) => Some(format!("{n} replica{}", if n == 1 { "" } else { "s" })),
        (None, Some(m)) => Some(m),
        (None, None) => None,
    }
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
        // Wraps instead of cutting, with a copy button (FU-18 28).
        let url = format!("https://{}:{}", e.host, e.port);
        let k = vcx.th.kit;
        let copy_url = url.clone();
        body = body.child(field(
            vcx,
            f("endpoint"),
            "HTTPS",
            row()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(4.0)
                .items_start()
                .child(
                    // Break opportunities after its dots and slashes, so it wraps there.
                    text(url.replace('.', ".\u{200B}").replace('/', "/\u{200B}"))
                        .key("cloud_services/inspector/https")
                        .font(k.ty.mono)
                        .color(k.c.text_base)
                        .selectable(true)
                        .wrap()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .child(
                    rune_kit::IconButton::new(k.glyph.copy)
                        .variant(rune_kit::IconButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .label("Copy URL")
                        .help("Copy URL")
                        .on_press_tx(move |_: &mut AppState, tx: &mut Tx| tx.copy(copy_url.clone()))
                        .build(k)
                        .key("cloud_services/inspector/https/copy"),
                ),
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
    let scope = wb_core::Scope::CloudOrg(org.to_owned());
    let msg: El = match health {
        ScopeHealth::Stale { since, code } => {
            let message = s
                .inventory
                .store
                .last_error(&scope)
                .map(|e| e.message.clone());
            stale_note(
                s,
                vcx,
                "cloud_services/inspector",
                "Couldn't refresh the service list",
                message.as_deref(),
                &code,
                since,
                s.cloud_services.now,
            )
        }
        _ => text("Refreshed").font(k.ty.ui).color(k.c.text_muted),
    };
    Inspector {
        title: format!("Cloud · {name}"),
        body: msg,
        commands: vec![list_command(org)],
    }
}

/// The wall-clock "HH:MM" (UTC, as the Fleet shows times) of app time `since`, given that app
/// time `now` is the clock's now.
pub fn clock_at(s: &AppState, now: f64, since: f64) -> String {
    let back = std::time::Duration::from_secs_f64((now - since).max(0.0));
    let wall = crate::features::remotes::now(s)
        .checked_sub(back)
        .unwrap_or(std::time::UNIX_EPOCH);
    let hms = wb_core::command_log::utc_hms(wall);
    hms.get(..5).unwrap_or(&hms).to_owned()
}

/// A human line for a failure code when chctl gave no message.
pub fn code_message(code: &str) -> &'static str {
    match code {
        "transport" | "network_error" => "Couldn't reach ClickHouse Cloud",
        "timeout" => "clickhousectl took too long to answer",
        "io_error" => "Couldn't read the server list",
        "spawn" | "spawn_failed" => "Couldn't run clickhousectl",
        "decode" => "clickhousectl's answer couldn't be read",
        "rate_limited" => "ClickHouse Cloud is rate-limiting requests",
        _ => "The last refresh failed",
    }
}

/// A stale list's inspector note (FU-18 11), shared by Cloud services and local servers: a
/// heading, a human message, "Showing the last successful list (from HH:MM)", and the raw code
/// and message behind Details.
#[allow(clippy::too_many_arguments)]
pub fn stale_note(
    s: &AppState,
    vcx: &ViewCtx<'_>,
    key: &str,
    title: &str,
    message: Option<&str>,
    code: &str,
    since: f64,
    now: f64,
) -> El {
    let k = vcx.th.kit;
    let raw = message.map_or_else(|| code.to_owned(), |m| format!("{m} ({code})"));
    let (human, _) = message.map_or_else(
        || (code_message(code).to_owned(), None),
        crate::widgets::error_envelope::split_api,
    );
    // A bare code is no message: say what it means instead.
    let human = if human.trim().is_empty() || human == code {
        code_message(code).to_owned()
    } else {
        human
    };
    let open = s.cloud_services.stale_details.contains(key);
    let toggle_key = key.to_owned();
    col()
        .key(key.to_owned())
        .w_full()
        .gap(8.0)
        .child(crate::widgets::error_envelope::build(
            k,
            crate::widgets::error_envelope::Envelope {
                key: &format!("{key}/error"),
                title,
                message: &human,
                details: Some(&raw),
                guidance: &[],
                open,
            },
            move |s: &mut AppState| {
                let set = &mut s.cloud_services.stale_details;
                if !set.remove(&toggle_key) {
                    set.insert(toggle_key.clone());
                }
                s.cloud_services.changed();
            },
            Vec::new(),
        ))
        .child(
            text(format!(
                "Showing the last successful list (from {})",
                clock_at(s, now, since)
            ))
            .key(format!("{key}/since"))
            .font(k.ty.small)
            .color(k.c.text_muted)
            .wrap(),
        )
}
