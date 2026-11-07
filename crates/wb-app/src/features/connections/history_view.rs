//! The Last N hours half of the Connections view (WB-037 "UI"): the window/refresh/search
//! toolbar, the per-client history table with its pin buttons, and its loading, empty and
//! error states.

use std::borrow::Cow;
use std::time::Duration;

use rune::{Align, El, Tx, col, el, row, spacer, text};
use rune_kit::{
    Cell, ControlSize, IconButton, IconButtonVariant, Select, Table, TableColumn, TextInput,
};
use wb_core::TargetId;

use super::classify::{ClientKind, interface_name};
use super::rows::Group;
use super::view::{
    HEADER_H, Host, PIN_ICON, REFRESH_ICON, ROW_H, error_card, loading, section_title, table_style,
};
use super::{History, View, Window, pin, select_group};
use crate::feature::ViewCtx;
use crate::features::query::status::fmt_bytes;
use crate::shell;
use crate::state::AppState;

/// The history table's height on the Service page (the page scrolls; tables need a height).
const PAGE_HISTORY_H: f32 = HEADER_H + ROW_H * 5.0 + 2.0;

fn history_toolbar(s: &AppState, t: &TargetId, v: Option<&View>, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let labels: Vec<&str> = Window::ALL.iter().map(|w| w.label()).collect();
    let window = Select::new("connections/window", &labels)
        .current(Some(s.connections.window.label()))
        .label("Window")
        .width(92.0)
        .open(s.connections.window_open)
        .on_toggle(|s: &mut AppState| s.connections.window_open = !s.connections.window_open)
        .on_close(|s: &mut AppState| s.connections.window_open = false)
        .on_choose(|s: &mut AppState, l: &str, tx: &mut Tx| {
            if let Some(w) = Window::from_label(l) {
                super::set_window(s, w);
            }
            tx.wake_after(Duration::ZERO);
        })
        .build(k, vcx.layer);
    let target = t.clone();
    let busy = v.is_some_and(|v| v.history_busy);
    let refresh = IconButton::new(&REFRESH_ICON)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("Refresh")
        .help("Read query_log again")
        .disabled(busy)
        .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
            super::refresh(s, &target);
            tx.wake_after(Duration::ZERO);
        })
        .build(k)
        .key("connections/refresh");
    let count = match v.and_then(|v| v.history.as_ref()) {
        Some(Ok(History::Groups { groups, capped })) => {
            let n = groups.len();
            let mut c = format!("{n} client{}", if n == 1 { "" } else { "s" });
            if *capped {
                c.push_str(" · capped at 2 000 rows");
            }
            c
        }
        _ => String::new(),
    };
    let search = TextInput::new(&s.connections.search)
        .label("Search clients")
        .placeholder("Search clients")
        .on_edit(|s: &mut AppState| &mut s.connections.search)
        .build(k)
        .key("connections/search")
        .w(200.0);
    row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(section_title(vcx, "LAST"))
        .child(window)
        .child(refresh)
        .child(text(count).font(k.ty.small).color(k.c.text_faint))
        .child(spacer())
        .child(search)
}

fn group_len(s: &AppState) -> usize {
    s.connections.groups.len()
}

fn group_id(s: &AppState, i: usize) -> Cow<'_, str> {
    Cow::Borrowed(s.connections.groups.get(i).map_or("", |g| g.key.as_str()))
}

pub(super) fn history_section(
    s: &AppState,
    t: &TargetId,
    host: Host,
    v: Option<&View>,
    shown: bool,
    vcx: &mut ViewCtx<'_>,
) -> El {
    let k = vcx.th.kit;
    let toolbar = history_toolbar(s, t, v, vcx);
    let mut c = col().w_full().gap(8.0).child(toolbar);
    if host == Host::Tab {
        c = c.grow(1.0).min_h(0.0);
    }
    let window = s.connections.window;
    let body = match v.and_then(|v| v.history.as_ref()) {
        None => loading(
            vcx,
            "connections/history/loading",
            format!("Reading query_log for the last {}…", window.label()),
        ),
        Some(Err(e)) => error_card(
            t,
            "connections/history/error",
            "Couldn't read query_log",
            e,
            super::view::Block::History,
            v,
            vcx.th,
        ),
        Some(Ok(History::NoQueryLog)) => super::panels::no_query_log(t, vcx),
        Some(Ok(History::Groups { groups, .. })) if groups.is_empty() || !shown => {
            el().w_full().h(96.0).child(shell::empty_state(
                k,
                "connections/history/empty",
                &format!("No queries in the last {}", window.label()),
                shell::empty_detail(k, "Clients show here once they run queries."),
            ))
        }
        Some(Ok(_)) if s.connections.groups.is_empty() => {
            el().w_full().h(96.0).child(shell::empty_state(
                k,
                "connections/history/empty",
                "No clients match",
                shell::empty_detail(k, "Clear the search to see every client."),
            ))
        }
        Some(Ok(_)) => {
            let tbl = history_table(s, vcx);
            match host {
                Host::Tab => tbl.grow(1.0).min_h(HEADER_H + ROW_H * 3.0),
                Host::ServicePage => {
                    let n = s.connections.groups.len().max(1) as f32;
                    tbl.h(PAGE_HISTORY_H.min(HEADER_H + ROW_H * n + 2.0))
                }
            }
        }
    };
    c.child(body)
}

/// The time for the newest date in the list, else just the date (`Nov 5`, not `11-05`); the
/// inspector has the full timestamp.
fn seen(last: &str, newest_date: &str) -> String {
    match last.split_once(' ') {
        Some((d, time)) if d == newest_date => time.to_owned(),
        Some((d, _)) => short_date(d),
        None => last.to_owned(),
    }
}

/// `2026-11-05` → `Nov 5`; anything else as it is.
fn short_date(d: &str) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut parts = d.split('-');
    let (Some(_), Some(m), Some(day)) = (parts.next(), parts.next(), parts.next()) else {
        return d.to_owned();
    };
    match (m.parse::<usize>(), day.parse::<u32>()) {
        (Ok(m @ 1..=12), Ok(day)) => format!("{} {day}", MONTHS[m - 1]),
        _ => d.to_owned(),
    }
}

fn history_table(s: &AppState, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let newest = s
        .connections
        .groups
        .iter()
        .map(|g| g.last_seen.as_str())
        .max()
        .and_then(|l| l.split_once(' '))
        .map(|(d, _)| d.to_owned())
        .unwrap_or_default();
    Table::new(
        |s: &AppState| &s.connections.history_table,
        |s: &mut AppState| &mut s.connections.history_table,
        group_len,
        group_id,
    )
    .name("Clients in the window")
    .column(TableColumn::new("client", "Client").flex(2.4).min(172.0))
    .column(TableColumn::new("user", "User").flex(0.8).min(80.0))
    .column(TableColumn::new("iface", "Iface").width(44.0))
    .column(TableColumn::new("address", "Address").flex(0.5).min(96.0))
    .column(
        TableColumn::new("queries", "Queries")
            .width(66.0)
            .align(Align::End),
    )
    .column(
        TableColumn::new("errors", "Errors")
            .width(50.0)
            .align(Align::End),
    )
    .column(
        TableColumn::new("read", "Read")
            .width(58.0)
            .align(Align::End),
    )
    .column(TableColumn::new("seen", "Seen").width(68.0))
    .column(
        TableColumn::new("pin", "")
            .width(super::view::ACTION_W)
            .align(Align::Center),
    )
    .cell(move |s: &AppState, i: usize, col: &str| {
        let Some(g) = s.connections.groups.get(i) else {
            return Cell::text("");
        };
        group_cell(s, g, col, &newest)
    })
    .on_select(|s: &mut AppState, id: &str, _: &mut Tx| select_group(s, Some(id.to_owned())))
    .style(table_style(vcx))
    // Striped like the results grid: the many-column rows read across.
    .zebra(true)
    .build(s, k)
}

fn group_cell(s: &AppState, g: &Group, col: &str, newest: &str) -> Cell {
    let k = crate::theme::kit();
    let pinned = pin::pin_of(s, g);
    match col {
        "client" => {
            let (label, color) = match pinned {
                // The product's family only (`orders-api (Python)`); the inspector has the rest.
                Some(p) => {
                    let family = g.class.product.split(" (").next().unwrap_or_default();
                    (format!("{} ({family})", p.name), k.c.text_strong)
                }
                None if g.class.class == ClientKind::Unknown => (g.client_label(), k.c.text_muted),
                None => (g.client_label(), k.c.text_base),
            };
            let mut r = row()
                .key(format!("connections/history/row/{}", g.key))
                .gap(6.0)
                .center_y()
                .min_w(0.0)
                .shrink();
            if pinned.is_some() {
                r = r.child(
                    rune::icon(&PIN_ICON, 13.0)
                        .color(k.c.text_strong)
                        .label("pinned"),
                );
            }
            Cell::el(
                r.child(
                    text(label.clone())
                        .font(k.ty.ui)
                        .color(color)
                        .truncate()
                        .shrink()
                        .min_w(0.0)
                        .help_when_truncated(label),
                ),
            )
        }
        "user" => Cell::text(g.user.clone()),
        "iface" => Cell::text(
            g.interfaces
                .iter()
                .map(|i| interface_name(*i))
                .collect::<Vec<_>>()
                .join(", "),
        )
        .muted(),
        "address" => Cell::text(g.address.clone()),
        "queries" => Cell::text(thousands(g.queries)).mono(),
        "errors" if g.errors > 0 => Cell::text(thousands(g.errors)).mono().color(k.c.danger.fg),
        "errors" => Cell::text("0").mono().muted(),
        "read" => Cell::text(fmt_bytes(g.read_bytes)).mono(),
        "seen" => Cell::text(seen(&g.last_seen, newest)).mono(),
        "pin" if pinned.is_none() => {
            let key = g.key.clone();
            Cell::el(
                IconButton::new(&PIN_ICON)
                    .variant(IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .label("Pin as consumer…")
                    .help("Pin as consumer…")
                    .on_press(move |s: &mut AppState| pin::open(s, &key))
                    .build(k)
                    .key(format!("connections/pin/{}", g.key)),
            )
        }
        _ => Cell::text(""),
    }
}

/// `48 210`: thin groups, as the wireframe shows them.
pub fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push('\u{2009}');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn older_days_read_as_month_and_day() {
        assert_eq!(super::seen("2026-11-05 09:12:44", "2026-11-06"), "Nov 5");
        assert_eq!(super::seen("2026-11-06 09:12:44", "2026-11-06"), "09:12:44");
        assert_eq!(super::short_date("garbage"), "garbage");
    }
}
