//! The Data tab's filters: a row of chips (✕ removes one) after "+ Filter", which opens an inline
//! editor — a column, an operator offered by its type ([`ops_for`]) and a value (a comma list for
//! `IN`, none for the `NULL` tests, a free-form expression for `WHERE`). Filters combine with
//! `AND`; adding or removing one reads the first page again.

use rune::{El, Key, KeyEvent, Tx, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Select, TextInput,
};

use super::sql::{Filter, FilterOp, ops_for};
use super::{Draft, TablePage};
use crate::feature::ViewCtx;
use crate::shell::TabId;
use crate::state::AppState;

/// Adds `f` to page `id`'s filters and reads the first page again.
pub fn add(s: &mut AppState, id: TabId, f: Filter) {
    if let Some(p) = s.table.pages.get_mut(&id) {
        p.data.query.filters.push(f);
        p.data.draft = None;
    }
    super::data::reload(s, id, false);
}

/// Removes filter `i`.
pub fn remove(s: &mut AppState, id: TabId, i: usize) {
    if let Some(p) = s.table.pages.get_mut(&id)
        && i < p.data.query.filters.len()
    {
        p.data.query.filters.remove(i);
    }
    super::data::reload(s, id, false);
}

/// "+ Filter": a draft on the first column.
pub fn start(s: &mut AppState, id: TabId) {
    if let Some(p) = s.table.pages.get_mut(&id) {
        let first = p
            .columns
            .ready()
            .and_then(|c| c.first())
            .map(|c| c.info.name.clone())
            .unwrap_or_default();
        p.data.draft = Some(Draft {
            column: first,
            op: Some(FilterOp::Eq),
            ..Draft::default()
        });
    }
}

/// Add: the draft as a filter, when it is complete.
pub fn commit(s: &mut AppState, id: TabId) {
    let Some(p) = s.table.pages.get(&id) else {
        return;
    };
    let Some(d) = &p.data.draft else {
        return;
    };
    let Some(op) = d.op else {
        return;
    };
    let value = d.value.text.trim().to_owned();
    if op.takes_value() && value.is_empty() {
        return;
    }
    let f = Filter {
        column: if op == FilterOp::Expr {
            String::new()
        } else {
            d.column.clone()
        },
        op,
        value: if op.takes_value() {
            value
        } else {
            String::new()
        },
    };
    add(s, id, f);
}

fn cancel(s: &mut AppState, id: TabId) {
    if let Some(p) = s.table.pages.get_mut(&id) {
        p.data.draft = None;
    }
}

fn numeric(p: &TablePage, column: &str) -> bool {
    p.columns.ready().is_some_and(|c| {
        c.iter()
            .find(|c| c.info.name == column)
            .is_some_and(|c| c.info.ty.is_numeric())
    })
}

/// "+ Filter" and the chips.
pub fn chips(id: TabId, p: &TablePage, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let mut r = row()
        .key("table/data/filters")
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .shrink()
        .min_w(0.0)
        .child(
            Button::new("+ Filter")
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Outline)
                .disabled(p.columns.ready().is_none())
                .on_press(move |s: &mut AppState| start(s, id))
                .build(k)
                .key("table/data/add-filter"),
        );
    for (i, f) in p.data.query.filters.iter().enumerate() {
        r = r.child(
            row()
                .key(format!("table/data/filter/{i}"))
                .gap(2.0)
                .pl(8.0)
                .center_y()
                .radius(k.radius.sm)
                .fill(k.c.layer_02)
                .border(1.0, k.c.border_muted)
                .child(
                    text(f.chip(numeric(p, &f.column)))
                        .key("text")
                        .font(k.ty.mono)
                        .color(k.c.text_base)
                        .truncate()
                        .max_w(320.0),
                )
                .child(
                    IconButton::new(k.glyph.close)
                        .variant(IconButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .label("Remove filter")
                        .on_press(move |s: &mut AppState| remove(s, id, i))
                        .build(k)
                        .key("remove"),
                ),
        );
    }
    r
}

fn draft_mut(s: &mut AppState, id: TabId) -> Option<&mut Draft> {
    s.table.pages.get_mut(&id)?.data.draft.as_mut()
}

fn value_edit(s: &mut AppState, id: TabId) -> &mut rune::TextEdit {
    match draft_mut(s, id) {
        Some(d) => &mut d.value,
        None => Box::leak(Box::new(rune::TextEdit::new(""))),
    }
}

/// The open draft: column, operator, value, Add and Cancel.
pub fn editor(_s: &AppState, id: TabId, p: &TablePage, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let Some(d) = &p.data.draft else {
        return row();
    };
    let cols = p.columns.ready().map(Vec::as_slice).unwrap_or_default();
    let names: Vec<&str> = cols.iter().map(|c| c.info.name.as_str()).collect();
    let ty = cols
        .iter()
        .find(|c| c.info.name == d.column)
        .map(|c| c.info.ty.clone())
        .unwrap_or(wb_query::types::ChType::String);
    let ops = ops_for(&ty);
    let op_labels: Vec<&str> = ops.iter().map(|o| o.label()).collect();
    let op = d.op.filter(|o| ops.contains(o)).unwrap_or(FilterOp::Eq);
    let toggle = |which: &'static str| {
        move |s: &mut AppState| {
            if let Some(d) = draft_mut(s, id) {
                d.open = if d.open == Some(which) {
                    None
                } else {
                    Some(which)
                };
            }
        }
    };
    let close = move |s: &mut AppState| {
        if let Some(d) = draft_mut(s, id) {
            d.open = None;
        }
    };
    let mut r = row()
        .key("table/data/draft")
        .w_full()
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .padding(6.0)
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted);
    if op != FilterOp::Expr {
        r = r.child(
            Select::new("table/data/draft/column", &names)
                .current(Some(d.column.as_str()))
                .label("Column")
                .width(160.0)
                .open(d.open == Some("column"))
                .on_toggle(toggle("column"))
                .on_close(close)
                .on_choose(move |s: &mut AppState, v: &str, _tx: &mut Tx| {
                    if let Some(d) = draft_mut(s, id) {
                        d.column = v.to_owned();
                        d.open = None;
                    }
                })
                .build(k, vcx.layer),
        );
    }
    r = r.child(
        Select::new("table/data/draft/op", &op_labels)
            .current(Some(op.label()))
            .label("Operator")
            .width(120.0)
            .open(d.open == Some("op"))
            .on_toggle(toggle("op"))
            .on_close(close)
            .on_choose(move |s: &mut AppState, v: &str, _tx: &mut Tx| {
                if let Some(d) = draft_mut(s, id) {
                    d.op = FilterOp::from_label(v);
                    d.open = None;
                }
            })
            .build(k, vcx.layer),
    );
    if op.takes_value() {
        let hint = match op {
            FilterOp::In => "a, b, c",
            FilterOp::Expr => "a ClickHouse expression",
            FilterOp::Like | FilterOp::ILike | FilterOp::NotLike => "%pattern%",
            _ => "value",
        };
        r = r.child(
            TextInput::new(&d.value)
                .label("Filter value")
                .placeholder(hint)
                .width(Some(if op == FilterOp::Expr { 320.0 } else { 200.0 }))
                .on_edit(move |s: &mut AppState| value_edit(s, id))
                .on_key(move |s: &mut AppState, ev: &KeyEvent, _tx| match ev.key {
                    Key::Enter => {
                        commit(s, id);
                        true
                    }
                    Key::Escape => {
                        cancel(s, id);
                        true
                    }
                    _ => false,
                })
                .build(k)
                .key("table/data/draft/value"),
        );
    }
    r.child(
        Button::new("Add")
            .control_size(ControlSize::Small)
            .variant(ButtonVariant::Contrast)
            .on_press(move |s: &mut AppState| commit(s, id))
            .build(k)
            .key("table/data/draft/add"),
    )
    .child(
        Button::new("Cancel")
            .control_size(ControlSize::Small)
            .variant(ButtonVariant::Ghost)
            .on_press(move |s: &mut AppState| cancel(s, id))
            .build(k)
            .key("table/data/draft/cancel"),
    )
}
