//! The Columns tab: `system.columns` with types, defaults, codecs, per-column compressed and
//! uncompressed bytes, ratio, marks, each column's share of the table's compressed bytes (a bar),
//! key flags and comments, in a `rune_kit::Table` sorted client-side by a header click. Views and
//! engines without parts have no sizes (shown as `—`).

use std::borrow::Cow;

use rune::{Align, El, Tx, col, el, row, text};
use rune_kit::{Cell, SortDir, Table, TableColumn, TableState};
use wb_query::catalog::{ColumnInfo, decode};
use wb_query::result::ResultSet;

use super::header::ratio;
use super::{Load, TablePage, active_page, active_page_mut};
use crate::feature::ViewCtx;
use crate::features::query::status::fmt_bytes;
use crate::state::AppState;

/// The table's width: wider than the pane, it scrolls sideways.
const WIDTH: f32 = 1380.0;

/// One column and its marks' bytes.
#[derive(Clone, Debug, PartialEq)]
pub struct ColumnRow {
    pub info: ColumnInfo,
    pub marks: u64,
}

/// The rows of the Columns query (by column name, like the catalog's decoders).
pub fn decode(rs: &ResultSet) -> Vec<ColumnRow> {
    let infos = decode::columns(rs);
    let marks_at = rs
        .schema()
        .columns
        .iter()
        .position(|c| c.name == "marks_bytes");
    infos
        .into_iter()
        .enumerate()
        .map(|(i, info)| ColumnRow {
            info,
            marks: marks_at
                .map(|j| match rs.cell(i, j) {
                    wb_query::result::CellRef::UInt(u) => u,
                    wb_query::result::CellRef::Int(n) => u64::try_from(n).unwrap_or(0),
                    _ => 0,
                })
                .unwrap_or(0),
        })
        .collect()
}

/// `PART SORT PK SAMPLE`.
pub fn key_flags(c: &ColumnInfo) -> String {
    let mut v = Vec::new();
    if c.in_partition_key {
        v.push("PART");
    }
    if c.in_sorting_key {
        v.push("SORT");
    }
    if c.in_primary_key {
        v.push("PK");
    }
    if c.in_sampling_key {
        v.push("SAMPLE");
    }
    v.join(" ")
}

/// Display order of the page's columns under its sort.
pub fn order(p: &TablePage) -> Vec<usize> {
    let Some(rows) = p.columns.ready() else {
        return Vec::new();
    };
    let mut idx: Vec<usize> = (0..rows.len()).collect();
    if let Some((c, dir)) = &p.columns_order {
        let key = |r: &ColumnRow| -> (u64, String) {
            match c.as_str() {
                "compressed" | "share" => (r.info.compressed, String::new()),
                "uncompressed" => (r.info.uncompressed, String::new()),
                "marks" => (r.marks, String::new()),
                "ratio" => (
                    (r.info.uncompressed as f64 / r.info.compressed.max(1) as f64 * 1000.0) as u64,
                    String::new(),
                ),
                "type" => (0, r.info.type_text.clone()),
                "codec" => (0, r.info.codec.clone()),
                _ => (0, r.info.name.clone()),
            }
        };
        idx.sort_by(|a, b| {
            let o = key(&rows[*a]).cmp(&key(&rows[*b]));
            match dir {
                SortDir::Ascending => o,
                SortDir::Descending => o.reverse(),
            }
        });
    }
    idx
}

fn state(s: &AppState) -> &TableState {
    thread_local! {
        static SPARE: &'static TableState = Box::leak(Box::new(TableState::new()));
    }
    match active_page(s) {
        Some(p) => &p.columns_table,
        None => SPARE.with(|t| *t),
    }
}

fn state_mut(s: &mut AppState) -> &mut TableState {
    match active_page_mut(s) {
        Some(p) => &mut p.columns_table,
        None => Box::leak(Box::new(TableState::new())),
    }
}

fn len(s: &AppState) -> usize {
    active_page(s)
        .and_then(|p| p.columns.ready())
        .map_or(0, Vec::len)
}

fn row_id(s: &AppState, i: usize) -> Cow<'_, str> {
    let name = active_page(s)
        .and_then(|p| {
            let at = *order(p).get(i)?;
            Some(p.columns.ready()?.get(at)?.info.name.clone())
        })
        .unwrap_or_default();
    Cow::Owned(crate::features::connections::key_part(&name))
}

fn size(n: u64, sized: bool) -> String {
    if sized { fmt_bytes(n) } else { "—".into() }
}

/// The Columns tab.
pub fn view(s: &AppState, id: crate::shell::TabId, p: &TablePage, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let rows = match &p.columns {
        Load::Ready(r) => r,
        Load::Failed(e) => return super::header::error_box(e, id, vcx),
        _ => return super::header::loading(k, "Reading columns…"),
    };
    let total: u64 = rows.iter().map(|r| r.info.compressed).sum();
    let sized = total > 0;
    let bar_fill = k.c.text_accent;
    let track = k.c.layer_02;
    let table = Table::new(state, state_mut, len, row_id)
        .name("Columns")
        .zebra(true)
        .column(
            TableColumn::new("name", "Name")
                .flex(1.0)
                .min(120.0)
                .sortable(),
        )
        .column(
            TableColumn::new("type", "Type")
                .flex(1.0)
                .min(150.0)
                .sortable(),
        )
        .column(TableColumn::new("keys", "Keys").width(120.0))
        .column(
            TableColumn::new("compressed", "Compressed")
                .width(100.0)
                .align(Align::End)
                .sortable(),
        )
        .column(
            TableColumn::new("uncompressed", "Uncompressed")
                .width(116.0)
                .align(Align::End)
                .sortable(),
        )
        .column(
            TableColumn::new("ratio", "Ratio")
                .width(64.0)
                .align(Align::End)
                .sortable(),
        )
        .column(TableColumn::new("share", "Share").width(120.0).sortable())
        .column(
            TableColumn::new("marks", "Marks")
                .width(80.0)
                .align(Align::End)
                .sortable(),
        )
        .column(TableColumn::new("default", "Default").flex(0.8).min(100.0))
        .column(
            TableColumn::new("codec", "Codec")
                .flex(0.8)
                .min(120.0)
                .sortable(),
        )
        .column(TableColumn::new("comment", "Comment").flex(1.0).min(120.0))
        .cell(move |s: &AppState, i: usize, c: &str| {
            let Some(p) = active_page(s) else {
                return Cell::text("");
            };
            let Some(r) = order(p)
                .get(i)
                .and_then(|j| p.columns.ready()?.get(*j).cloned())
            else {
                return Cell::text("");
            };
            let ci = &r.info;
            match c {
                "name" => Cell::text(ci.name.clone()),
                "type" => Cell::text(ci.type_text.clone()).mono(),
                "default" => Cell::text(
                    format!("{} {}", ci.default_kind, ci.default_expression)
                        .trim()
                        .to_owned(),
                )
                .mono(),
                "codec" => Cell::text(ci.codec.clone()).mono(),
                "compressed" => Cell::text(size(ci.compressed, sized)).mono(),
                "uncompressed" => Cell::text(size(ci.uncompressed, sized)).mono(),
                "ratio" => {
                    Cell::text(ratio(ci.compressed, ci.uncompressed).unwrap_or_else(|| "—".into()))
                        .mono()
                }
                "marks" => Cell::text(size(r.marks, sized)).mono(),
                "share" => {
                    let total: u64 = p
                        .columns
                        .ready()
                        .map_or(0, |c| c.iter().map(|r| r.info.compressed).sum());
                    if total == 0 {
                        return Cell::text("—");
                    }
                    let f = ci.compressed as f32 / total as f32;
                    Cell::el(
                        row()
                            .gap(6.0)
                            .center_y()
                            .w_full()
                            .child(
                                el().w(60.0)
                                    .h(6.0)
                                    .radius(3.0)
                                    .fill(track)
                                    .child(el().w(60.0 * f).h(6.0).radius(3.0).fill(bar_fill)),
                            )
                            .child(
                                text(format!("{:.0}%", f * 100.0))
                                    .font(crate::theme::kit().ty.small)
                                    .color(crate::theme::kit().c.text_muted),
                            ),
                    )
                }
                "keys" => Cell::text(key_flags(ci)).mono(),
                "comment" => Cell::text(ci.comment.clone()),
                _ => Cell::text(""),
            }
        })
        .on_sort(|s: &mut AppState, c: &str, dir: SortDir, _tx: &mut Tx| {
            if let Some(p) = active_page_mut(s) {
                p.columns_order = Some((c.to_owned(), dir));
            }
        })
        .build(s, k);
    let h = (rows.len() as f32 * 28.0 + 34.0).clamp(80.0, 560.0);
    col()
        .key("table/columns")
        .w_full()
        .h(h)
        .radius(k.radius.md)
        .fill(k.c.bg_base)
        .clip_rounded(k.radius.md)
        .child(
            row()
                .key("scroll")
                .w_full()
                .h_full()
                .scroll_x()
                .child(table.w(WIDTH).h_full()),
        )
}
