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

/// The columns, in order: id and header.
pub const COLUMNS: [(&str, &str); 11] = [
    ("name", "Name"),
    ("type", "Type"),
    ("keys", "Keys"),
    ("compressed", "Compressed"),
    ("uncompressed", "Uncompressed"),
    ("ratio", "Ratio"),
    ("share", "Share"),
    ("marks", "Marks"),
    ("default", "Default"),
    ("codec", "Codec"),
    ("comment", "Comment"),
];

/// One key badge's width and gap: the Keys column is as wide as the most badges a column has.
const BADGE_W: f32 = 22.0;
const BADGE_GAP: f32 = 3.0;
/// The share bar.
const SHARE_BAR: f32 = 44.0;
/// Free-text columns (default, comment) stop growing here; the rest is in the tooltip.
const TEXT_CAP: f32 = 260.0;

/// The key badges: short label, full name (the tooltip), in `PART SORT PK SAMPLE` order.
pub fn key_badges(c: &ColumnInfo) -> Vec<(&'static str, &'static str)> {
    let mut v = Vec::new();
    if c.in_partition_key {
        v.push(("PT", "Partition key"));
    }
    if c.in_sorting_key {
        v.push(("S", "Sorting key"));
    }
    if c.in_primary_key {
        v.push(("P", "Primary key"));
    }
    if c.in_sampling_key {
        v.push(("Σ", "Sampling key"));
    }
    v
}

/// Every column's width from its header and its cells' text (FU-16 item 3): measured in the
/// cell's font, plus the cell padding and the sort chevron's room.
pub fn widths(rows: &[ColumnRow], k: &rune_kit::Kit) -> Vec<f32> {
    let st = rune_kit::TableStyle::from_kit(k);
    let pad = st.cell_pad * 2.0 + 4.0;
    let m = |t: &str, f: rune::TextStyle| rune::text::measure(t, &[], f, None).0;
    let total: u64 = rows.iter().map(|r| r.info.compressed).sum();
    let sized = total > 0;
    COLUMNS
        .iter()
        .map(|(id, title)| {
            let head = m(title, st.header_font) + 18.0;
            let body = match *id {
                "keys" => {
                    // As many badges as the busiest column has, so every row's line up.
                    let n = rows
                        .iter()
                        .map(|r| key_badges(&r.info).len())
                        .max()
                        .unwrap_or(0) as f32;
                    n * BADGE_W + (n - 1.0).max(0.0) * BADGE_GAP
                }
                "share" => SHARE_BAR + 6.0 + m("100%", k.ty.small),
                _ => rows
                    .iter()
                    .map(|r| {
                        let (t, font) = cell_text(r, id, sized, k);
                        m(&t, font)
                    })
                    .fold(0.0_f32, f32::max),
            };
            let w = head.max(body) + pad;
            match *id {
                "default" | "comment" => w.min(TEXT_CAP),
                _ => w,
            }
        })
        .collect()
}

/// A plain cell's text and font.
fn cell_text(r: &ColumnRow, id: &str, sized: bool, k: &rune_kit::Kit) -> (String, rune::TextStyle) {
    let ci = &r.info;
    let mono = rune_kit::TableStyle::from_kit(k).mono;
    match id {
        "name" => (ci.name.clone(), k.ty.ui),
        "type" => (ci.type_text.clone(), mono),
        "default" => (
            format!("{} {}", ci.default_kind, ci.default_expression)
                .trim()
                .to_owned(),
            mono,
        ),
        "codec" => (ci.codec.clone(), mono),
        "compressed" => (size(ci.compressed, sized), mono),
        "uncompressed" => (size(ci.uncompressed, sized), mono),
        "ratio" => (
            ratio(ci.compressed, ci.uncompressed).unwrap_or_else(|| "—".into()),
            mono,
        ),
        "marks" => (size(r.marks, sized), mono),
        "comment" => (ci.comment.clone(), k.ty.ui),
        _ => (String::new(), k.ty.ui),
    }
}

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

/// The Columns tab: every WB-033 column at its content's width; wider than the pane, the table
/// scrolls sideways under the fade, and a line under it says how many columns are past the edge
/// (FU-16 item 3).
pub fn view(s: &AppState, id: crate::shell::TabId, p: &TablePage, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let rows = match &p.columns {
        Load::Ready(r) => r,
        Load::Failed(e) => return super::header::error_box(e, id, p, vcx),
        _ => return super::header::loading(k, "Reading columns…"),
    };
    let widths = widths(rows, k);
    let total_w: f32 = widths.iter().sum();
    let bar_fill = k.c.text_accent;
    let track = k.c.layer_02;
    let mut table = Table::new(state, state_mut, len, row_id)
        .name("Columns")
        .zebra(true);
    for ((cid, title), w) in COLUMNS.iter().zip(&widths) {
        let mut c = TableColumn::new(*cid, *title).width(*w).min(*w);
        if matches!(*cid, "compressed" | "uncompressed" | "ratio" | "marks") {
            c = c.align(Align::End);
        }
        if !matches!(*cid, "keys" | "default" | "comment") {
            c = c.sortable();
        }
        table = table.column(c);
    }
    let table =
        table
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
                let total: u64 = p
                    .columns
                    .ready()
                    .map_or(0, |c| c.iter().map(|r| r.info.compressed).sum());
                let kit = crate::theme::kit();
                match c {
                    "share" => {
                        if total == 0 {
                            return Cell::text("—");
                        }
                        let f = r.info.compressed as f32 / total as f32;
                        Cell::el(
                            row()
                                .gap(6.0)
                                .center_y()
                                .w_full()
                                .child(
                                    el().w(SHARE_BAR).h(6.0).radius(3.0).fill(track).child(
                                        el().w(SHARE_BAR * f).h(6.0).radius(3.0).fill(bar_fill),
                                    ),
                                )
                                .child(
                                    text(format!("{:.0}%", f * 100.0))
                                        .font(kit.ty.small)
                                        .color(kit.c.text_muted),
                                ),
                        )
                    }
                    "keys" => {
                        let mut b = row().gap(BADGE_GAP).center_y();
                        for (short, full) in key_badges(&r.info) {
                            b = b.child(
                                row()
                                    .key(format!("table/columns/key/{short}"))
                                    .w(BADGE_W)
                                    .h(18.0)
                                    .center()
                                    .radius(kit.radius.sm)
                                    .border(1.0, kit.c.border_base)
                                    .label(full)
                                    .help(full)
                                    .child(
                                        text(short)
                                            .font(kit.ty.text_xsmall_medium)
                                            .color(kit.c.text_muted)
                                            .a11y_hidden(),
                                    ),
                            );
                        }
                        Cell::el(b)
                    }
                    "name" | "comment" => {
                        let (t, _) = cell_text(&r, c, total > 0, kit);
                        Cell::el(
                            text(t.clone())
                                .font(kit.ty.ui)
                                .color(kit.c.text_base)
                                .truncate()
                                .help_when_truncated(t)
                                .w_full()
                                .min_w(0.0),
                        )
                    }
                    _ => {
                        let (t, _) = cell_text(&r, c, total > 0, kit);
                        Cell::text(t).mono()
                    }
                }
            })
            .on_sort(|s: &mut AppState, c: &str, dir: SortDir, _tx: &mut Tx| {
                if let Some(p) = active_page_mut(s) {
                    p.columns_order = Some((c.to_owned(), dir));
                }
            })
            .build(s, k);
    let h = (rows.len() as f32 * 28.0 + 34.0).clamp(80.0, 560.0);
    let view_w = rune::memo::layout_with("table/columns/scroll", |r| r[2]).unwrap_or(690.0);
    let mut c = col().key("table/columns-tab").w_full().gap(6.0).child(
        col()
            .key("table/columns")
            .w_full()
            .h(h)
            .radius(k.radius.md)
            .fill(k.c.bg_base)
            .clip_rounded(k.radius.md)
            // Exactly as wide as its columns (no empty trailing column); wider than the pane
            // it scrolls sideways, and the fade says so.
            .child(
                row()
                    .key("table/columns/scroll")
                    .w_full()
                    .h_full()
                    .scroll_x()
                    .child(table.w(total_w).h_full()),
            )
            .child(crate::features::results::grid::scroll_fade(k)),
    );
    // How many columns are past the edge, unscrolled: the scroll cue in words.
    let mut x = 0.0;
    let past: Vec<&str> = COLUMNS
        .iter()
        .zip(&widths)
        .filter_map(|((_, title), w)| {
            x += w;
            (x > view_w + 0.5).then_some(*title)
        })
        .collect();
    if !past.is_empty() {
        c = c.child(
            text(format!(
                "{} more {} → scroll sideways: {}",
                past.len(),
                if past.len() == 1 { "column" } else { "columns" },
                past.join(", ")
            ))
            .key("table/columns/more")
            .font(k.ty.small)
            .color(k.c.text_muted)
            .truncate()
            .w_full(),
        );
    }
    c
}
