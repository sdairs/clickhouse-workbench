//! The Connections view (WB-037 "UI"), shared by the tab and the Service page tab: the header
//! (Live status, "Show workbench queries"), the Live table with ✕, the Last N hours toolbar and
//! table (or "query_log is off"), and for Cloud services the ClickPipes and Query API lines.
//! An idle Cloud service shows why nothing is queried instead of the two tables.

use std::borrow::Cow;

use rune::{Align, El, Icon, Tx, col, el, row, spacer, text};
use rune_kit::{
    Button, ButtonVariant, Card, Cell, Collapsible, ControlSize, IconButton, IconButtonVariant,
    Spinner, Switch, Table, TableColumn, TableStyle,
};
use wb_core::TargetId;

use super::classify::{ClientKind, address_display, interface_name};
use super::rows::Live;
use super::{ErrorView, View, is_cloud, is_idle, key_part, kill, live_every, target_name};
use crate::feature::{Inspector, ViewCtx};
use crate::features::query::status::fmt_bytes;
use crate::shell;
use crate::state::AppState;
use crate::theme::{StatusHue, Theme, status_dot};

pub(super) const ROW_H: f32 = 28.0;
pub(super) const HEADER_H: f32 = 32.0;
/// Live shows at most this many rows before it scrolls.
const LIVE_ROWS: usize = 8;
/// Live's column floors: the query's first line stays readable beside the inspector at 1280 px.
const LIVE_USER_MIN: f32 = 80.0;
const LIVE_CLIENT_MIN: f32 = 136.0;
pub const LIVE_QUERY_MIN: f32 = 168.0;

pub static REFRESH_ICON: Icon = Icon {
    name: "wb-connections-refresh",
    view: 16.0,
    body: r#"<path d="M13 8a5 5 0 1 1-1.5-3.6" stroke="currentColor" stroke-width="1.5" fill="none" stroke-linecap="round"/><path d="M13 2.5v3h-3" stroke="currentColor" stroke-width="1.5" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static PIN_ICON: Icon = Icon {
    name: "wb-connections-pin",
    view: 16.0,
    body: r#"<path d="M6 2.5h4M7 2.5v4L4.5 9h7L9 6.5v-4M8 9v4.5" stroke="currentColor" stroke-width="1.4" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Where the view is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Host {
    /// Its own tab: fills the pane, the history table grows.
    Tab,
    /// The Service page's Connections tab: inside a scrolling page.
    ServicePage,
}

pub fn body(s: &AppState, target: &TargetId, host: Host, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let v = s.connections.views.get(target);
    let shown = s.connections.shown.as_ref() == Some(target);
    let mut c = col().key("connections/view").w_full().gap(14.0);
    if host == Host::Tab {
        c = c.h_full().min_h(0.0).padding(20.0);
    }
    c = c.child(header(s, target, host, v, vcx));
    if is_idle(s, target) {
        c = c.child(super::panels::idle(s, target, vcx));
    } else {
        c = c.child(live_section(s, target, v, shown, vcx));
        c = c.child(rule(vcx));
        c = c.child(super::history_view::history_section(
            s, target, host, v, shown, vcx,
        ));
    }
    if is_cloud(target) {
        c = c
            .child(rule(vcx))
            .child(super::panels::cloud_section(v, vcx));
    }
    let _ = k;
    c
}

fn rule(vcx: &ViewCtx<'_>) -> El {
    el().w_full()
        .h(1.0)
        .fill(vcx.th.kit.c.border_muted)
        .a11y_hidden()
}

fn header(s: &AppState, t: &TargetId, host: Host, v: Option<&View>, vcx: &ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let mut h = row()
        .key("connections/header")
        .w_full()
        .gap(12.0)
        .center_y();
    if host == Host::Tab {
        h = h.child(
            text(format!("Connections · {}", target_name(s, t)))
                .role("heading")
                .font(k.ty.body_medium)
                .color(k.c.text_strong),
        );
    }
    let (hue, word) = if is_idle(s, t) {
        (StatusHue::Transition, "Live · paused while idle".to_owned())
    } else {
        let every = live_every(v, t);
        match v.and_then(|v| v.live.as_ref()) {
            Some(Err(_)) => (StatusHue::Failed, "Live · read failed".to_owned()),
            Some(Ok(_)) => (StatusHue::Running, format!("Live · every {every:.0} s")),
            // Starting is a transition (02-ux): amber, pulsing.
            None => (StatusHue::Transition, "Live · starting".to_owned()),
        }
    };
    let route = match v.and_then(|v| v.route) {
        Some((wb_query::transport::Route::QueryApi, _)) => " (Query API)",
        _ => "",
    };
    h = h
        .child(
            row()
                .key("connections/live-status")
                .role("status")
                .label(format!("{word}{route}"))
                .gap(6.0)
                .center_y()
                .child(status_dot(
                    th.t,
                    hue,
                    hue == StatusHue::Transition && !is_idle(s, t),
                ))
                .child(
                    text(format!("{word}{route}"))
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted)
                        .a11y_hidden(),
                ),
        )
        .child(spacer())
        .child(
            Switch::new(s.connections.show_workbench)
                .label("Show workbench queries")
                .on_toggle(|s: &mut AppState| {
                    s.connections.show_workbench = !s.connections.show_workbench;
                    s.connections.dirty = true;
                })
                .build(k)
                .key("connections/show-workbench"),
        );
    h
}

pub fn section_title(vcx: &ViewCtx<'_>, title: &str) -> El {
    let k = vcx.th.kit;
    text(title.to_owned())
        .font(k.ty.text_xsmall_medium)
        .color(k.c.text_muted)
}

pub(super) fn loading(vcx: &ViewCtx<'_>, key: &str, label: String) -> El {
    let th = vcx.th;
    let k = th.kit;
    row()
        .key(key.to_owned())
        .role("progressbar")
        .label(label.clone())
        .w_full()
        .h(64.0)
        .gap(10.0)
        .center()
        .child(
            Spinner::new()
                .size(16.0)
                .color(th.t.status(StatusHue::Transition))
                .build(k)
                .a11y_hidden(),
        )
        .child(
            text(label)
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .a11y_hidden(),
        )
}

pub(super) fn error_card(
    t: &TargetId,
    key: &str,
    title: &str,
    e: &ErrorView,
    open: bool,
    th: &Theme,
) -> El {
    let k = th.kit;
    // The failed glyph (02-ux ✕), not the card's placeholder dash.
    let mut card = Card::new()
        .title(title.to_owned(), Some(k.glyph.close))
        .description(e.message.clone());
    if let Some(d) = &e.details {
        let t = t.clone();
        card = card.child(
            Collapsible::new("Details", open)
                .child(
                    text(d.clone())
                        .key(format!("{key}/details"))
                        .font(k.ty.mono)
                        .color(k.c.text_muted)
                        .wrap()
                        .selectable(true),
                )
                .on_toggle(move |s: &mut AppState| {
                    if let Some(v) = s.connections.views.get_mut(&t) {
                        v.details_open = !v.details_open;
                    }
                })
                .build(k),
        );
    }
    el().key(key.to_owned())
        .w_full()
        .max_w(560.0)
        .child(card.accent(k.c.danger.fg).build(k))
}

pub(super) fn table_style(vcx: &ViewCtx<'_>) -> TableStyle {
    TableStyle {
        row_height: ROW_H,
        // Ten columns share the pane beside the inspector: tighter cells leave the identity
        // columns (client, user, address) room to be read.
        cell_pad: 6.0,
        ..TableStyle::from_kit(vcx.th.kit)
    }
}

fn live_len(s: &AppState) -> usize {
    s.connections.live_rows.len()
}

fn live_id(s: &AppState, i: usize) -> Cow<'_, str> {
    Cow::Borrowed(
        s.connections
            .live_rows
            .get(i)
            .map_or("", |r| r.row.query_id.as_str()),
    )
}

fn notice(vcx: &ViewCtx<'_>, key: String, msg: String, danger: bool) -> El {
    let k = vcx.th.kit;
    text(msg)
        .key(key)
        .role("status")
        .font(k.ty.ui)
        .color(if danger {
            k.c.danger.fg
        } else {
            k.c.text_muted
        })
        .wrap()
}

fn live_section(
    s: &AppState,
    t: &TargetId,
    v: Option<&View>,
    shown: bool,
    vcx: &mut ViewCtx<'_>,
) -> El {
    let k = vcx.th.kit;
    let mut c = col()
        .w_full()
        .gap(8.0)
        .child(section_title(vcx, "LIVE · system.processes"));
    if let Some(v) = v {
        if let Some(e) = &v.kill_error {
            c = c.child(notice(
                vcx,
                "connections/kill-error".into(),
                format!("The kill was refused: {}", e.message),
                true,
            ));
        }
        for (q, cancel) in &v.cancelling {
            if cancel.stuck {
                c = c.child(notice(
                    vcx,
                    format!("connections/live/stuck/{}", key_part(q)),
                    format!(
                        "Query {} is still running — the server may be unable to cancel it.",
                        short_id(q)
                    ),
                    true,
                ));
            }
        }
    }
    let body = match v.and_then(|v| v.live.as_ref()) {
        None => loading(
            vcx,
            "connections/live/loading",
            "Reading system.processes…".into(),
        ),
        Some(Err(e)) => error_card(
            t,
            "connections/live/error",
            "Couldn't read running queries",
            e,
            v.is_some_and(|v| v.details_open),
            vcx.th,
        ),
        Some(Ok(_)) if !shown || s.connections.live_rows.is_empty() => {
            let hidden = v
                .and_then(|v| v.live.as_ref())
                .and_then(|l| l.as_ref().ok())
                .map_or(0, |rows| {
                    rows.iter()
                        .filter(|r| r.class.class == ClientKind::Workbench)
                        .count()
                });
            let detail = if hidden > 0 && !s.connections.show_workbench {
                format!(
                    "{hidden} of this app's own queries hidden: turn on Show workbench queries."
                )
            } else {
                format!(
                    "Refreshes every {:.0} s while this tab shows.",
                    live_every(v, t)
                )
            };
            el().w_full().h(96.0).child(shell::empty_state(
                k,
                "connections/live/empty",
                "No queries running",
                shell::empty_detail(k, &detail),
            ))
        }
        Some(Ok(_)) => live_table(s, t, vcx),
    };
    c.child(body)
}

fn short_id(q: &str) -> String {
    q.chars().take(8).collect()
}

fn live_table(s: &AppState, t: &TargetId, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let th_t = vcx.th.t;
    let n = s.connections.live_rows.len().clamp(1, LIVE_ROWS);
    let cloud = is_cloud(t);
    let disabled = kill::disabled_reason(s, t);
    let target = t.clone();
    let mut tbl = Table::new(
        |s: &AppState| &s.connections.live_table,
        |s: &mut AppState| &mut s.connections.live_table,
        live_len,
        live_id,
    )
    .name("Running queries")
    .column(
        TableColumn::new("user", "User")
            .flex(0.5)
            .min(LIVE_USER_MIN),
    )
    .column(
        TableColumn::new("client", "Client")
            .flex(1.0)
            .min(if cloud {
                LIVE_CLIENT_MIN - 12.0
            } else {
                LIVE_CLIENT_MIN
            }),
    );
    // On Cloud the Replica column takes the interface's place, so client, user and address stay
    // readable beside the inspector; the history half below still has the interface. Read
    // rows/bytes are in the row's inspector, which leaves the query's first line room.
    if !cloud {
        tbl = tbl.column(TableColumn::new("iface", "Iface").width(44.0));
    }
    tbl = tbl
        .column(
            TableColumn::new("address", "Address")
                .flex(0.4)
                .min(if cloud { 72.0 } else { 92.0 }),
        )
        .column(
            TableColumn::new("elapsed", "Elapsed")
                .width(64.0)
                .align(Align::End),
        )
        .column(TableColumn::new("mem", "Mem").width(58.0).align(Align::End))
        .column(
            TableColumn::new("query", "Query")
                .flex(2.4)
                .min(LIVE_QUERY_MIN),
        );
    if cloud {
        tbl = tbl.column(TableColumn::new("replica", "Replica").width(72.0));
    }
    tbl.column(
        TableColumn::new("actions", "")
            .width(32.0)
            .align(Align::End),
    )
    .cell(move |s: &AppState, i: usize, col: &str| {
        let Some(r) = s.connections.live_rows.get(i) else {
            return Cell::text("");
        };
        live_cell(s, &target, r, col, disabled, th_t)
    })
    .on_select(|s: &mut AppState, id: &str, _: &mut Tx| super::select_live(s, id))
    .style(table_style(vcx))
    .build(s, k)
    .h(HEADER_H + ROW_H * n as f32 + 2.0)
}

fn live_cell(
    s: &AppState,
    t: &TargetId,
    r: &Live,
    col: &str,
    disabled: Option<&'static str>,
    tokens: &crate::theme::WbTokens,
) -> Cell {
    let k = crate::theme::kit();
    let q = key_part(&r.row.query_id);
    match col {
        "user" => Cell::el(
            text(r.row.user.clone())
                .key(format!("connections/live/row/{q}"))
                .font(k.ty.ui)
                .color(k.c.text_base)
                .truncate()
                .shrink()
                .min_w(0.0),
        ),
        "client" => {
            let label = match &r.class.agent {
                Some(_) => format!("◆ {}", r.class.product),
                None => r.class.product.clone(),
            };
            Cell::text(label)
        }
        "iface" => Cell::text(interface_name(r.row.interface)).muted(),
        "address" => Cell::text(address_display(&r.row.address, &r.row.client_hostname)),
        "elapsed" => Cell::text(format!("{:.1} s", r.row.elapsed)).mono(),
        "mem" => Cell::text(fmt_bytes(u64::try_from(r.row.memory_usage).unwrap_or(0))).mono(),
        "query" => {
            let full: String = r.row.query.chars().take(600).collect();
            let q_text = text(r.row.first_line().to_owned())
                .key(format!("connections/live/query/{q}"))
                .font(k.ty.mono)
                .color(k.c.text_base)
                .truncate()
                .shrink()
                .min_w(0.0)
                .help(full);
            let cancel = s
                .connections
                .views
                .get(t)
                .and_then(|v| v.cancelling.get(&r.row.query_id));
            let lead = match cancel {
                None => return Cell::el(q_text),
                Some(c) if !c.stuck => row()
                    .key(format!("connections/live/cancelling/{q}"))
                    .role("status")
                    .label("cancelling")
                    .gap(4.0)
                    .center_y()
                    .child(status_dot(tokens, StatusHue::Transition, true))
                    .child(
                        text("cancelling")
                            .font(k.ty.small)
                            .color(k.c.text_muted)
                            .a11y_hidden(),
                    ),
                Some(_) => row().child(text("still running").font(k.ty.small).color(k.c.danger.fg)),
            };
            Cell::el(
                row()
                    .gap(8.0)
                    .center_y()
                    .min_w(0.0)
                    .child(lead)
                    .child(q_text),
            )
        }
        "replica" => Cell::text(r.row.replica.clone().unwrap_or_default()).muted(),
        "actions" => {
            let cancel = s
                .connections
                .views
                .get(t)
                .and_then(|v| v.cancelling.get(&r.row.query_id));
            match cancel {
                Some(_) => Cell::text(""),
                None => {
                    let target = t.clone();
                    let qid = r.row.query_id.clone();
                    let b = IconButton::new(k.glyph.close)
                        .variant(IconButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .label("Kill query")
                        .help(disabled.unwrap_or("Kill query…"))
                        .disabled(disabled.is_some())
                        .on_press(move |s: &mut AppState| kill::ask(s, &target, &qid))
                        .build(k)
                        .key(format!("connections/live/kill/{q}"));
                    Cell::el(b)
                }
            }
        }
        _ => Cell::text(""),
    }
}

/// The selected Live row: the full query (the table shows its first line), query id, replica
/// and read rows/bytes, with the kill button. `None` once the query has finished.
pub fn live_inspector(s: &AppState, query_id: &str, vcx: &mut ViewCtx<'_>) -> Option<Inspector> {
    let r = s
        .connections
        .live_rows
        .iter()
        .find(|r| r.row.query_id == query_id)?;
    let t = s.connections.shown.as_ref()?;
    let k = vcx.th.kit;
    let label = |t: &str| text(t.to_owned()).font(k.ty.small).color(k.c.text_faint);
    let value = |t: String| text(t).font(k.ty.ui).color(k.c.text_base).wrap().w_full();
    let mono = |t: String| {
        text(t)
            .font(k.ty.mono)
            .color(k.c.text_base)
            .wrap()
            .w_full()
            .selectable(true)
    };
    let field = |name: &str, v: El| col().w_full().gap(2.0).child(label(name)).child(v);
    let client = match &r.class.agent {
        Some(_) => format!("◆ {} ({})", r.class.product, r.class.class.label()),
        None => format!("{} ({})", r.class.product, r.class.class.label()),
    };
    let full: String = r.row.query.chars().take(LIVE_QUERY_CHARS).collect();
    let mut body = col().key("inspector/connections/live").w_full().gap(10.0);
    body = body
        .child(field(
            "Query",
            mono(full).key("inspector/connections/live/query"),
        ))
        .child(field(
            "Query ID",
            mono(r.row.query_id.clone()).key("inspector/connections/live/query-id"),
        ))
        .child(field("Client", value(client)))
        .child(field("User", value(r.row.user.clone()).selectable(true)))
        .child(field(
            "Address",
            value(address_display(&r.row.address, &r.row.client_hostname)),
        ))
        .child(field("Interface", value(interface_name(r.row.interface))));
    if let Some(rep) = &r.row.replica {
        body = body.child(field(
            "Replica",
            value(rep.clone()).key("inspector/connections/live/replica"),
        ));
    }
    body = body.child(field(
        "Running",
        value(format!(
            "{:.1} s · read {} rows, {} · {} memory",
            r.row.elapsed,
            r.row.read_rows,
            fmt_bytes(r.row.read_bytes),
            fmt_bytes(u64::try_from(r.row.memory_usage).unwrap_or(0))
        ))
        .key("inspector/connections/live/read"),
    ));
    if !r.row.current_database.is_empty() {
        body = body.child(field("Database", value(r.row.current_database.clone())));
    }
    let cancelling = s
        .connections
        .views
        .get(t)
        .is_some_and(|v| v.cancelling.contains_key(&r.row.query_id));
    if !cancelling {
        let disabled = kill::disabled_reason(s, t);
        let target = t.clone();
        let qid = r.row.query_id.clone();
        let b = Button::new("Kill query…")
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Small)
            .disabled(disabled.is_some())
            .on_press(move |s: &mut AppState| kill::ask(s, &target, &qid))
            .build(k)
            .key("connections/inspector-kill")
            .help(disabled.unwrap_or("Kill query…"));
        body = body.child(row().pt(4.0).child(b));
    }
    Some(Inspector {
        title: r.class.product.clone(),
        body,
        commands: Vec::new(),
    })
}

/// The inspector shows at most this much of a Live query.
const LIVE_QUERY_CHARS: usize = 4000;
