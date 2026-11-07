//! The Connections view's panels: "query_log is off", the idle Cloud service, and the Cloud side
//! (ClickPipes and Query API endpoint lines with their failure chips).

use rune::{El, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant};
use wb_core::TargetId;

use super::cloud::{self, Chip};
use super::view::section_title;
use super::{View, target_name};
use crate::feature::ViewCtx;
use crate::features::cloud_auth::WriteAbility;
use crate::features::cloud_lifecycle::actions as lifecycle;
use crate::shell;
use crate::state::AppState;
use crate::theme::{StatusHue, status_dot};

const QUERY_LOG_SNIPPET: &str = "<clickhouse>
    <query_log>
        <database>system</database>
        <table>query_log</table>
        <flush_interval_milliseconds>7500</flush_interval_milliseconds>
    </query_log>
</clickhouse>";

pub fn no_query_log(t: &TargetId, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let local = matches!(t, TargetId::LocalClickHouse { .. });
    let mut c = col()
        .key("connections/no-query-log")
        .w_full()
        .gap(8.0)
        .padding(16.0)
        .radius(8.0)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(
            text("query_log is off on this server")
                .role("heading")
                .font(k.ty.body_medium)
                .color(k.c.text_strong),
        )
        .child(
            text("Last N hours reads system.query_log, which this server doesn't keep. Turn it on in the server config:")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap(),
        )
        .child(
            // The snippet in a code box with its own copy (FU-12 7).
            row()
                .w_full()
                .gap(8.0)
                .items_start()
                .padding(8.0)
                .radius(6.0)
                .fill(k.c.layer_02)
                .border(1.0, k.c.border_muted)
                .child(
                    text(QUERY_LOG_SNIPPET)
                        .key("connections/no-query-log/snippet")
                        .font(k.ty.mono)
                        .color(k.c.text_base)
                        .selectable(true)
                        .selection_color(k.selection())
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .child(
                    IconButton::new(k.glyph.copy)
                        .variant(IconButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .label("Copy config")
                        .help("Copy config")
                        .on_press_tx(|_: &mut AppState, tx: &mut Tx| {
                            tx.copy(QUERY_LOG_SNIPPET.to_owned())
                        })
                        .build(k)
                        .key("connections/no-query-log/snippet-copy"),
                ),
        );
    if local {
        c = c
            .child(
                text("Add it with a custom config:")
                    .font(k.ty.ui)
                    .color(k.c.text_muted),
            )
            .child(shell::command_card(
                k,
                "clickhousectl local clickhouse configs",
                "connections/no-query-log/copy",
            ));
    }
    c
}

pub fn idle(s: &AppState, t: &TargetId, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let name = target_name(s, t);
    let mut detail = col().gap(10.0).center().child(shell::empty_detail(
        k,
        "A query would wake it, so Connections waits. ClickPipes and Query API endpoints still show below.",
    ));
    // Wake (FU-12 7, 16): WB-019's action on this service, disabled with the OAuth reason and
    // "Use API key…" while the session is read-only.
    let read_only = matches!(
        s.cloud_auth.write_ability(),
        WriteAbility::NeedsApiKey | WriteAbility::SignedOut
    );
    let target = t.clone();
    let mut wake = Button::new("Wake")
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small)
        .disabled(read_only)
        .on_press_tx(move |s: &mut AppState, tx: &mut Tx| wake(s, &target, tx));
    if read_only {
        wake = wake.help(lifecycle::NEEDS_KEY);
    }
    detail = detail.child(wake.build(k).key("connections/wake"));
    if read_only {
        detail = detail.child(lifecycle::use_key_note(vcx, "connections/wake/use-key"));
    }
    el().w_full().min_h(140.0).child(shell::empty_state(
        k,
        "connections/idle",
        &format!("{name} is idle — Wake to see connections"),
        detail,
    ))
}

/// Selects `t` (the lifecycle actions act on the selection) and runs Wake, which confirms first.
pub fn wake(s: &mut AppState, t: &TargetId, tx: &mut Tx) {
    s.shell.selection = crate::feature::Selection::Item {
        feature: crate::features::cloud_services::FEATURE_ID,
        id: t.key(),
    };
    (lifecycle::WAKE.run)(s, tx);
}

fn chip(vcx: &ViewCtx<'_>, key: String, c: &Chip) -> El {
    let k = vcx.th.kit;
    row()
        .key(key)
        .role("status")
        .label(c.text.clone())
        .h(20.0)
        .px(8.0)
        .center_y()
        .radius(10.0)
        .fill(k.c.layer_02)
        .border(1.0, k.c.border_muted)
        .help(c.detail.clone())
        .child(
            text(c.text.clone())
                .font(k.ty.small_medium)
                .color(k.c.danger.fg)
                .a11y_hidden(),
        )
}

fn pipe_hue(state: Option<&str>) -> StatusHue {
    match state.map(str::to_ascii_lowercase).as_deref() {
        Some("running") => StatusHue::Running,
        Some("stopped" | "paused") => StatusHue::Stopped,
        Some("failed" | "error") => StatusHue::Failed,
        Some(_) => StatusHue::Transition,
        None => StatusHue::Unknown,
    }
}

fn cloud_line(vcx: &ViewCtx<'_>, key: &str, title: &str) -> El {
    let k = vcx.th.kit;
    col().key(key.to_owned()).w_full().gap(4.0).child(
        text(title.to_owned())
            .font(k.ty.ui_medium)
            .color(k.c.text_base),
    )
}

pub fn cloud_section(v: Option<&View>, vcx: &ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let side = v.map(|v| &v.cloud);
    let reading = |key: &str| {
        text("reading…")
            .key(key.to_owned())
            .font(k.ty.ui)
            .color(k.c.text_faint)
    };
    let mut pipes = cloud_line(vcx, "connections/pipes", "ClickPipes → this service:");
    match side.and_then(|c| c.pipes.as_ref()) {
        None => pipes = pipes.child(reading("connections/pipes/reading")),
        Some(Err(c)) => pipes = pipes.child(chip(vcx, "connections/pipes/chip".into(), c)),
        Some(Ok(list)) if list.is_empty() => {
            pipes = pipes.child(text("none").font(k.ty.ui).color(k.c.text_muted));
        }
        Some(Ok(list)) => {
            for (i, p) in list.iter().enumerate() {
                let dest = cloud::destination(p).map_or_else(String::new, |d| format!(" → {d}"));
                let name = p.name.clone().unwrap_or_else(|| "unnamed pipe".into());
                // Lowercase, as every other state word (ClickPipes reports "Running").
                let state = p.state.as_deref().unwrap_or("unknown").to_ascii_lowercase();
                pipes = pipes.child(
                    row()
                        .key(format!("connections/pipes/{i}"))
                        .gap(6.0)
                        .center_y()
                        .child(
                            text(format!("{name} ({}{dest})", cloud::source_kind(p)))
                                .font(k.ty.ui)
                                .color(k.c.text_base),
                        )
                        .child(status_dot(th.t, pipe_hue(p.state.as_deref()), false))
                        .child(text(state).font(k.ty.small).color(k.c.text_muted)),
                );
            }
        }
    }
    let mut eps = cloud_line(vcx, "connections/endpoints", "Query API endpoints:");
    match side.and_then(|c| c.saved.as_ref()) {
        None => eps = eps.child(reading("connections/endpoints/reading")),
        Some(Err(c)) => eps = eps.child(chip(vcx, "connections/endpoints/chip".into(), c)),
        Some(Ok(l)) => {
            let saved = l.endpoints();
            let names: Vec<String> = saved
                .iter()
                .map(|e| match &e.database {
                    Some(db) => format!("{} ({db})", e.name),
                    None => e.name.clone(),
                })
                .collect();
            let n = saved.len();
            let mut t = format!("{n} saved endpoint{}", if n == 1 { "" } else { "s" });
            if !names.is_empty() {
                t.push_str(&format!(": {}", names.join(", ")));
            }
            if l.has_more() {
                t.push_str(" and more");
            }
            eps = eps.child(
                text(t)
                    .key("connections/endpoints/saved")
                    .font(k.ty.ui)
                    .color(k.c.text_base),
            );
        }
    }
    match side.and_then(|c| c.endpoint.as_ref()) {
        None => {}
        Some(Err(c)) => eps = eps.child(chip(vcx, "connections/endpoints/service-chip".into(), c)),
        Some(Ok(None)) => {
            eps = eps.child(
                text("service endpoint: not enabled")
                    .key("connections/endpoints/service")
                    .font(k.ty.ui)
                    .color(k.c.text_muted),
            );
        }
        Some(Ok(Some(e))) => {
            let keys = e.open_api_keys.len();
            let mut t = format!(
                "service endpoint: roles {}, {keys} key{}",
                if e.roles.is_empty() {
                    "none".to_owned()
                } else {
                    e.roles.join(", ")
                },
                if keys == 1 { "" } else { "s" }
            );
            let o = e.origins();
            if !o.is_empty() {
                t.push_str(&format!(", origins {}", o.join(", ")));
            }
            eps = eps.child(
                text(t)
                    .key("connections/endpoints/service")
                    .font(k.ty.ui)
                    .color(k.c.text_base),
            );
        }
    }
    col()
        .key("connections/cloud")
        .w_full()
        .gap(8.0)
        .child(section_title(vcx, "CLOUD"))
        .child(pipes)
        .child(eps)
}
