//! The dock's **Command log** tab: a filter row (text, All / Mutating / Failed, Copy as script)
//! over a `rune_kit::Table` of Time (UTC), Command, Where, Duration and Outcome, newest at the
//! bottom. A right click on a row offers "Copy command"; ⌘C does the same for the selection.

use std::path::Path;

use rune::{Align, Cx, El, Icon, PopupItem, PopupMenu, Tx, col, el, icon, row, text};
use rune_kit::{
    Button, ButtonVariant, Cell, ControlSize, SegmentedControl, Table, TableColumn, TableStyle,
    TextInput,
};
use wb_chctl::{CommandRecord, Outcome};
use wb_core::command_log::{self, LogFilter};

use super::{DOCK_ID, Row, copy_script, refilter, select};
use crate::feature::{DockItem, ViewCtx};
use crate::state::AppState;
use crate::theme::{StatusHue, Theme};

/// The one dock item.
pub fn items(_: &AppState) -> Vec<DockItem> {
    vec![DockItem {
        id: DOCK_ID.to_owned(),
        title: "Command log".to_owned(),
        badge: None,
    }]
}

pub fn view(s: &AppState, _: &str, _: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let st = &s.commandlog;
    if st.all().is_empty() {
        return crate::shell::empty_state(
            k,
            "commandlog/empty",
            "No commands yet",
            crate::shell::empty_detail(
                k,
                "Everything the app runs with clickhousectl appears here.",
            ),
        );
    }
    let body = if st.rows.is_empty() {
        col()
            .key("commandlog/no-match")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .center()
            .child(
                text("No commands match the filter")
                    .font(k.ty.ui)
                    .color(k.c.text_muted),
            )
    } else {
        table(s, vcx)
    };
    col()
        .key(super::ROOT_KEY)
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(filter_row(s, vcx))
        .child(body)
}

fn filter_row(s: &AppState, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let st = &s.commandlog;
    let kind = LogFilter::ALL.iter().position(|f| *f == st.kind);
    let labels: Vec<&str> = LogFilter::ALL.iter().map(|f| f.label()).collect();
    let count = st.shown().count();
    let total = st.all().len();
    let summary = if count == total {
        format!("{total} command{}", if total == 1 { "" } else { "s" })
    } else {
        format!("{count} of {total}")
    };
    row()
        .key("commandlog/bar")
        .w_full()
        .h(36.0)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .child(
            text(summary)
                .key("commandlog/count")
                .font(k.ty.small)
                .color(k.c.text_faint),
        )
        .child(el().grow(1.0))
        .child(
            TextInput::new(&st.filter)
                .leading_icon(k.glyph.search)
                .width(Some(220.0))
                .label("Filter commands")
                .placeholder("Filter…")
                .on_edit(|s: &mut AppState| &mut s.commandlog.filter)
                .on_change(|s: &mut AppState, _tx: &mut Tx| refilter(s))
                .build(k)
                .key("commandlog/filter"),
        )
        .child(
            SegmentedControl::new(&labels, kind)
                .label("Show")
                .fit()
                .on_pick(|s: &mut AppState, i: usize, _tx: &mut Tx| {
                    if let Some(f) = LogFilter::ALL.get(i) {
                        s.commandlog.kind = *f;
                        refilter(s);
                    }
                })
                .build(k)
                .key("commandlog/kind"),
        )
        .child(
            Button::new("Copy as script")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .icon(k.glyph.copy)
                .help("Copy the rows shown as a runnable bash script; secrets stay <redacted>")
                .disabled(count == 0)
                .on_press_tx(copy_script)
                .build(k)
                .key("commandlog/copy-script"),
        )
}

fn table(s: &AppState, vcx: &ViewCtx<'_>) -> El {
    let th: Theme = *vcx.th;
    let k = th.kit;
    let style = TableStyle {
        row_height: 26.0,
        ..TableStyle::from_kit(k)
    };
    Table::new(
        |s: &AppState| &s.commandlog.table,
        |s: &mut AppState| &mut s.commandlog.table,
        |s: &AppState| s.commandlog.rows.len(),
        |s: &AppState, i| s.commandlog.rows[i].id(),
    )
    .name("Command log")
    .style(style)
    .column(
        TableColumn::new("time", "Time (UTC)")
            .width(124.0)
            .min(84.0),
    )
    .column(TableColumn::new("command", "Command").flex(3.0).min(200.0))
    .column(
        TableColumn::new("where", "Where")
            .width(130.0)
            .min(80.0)
            .max(260.0),
    )
    .column(
        TableColumn::new("duration", "Duration")
            .width(80.0)
            .min(64.0)
            .align(Align::End),
    )
    .column(
        TableColumn::new("outcome", "Outcome")
            .width(170.0)
            .min(90.0),
    )
    .cell(move |s: &AppState, i, col| match &s.commandlog.rows[i] {
        Row::Previous => {
            // The previous session's date, so its rows don't read as later than this one's.
            let label = match s.commandlog.rows.get(i + 1) {
                Some(Row::Record(r)) => format!("Previous session · {}", day_label(r.started_at)),
                _ => "Previous session".to_owned(),
            };
            divider(&th, col, &label, "commandlog/previous-session")
        }
        Row::This => divider(&th, col, "This session", "commandlog/this-session"),
        Row::Record(r) => record_cell(s, &th, r, col, &style),
    })
    .on_select(
        |s: &mut AppState, id: &str, _tx: &mut Tx| match id.parse() {
            Ok(id) => select(s, id),
            Err(_) => s.commandlog.table.clear_selection(),
        },
    )
    .build(s, k)
    .grow(1.0)
    .min_h(0.0)
}

/// "5 Nov" (UTC, as the log's times).
pub fn day_label(t: std::time::SystemTime) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let (_, m, d, ..) = wb_core::activity::civil(wb_core::activity::ts_of(t), 0);
    format!("{d} {}", MONTHS[(m.clamp(1, 12) - 1) as usize])
}

/// The UTC day of `t`, for comparing.
fn day_of(t: std::time::SystemTime) -> String {
    wb_core::activity::utc_date(wb_core::activity::ts_of(t))
}

/// A record's time: `12:04:51`, with its date ("5 Nov 12:04:51") when it isn't the newest
/// record's day (FU-17: a previous session's rows carry their date).
pub fn time_text(s: &AppState, t: std::time::SystemTime) -> String {
    let hms = command_log::utc_hms(t);
    let newest = s.commandlog.rows.iter().rev().find_map(|r| match r {
        Row::Record(r) => Some(r.started_at),
        _ => None,
    });
    match newest {
        Some(n) if day_of(n) != day_of(t) => format!("{} {hms}", day_label(t)),
        _ => hms,
    }
}

/// A divider row's cell: its label under Command, nothing elsewhere.
fn divider(th: &Theme, col: &str, label: &str, key: &str) -> Cell {
    let k = th.kit;
    if col != "command" {
        return Cell::text("");
    }
    Cell::el(
        row()
            .key(key.to_owned())
            .role("separator")
            .label(label.to_owned())
            .gap(8.0)
            .center_y()
            .child(
                text(label.to_owned())
                    .font(k.ty.small_medium)
                    .color(k.c.text_faint)
                    .a11y_hidden(),
            )
            .child(el().h(1.0).w(120.0).fill(k.c.border_weak).a11y_hidden()),
    )
}

fn record_cell(s: &AppState, th: &Theme, r: &CommandRecord, col: &str, style: &TableStyle) -> Cell {
    let id = r.id;
    let content = match col {
        "time" => mono(time_text(s, r.started_at), style, style.muted),
        "command" => {
            let cmd = command_log::command_text(r);
            text(cmd.clone())
                .font(style.mono)
                .color(style.text)
                .truncate()
                .shrink()
                .min_w(0.0)
                .help_when_truncated(cmd)
        }
        "where" => text(place(s, r))
            .font(style.font)
            .color(style.muted)
            .truncate()
            .shrink()
            .min_w(0.0),
        "duration" => mono(
            r.duration_ms.map(command_log::duration).unwrap_or_default(),
            style,
            style.muted,
        ),
        _ => outcome(th, &r.outcome),
    };
    let mut cell = row()
        .w_full()
        .h_full()
        .center_y()
        .min_w(0.0)
        .on_secondary_press(move |s: &mut AppState, press, tx: &mut Tx| {
            select(s, id);
            let mut item = PopupItem::new("copy", "Copy command");
            if let Ok(chord) = "cmd+c".parse() {
                item = item.key_equivalent(chord);
            }
            let menu = PopupMenu::new().item(item);
            tx.popup_menu(menu, press, move |s: &mut AppState, picked, tx| {
                if picked == Some("copy")
                    && let Some(r) = s.commandlog.log.get(id)
                {
                    tx.copy(command_log::shell_line(&r));
                }
            });
        });
    if col == "command" {
        cell = cell.key(format!("commandlog/row/{id}"));
    }
    if col == "duration" {
        cell = cell.justify_end();
    }
    Cell::el(cell.child(content))
}

fn mono(t: String, style: &TableStyle, color: rune::Color) -> El {
    text(t).font(style.mono).color(color).truncate()
}

/// Where a command ran: the org's name for Cloud commands with `--org-id`, "Cloud" for other
/// Cloud commands, "all projects" for `--global`, else the project directory's name.
pub fn place(s: &AppState, r: &CommandRecord) -> String {
    let arg = |flag: &str| {
        r.args
            .iter()
            .position(|a| a == flag)
            .and_then(|i| r.args.get(i + 1))
    };
    if let Some(org) = arg("--org-id") {
        return s
            .inventory
            .orgs
            .iter()
            .find(|o| &o.id == org)
            .map(|o| o.name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| short(org));
    }
    if r.args.first().is_some_and(|a| a == "cloud") {
        return "Cloud".to_owned();
    }
    if r.args.iter().any(|a| a == "--global") {
        return "all projects".to_owned();
    }
    r.cwd
        .as_deref()
        .and_then(Path::file_name)
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "—".to_owned())
}

/// The first 8 characters of an id, with an ellipsis.
fn short(id: &str) -> String {
    match id.char_indices().nth(8) {
        Some((i, _)) => format!("{}…", &id[..i]),
        None => id.to_owned(),
    }
}

/// The outcome's key, for screen readers and `--tree`.
pub fn outcome_key(o: &Outcome) -> &'static str {
    match o {
        Outcome::Queued => "queued",
        Outcome::Running => "running",
        Outcome::Ok => "ok",
        Outcome::Failed { .. } => "failed",
        Outcome::Cancelled => "cancelled",
        Outcome::TimedOut => "timeout",
        Outcome::SpawnFailed => "spawn_failed",
    }
}

/// ✓, ✕ code, a spinner while queued or running, ⊘ cancelled, ⏱ timeout, in the 02-ux hues.
pub fn outcome(th: &Theme, o: &Outcome) -> El {
    let k = th.kit;
    let (hue, glyph, words) = match o {
        Outcome::Ok => (StatusHue::Running, Some(&CHECK), None),
        Outcome::Failed { .. } | Outcome::SpawnFailed => (
            StatusHue::Failed,
            Some(&CROSS),
            command_log::failure_code(o),
        ),
        Outcome::TimedOut => (StatusHue::Failed, Some(&CLOCK), Some("timeout".to_owned())),
        Outcome::Cancelled => (
            StatusHue::Stopped,
            Some(&CANCELLED),
            Some("cancelled".to_owned()),
        ),
        Outcome::Queued | Outcome::Running => {
            (StatusHue::Transition, None, Some(outcome_key(o).to_owned()))
        }
    };
    let color = th.t.status(hue);
    let mark = match glyph {
        Some(g) => icon(g, 12.0).color(color),
        None => rune_kit::Spinner::new().size(12.0).color(color).build(k),
    };
    let mut out = row()
        .role("image")
        .label(match &words {
            Some(w) if hue == StatusHue::Failed => format!("failed: {w}"),
            _ => outcome_key(o).to_owned(),
        })
        .gap(6.0)
        .center_y()
        .min_w(0.0)
        .child(el().size(12.0, 12.0).center().child(mark.a11y_hidden()));
    if let Some(w) = words {
        out = out.child(
            text(w)
                .font(k.ty.mono)
                .color(if hue == StatusHue::Failed {
                    color
                } else {
                    k.c.text_muted
                })
                .truncate()
                .shrink()
                .min_w(0.0)
                .a11y_hidden(),
        );
    }
    out
}

/// ✓
static CHECK: Icon = Icon {
    name: "wb-log-check",
    view: 12.0,
    body: r#"<path d="M2.5 6.4L5 8.8L9.6 3.4" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
/// ✕
static CROSS: Icon = Icon {
    name: "wb-log-cross",
    view: 12.0,
    body: r#"<path d="M3 3L9 9M9 3L3 9" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>"#,
};
/// ⊘
static CANCELLED: Icon = Icon {
    name: "wb-log-cancelled",
    view: 12.0,
    body: r#"<circle cx="6" cy="6" r="4.3" stroke="currentColor" stroke-width="1.4" fill="none"/><path d="M3 9L9 3" stroke="currentColor" stroke-width="1.4"/>"#,
};
/// ⏱
static CLOCK: Icon = Icon {
    name: "wb-log-clock",
    view: 12.0,
    body: r#"<circle cx="6" cy="6.6" r="4.2" stroke="currentColor" stroke-width="1.4" fill="none"/><path d="M6 4.4V6.8L7.6 7.8M4.6 1.2H7.4" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" fill="none"/>"#,
};
