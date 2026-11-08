//! The results grid (WB-026 "Grid"): a `rune_kit::Table` over a [`ResultEntry`]'s rows, found
//! through an [`EntrySource`] (Rune's table takes `fn` pointers, so the source is a type, not a
//! closure). One column per schema column (id `c<j>`, its type beside the name, width sampled
//! from the first 200 rows) after a faint row-number column; typed cells from
//! [`render_cell`](super::cell::render_cell); a cell cursor (Left/Right, the clicked cell) the
//! table itself lacks; Return, Space or a double click expands; ⌘C / ⇧⌘C copy; a context menu.
//! Row ids are source row indexes, so selection follows a row through a re-sort.

use std::borrow::Cow;

use rune::{Align, El, Key, KeyEvent, PointerPress, Span, Tx, col, el, rich, row, text};
use rune_kit::{
    Button, ButtonVariant, Cell, ControlSize, Dialog, Kit, MenuItem, SortDir, Table, TableColumn,
    TableState, TableStyle, context_menu,
};
use wb_query::result::ResultSet;
use wb_query::types::ChType;

use super::cell::{CellStyle, CellText, group_digits, raw_value, render_cell};
use super::copy::{copy_or_ask, in_list, row_json, to_tsv};
use super::entries::spaced;
use super::{GRID_KEY, ResultEntry, sort};
use crate::feature::ViewCtx;
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::state::AppState;

/// Where a grid finds its entry: the active query tab's (`super::ActiveEntry`), or WB-033's
/// table page. Sorts that run on a worker land through `sort::land`, which the results
/// feature's poll calls for query tabs; other sources call it from their own poll.
pub trait EntrySource: 'static {
    fn get(s: &AppState) -> Option<&ResultEntry>;
    fn get_mut(s: &mut AppState) -> Option<&mut ResultEntry>;
}

/// What a caller changes about the grid.
#[derive(Clone, Copy)]
pub struct GridOptions {
    /// `None` sorts the loaded rows client-side (the default); `Some` lets the caller sort on
    /// the server (WB-033) instead.
    pub on_sort: Option<fn(&mut AppState, &str, SortDir, &mut Tx)>,
    /// The first row's number in the row-number column.
    pub row_numbers_from: u64,
}

impl Default for GridOptions {
    fn default() -> Self {
        GridOptions {
            on_sort: None,
            row_numbers_from: 1,
        }
    }
}

/// The right-edge fade of a grid that scrolls sideways.
const FADE_W: f32 = 40.0;
/// The grid's width before its first layout (the query pane beside the schema pane).
const GUESS_W: f32 = 660.0;

/// A fade over the right edge of a sideways-scrolling table, laid over its container (no
/// measuring: the row is the container's width), so the last column reads as cut by the edge.
pub fn scroll_fade(k: &Kit) -> El {
    let bg = k.c.bg_base;
    row()
        .key("results/grid-more")
        .role("none")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .justify_end()
        .inert()
        .child(el().w(FADE_W).h_full().linear_gradient(
            std::f32::consts::FRAC_PI_2,
            [
                (0.0, bg.alpha(0.0)),
                (0.6, bg.alpha(0.85)),
                (1.0, bg.alpha(1.0)),
            ],
        ))
}

/// Rows sampled for column widths.
pub const SAMPLE_ROWS: usize = 200;
/// Sampled widths are clamped to this range (points).
pub const WIDTH_RANGE: (f32, f32) = (60.0, 480.0);

fn glyph_w(k: &Kit) -> f32 {
    k.ty.mono.size * 0.56
}

fn header_title(name: &str, ty: &str) -> String {
    format!("{name}  {ty}")
}

/// The header for a column `w` points wide: the name and type, the type ellipsized (never the
/// name, never mid-word in the name) when both don't fit (FU-11 item 7). `hg` is the header
/// font's average advance.
pub fn header_fit(name: &str, ty: &str, w: f32, hg: f32) -> String {
    let full = header_title(name, ty);
    let room = ((w - 24.0) / hg).floor().max(0.0) as usize;
    if full.chars().count() <= room {
        return full;
    }
    let keep = room.saturating_sub(name.chars().count() + 3);
    if keep < 3 {
        return name.to_owned();
    }
    let cut: String = ty.chars().take(keep).collect();
    format!("{name}  {cut}…")
}

/// The header of a column that starts `from` points into a viewport `view` points wide and is
/// `w` wide, as the grid first shows it (unscrolled): a column the edge cuts keeps its name
/// whole and ellipsizes its type to the part left of the edge (FU-16 item 4); a column wholly
/// inside or wholly past the edge gets [`header_fit`] at its own width.
pub fn header_at_edge(name: &str, ty: &str, from: f32, w: f32, view: f32, hg: f32) -> String {
    let fitted = header_fit(name, ty, w, hg);
    if from >= view || from + w <= view {
        return fitted;
    }
    // The visible part, less the fade's width, so the cut type reads "…" and not a clipped glyph.
    let visible = (view - from - FADE_W * 0.5).max(0.0);
    let edge = header_fit(name, ty, visible, hg);
    if edge.chars().count() < fitted.chars().count() {
        edge
    } else {
        fitted
    }
}

/// Each schema column's width from its header and the first [`SAMPLE_ROWS`] rows' text.
pub fn sample_widths(rs: &ResultSet, k: &Kit) -> Vec<f32> {
    let st = TableStyle::from_kit(k);
    let pad = st.cell_pad * 2.0 + 8.0;
    let g = glyph_w(k);
    // The header's proportional face averages about half its size per char; room for the
    // sort chevron.
    let hg = st.header_font.size * 0.52;
    rs.schema()
        .columns
        .iter()
        .enumerate()
        .map(|(j, c)| {
            let head = header_title(&c.name, &c.type_text).chars().count() as f32 * hg + 16.0;
            let body = (0..rs.len().min(SAMPLE_ROWS))
                .map(|r| render_cell(rs.cell(r, j), &c.ty).text.chars().count())
                .max()
                .unwrap_or(0) as f32
                * g;
            (head.max(body) + pad).clamp(WIDTH_RANGE.0, WIDTH_RANGE.1)
        })
        .collect()
}

/// A stand-in `TableState` for the frame a source has no entry (a tab closing under a handler).
fn spare() -> &'static TableState {
    thread_local! {
        static SPARE: &'static TableState = Box::leak(Box::new(TableState::new()));
    }
    SPARE.with(|s| *s)
}

fn state_of<E: EntrySource>(s: &AppState) -> &TableState {
    match E::get(s) {
        Some(e) => &e.table,
        None => spare(),
    }
}

fn state_mut<E: EntrySource>(s: &mut AppState) -> &mut TableState {
    match E::get_mut(s) {
        Some(e) => &mut e.table,
        // Only reachable from a handler queued for a grid that has since gone: a throwaway.
        None => Box::leak(Box::new(TableState::new())),
    }
}

fn len_of<E: EntrySource>(s: &AppState) -> usize {
    E::get(s).map_or(0, |e| e.rows.len())
}

fn row_id_of<E: EntrySource>(s: &AppState, i: usize) -> Cow<'_, str> {
    Cow::Owned(E::get(s).map_or(i, |e| e.source_row(i)).to_string())
}

/// The element key of a cell, the expand popover's anchor.
pub fn cell_key(row: usize, col: usize) -> String {
    format!("results/cell/{row}-{col}")
}

fn is_numeric_col(ty: &ChType) -> bool {
    matches!(ty.base().0, ChType::Int { .. } | ChType::Decimal { .. })
}

/// One cell's element: typed text, the cursor outline, hover tracking for the clicked column,
/// and the context menu.
fn cell_el<E: EntrySource>(
    ct: CellText,
    k: &'static Kit,
    cursor: bool,
    src: usize,
    j: usize,
) -> El {
    let st = TableStyle::from_kit(k);
    // Data cells use one font, the grid's mono (FU-11 item 7); style only sets the ink.
    let font = st.mono;
    let ink = match ct.style {
        CellStyle::Mono | CellStyle::Plain => k.c.text_base,
        CellStyle::Muted => k.c.text_muted,
        CellStyle::Null => k.c.text_faint,
    };
    let label = ct.text.clone();
    let t = match ct.style {
        CellStyle::Null => rich(ct.text, vec![Span::new(0, 4).italic()]),
        _ if !ct.faint.is_empty() => {
            let spans = ct
                .faint
                .iter()
                .map(|r| Span::new(r.start, r.end).color(k.c.text_faint))
                .collect();
            rich(ct.text, spans)
        }
        _ => text(ct.text),
    }
    .font(font)
    .color(ink)
    .align(ct.align)
    .truncate()
    .shrink()
    .min_w(0.0)
    .help_when_truncated(label);
    let mut w = row()
        .key(cell_key(src, j))
        .role("none")
        .w_full()
        .h(st.row_height - 6.0)
        .center_y()
        .min_w(0.0)
        .on_hover_change(move |s: &mut AppState, inside: bool, tx: &mut Tx| {
            if inside && let Some(e) = E::get_mut(s) {
                e.hover = Some((src, j));
            }
            tx.live_only();
        })
        .on_secondary_press(move |s: &mut AppState, p: PointerPress, _tx: &mut Tx| {
            if let Some(e) = E::get_mut(s) {
                e.table.select(src.to_string());
                e.cursor_col = j;
                e.menu = Some((p, src, j));
            }
        })
        .child(t);
    if ct.align == Align::End {
        w = w.justify_end();
    }
    if cursor {
        w = w.outline(1.0, 3.0, k.c.border_focus).radius(3.0);
    }
    w
}

/// The grid of `E`'s entry, with its context menu, expand popover and copy confirmation.
pub fn grid<E: EntrySource>(opts: GridOptions, s: &AppState, vcx: &mut ViewCtx<'_>) -> El {
    let k: &'static Kit = vcx.th.kit;
    let Some(e) = E::get(s) else {
        return col().key(GRID_KEY);
    };
    let schema = e.rows.schema_arc().clone();
    let widths = e
        .widths
        .clone()
        .unwrap_or_else(|| sample_widths(&e.rows, k).into());
    let g = glyph_w(k);
    let digits = (e.rows.len() as u64 + opts.row_numbers_from)
        .to_string()
        .len();
    let num_w = (digits as f32 * g + 24.0).max(44.0);
    let mut table = Table::new(state_of::<E>, state_mut::<E>, len_of::<E>, row_id_of::<E>)
        .name("Results")
        .zebra(true)
        .column(
            TableColumn::new("#", "#")
                .width(num_w)
                .min(36.0)
                .align(Align::End)
                .resizable(false),
        );
    let mut total = num_w;
    // The viewport's width (last layout), to fit the header the right edge cuts.
    let view_w = rune::memo::layout_with("results/grid-scroll", |r| r[2]).unwrap_or(GUESS_W);
    for (j, c) in schema.columns.iter().enumerate() {
        let id = format!("c{j}");
        let w = e
            .table
            .column_width(&id)
            .unwrap_or_else(|| widths.get(j).copied().unwrap_or(120.0))
            .clamp(40.0, 1200.0);
        let from = total;
        total += w;
        let align = if c.ty.is_numeric() {
            Align::End
        } else {
            Align::Start
        };
        let hg = TableStyle::from_kit(k).header_font.size * 0.52;
        table = table.column(
            TableColumn::new(
                id,
                header_at_edge(&c.name, &c.type_text, from, w, view_w, hg),
            )
            .width(widths.get(j).copied().unwrap_or(120.0))
            .min(40.0)
            .max(1200.0)
            .align(align)
            .sortable()
            .resizable(true),
        );
    }
    let from = opts.row_numbers_from;
    let table = table
        .cell(move |s: &AppState, i, colid| {
            let Some(e) = E::get(s) else {
                return Cell::text("");
            };
            let src = e.source_row(i);
            if colid == "#" {
                return Cell::text((src as u64 + from).to_string())
                    .mono()
                    .color(k.c.text_faint);
            }
            let Some(j) = sort::column_of(colid) else {
                return Cell::text("");
            };
            let Some(meta) = e.rows.schema().columns.get(j) else {
                return Cell::text("");
            };
            let mut ct = render_cell(e.rows.cell(src, j), &meta.ty);
            if e.group_digits.contains(&j) && ct.style == CellStyle::Mono {
                ct.text = group_digits(&ct.text);
            }
            let cursor = e.cursor_cell() == Some((src, j));
            Cell::el(cell_el::<E>(ct, k, cursor, src, j))
        })
        .on_sort(move |s: &mut AppState, colid: &str, dir, tx: &mut Tx| {
            if let Some(f) = opts.on_sort {
                return f(s, colid, dir, tx);
            }
            let waker = s.services.waker();
            if let Some(e) = E::get_mut(s) {
                sort::on_sort(e, colid, dir, waker);
                sort::wake_while_pending(e, tx);
            }
        })
        .on_select(|s: &mut AppState, id: &str, _tx: &mut Tx| {
            if let Some(e) = E::get_mut(s)
                && let Some((r, c)) = e.hover
                && id.parse() == Ok(r)
            {
                e.cursor_col = c;
            }
        })
        .on_open(|s: &mut AppState, id: &str, _tx: &mut Tx| {
            if let Some(e) = E::get_mut(s)
                && let Ok(r) = id.parse::<usize>()
            {
                let cols = e.rows.schema().columns.len();
                if cols > 0 {
                    e.expanded = Some((r, e.cursor_col.min(cols - 1)));
                }
            }
        })
        .build(s, k);
    let empty = e.rows.is_empty();
    let body = if empty {
        col()
            .w(total)
            .child(table.h(TableStyle::from_kit(k).header_height + 2.0))
            .child(
                text("No rows")
                    .key("results/empty-rows")
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .padding(12.0),
            )
    } else {
        table.w(total).h_full()
    };
    let scroller = row()
        .key("results/grid-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll_x()
        .child(body);
    let mut root = col()
        .key(GRID_KEY)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .radius(k.radius.md)
        .fill(k.c.bg_base)
        .clip_rounded(k.radius.md)
        .on_key(|s: &mut AppState, ev: &KeyEvent, tx: &mut Tx| on_key::<E>(s, ev, tx))
        .child(scroller);
    // Wider than the pane: a fade at the right edge says the grid scrolls sideways.
    // Before the first layout (a one-frame snapshot) the pane's width is guessed.
    let overflows = rune::memo::layout_with("results/grid-scroll", move |r| r[2] + 1.0 < total)
        .unwrap_or(total > GUESS_W);
    if overflows {
        root = root.child(scroll_fade(k));
    }
    root = root.child(menu::<E>(s, vcx));
    super::expand::popover::<E>(s, vcx);
    copy_ask::<E>(s, vcx);
    root
}

/// Keys the table passes on: Left/Right move the cell cursor, Space expands, ⌘C and ⇧⌘C copy,
/// Escape closes the expanded cell.
fn on_key<E: EntrySource>(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let m = ev.mods;
    let plain = !m.cmd && !m.alt && !m.ctrl && !m.shift;
    if let Key::Command(c) = &ev.key
        && c.eq_ignore_ascii_case(&'c')
        && !m.alt
    {
        copy_rows::<E>(s, m.shift, tx);
        return true;
    }
    let Some(e) = E::get_mut(s) else {
        return false;
    };
    match &ev.key {
        Key::Escape if e.expanded.is_some() => {
            e.expanded = None;
            true
        }
        Key::Left | Key::Right if plain => {
            let cols = e.rows.schema().columns.len();
            if cols == 0 {
                return false;
            }
            let c = e.cursor_col.min(cols - 1);
            e.cursor_col = if ev.key == Key::Left {
                c.saturating_sub(1)
            } else {
                (c + 1).min(cols - 1)
            };
            if let Some((r, c)) = e.cursor_cell() {
                tx.scroll_into_view(cell_key(r, c));
            }
            true
        }
        Key::Text(t) if t == " " && plain => {
            expand_cursor::<E>(s, tx);
            true
        }
        _ => false,
    }
}

/// ⌘C / ⇧⌘C: the selected rows (or the cursor row) as TSV, with a header line when asked.
pub fn copy_rows<E: EntrySource>(s: &mut AppState, header: bool, _tx: &mut Tx) {
    let Some(e) = E::get_mut(s) else {
        return;
    };
    let rows = e.selected_rows();
    if rows.is_empty() {
        return;
    }
    let text = to_tsv(&e.rows, rows.into_iter(), header);
    copy_or_ask(text, &mut e.copy_ask, _tx);
}

/// Opens the expand popover on the cell cursor.
pub fn expand_cursor<E: EntrySource>(s: &mut AppState, _tx: &mut Tx) {
    if let Some(e) = E::get_mut(s) {
        e.expanded = e.cursor_cell();
    }
}

/// The notices above the grid: the row cap, and a sort of capped rows.
pub fn notices(e: &ResultEntry, vcx: &mut ViewCtx<'_>) -> Vec<El> {
    let k = vcx.th.kit;
    let mut v = Vec::new();
    if e.pane_id() != "results" || !e.rows.is_capped() {
        return v;
    }
    let n = spaced(e.rows.len() as u64);
    let toast = |title: &'static str| {
        move |s: &mut AppState| {
            s.toasts.push(ToastSpec {
                key: format!("results-{}", title.to_lowercase().replace(' ', "-")),
                title: title.into(),
                body: Some("This isn't available in this build yet.".into()),
                kind: ToastKind::Info,
                action: None,
            })
        }
    };
    v.push(
        row()
            .key("results/cap-notice")
            .role("status")
            .w_full()
            .px(10.0)
            .py(6.0)
            .gap(8.0)
            .center_y()
            .radius(k.radius.sm)
            .fill(k.c.warning.bg)
            .child(
                text(format!(
                    "⚠ Showing the first {n} rows. The query was stopped there. Export streams the full result."
                ))
                .key("results/cap-notice/text")
                .font(k.ty.small)
                .color(k.c.warning.fg)
                .grow(1.0)
                .shrink()
                .wrap(),
            )
            .child(
                Button::new("Export…")
                    .control_size(ControlSize::Small)
                    .on_press(crate::features::export::menu::open_from_notice)
                    .build(k)
                    .key("results/export"),
            )
            .child(
                Button::new("Change limit")
                    .control_size(ControlSize::Small)
                    .variant(ButtonVariant::Ghost)
                    .on_press(toast("Change limit"))
                    .build(k)
                    .key("results/change-limit"),
            ),
    );
    if e.perm.is_some() {
        v.push(
            text(format!(
                "Sorted the {n} loaded rows, not the full result — add ORDER BY to sort on the server."
            ))
            .key("results/sort-notice")
            .font(k.ty.small)
            .color(k.c.text_muted),
        );
    }
    v
}

/// The cell context menu (opened by a secondary press on a cell), built into the overlay layer;
/// returns its zero-size trigger.
fn menu<E: EntrySource>(s: &AppState, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let trigger = el().key("results/menu-anchor").w(0.0).h(0.0);
    let Some(e) = E::get(s) else {
        return trigger;
    };
    let Some((p, r, c)) = e.menu else {
        return trigger;
    };
    let numeric = e
        .rows
        .schema()
        .columns
        .get(c)
        .is_some_and(|m| is_numeric_col(&m.ty));
    let grouped = e.group_digits.contains(&c);
    fn act<E: EntrySource>(
        f: impl Fn(&mut ResultEntry, &mut Tx) + 'static,
    ) -> impl Fn(&mut AppState, &mut Tx) + 'static {
        move |s: &mut AppState, tx: &mut Tx| {
            if let Some(e) = E::get_mut(s) {
                e.menu = None;
                f(e, tx);
            }
        }
    }
    let mut m = context_menu("results/menu", trigger, Some(p))
        .item(MenuItem::new("Expand").on_select_tx(act::<E>(move |e, _| e.expanded = Some((r, c)))))
        .separator()
        .item(
            MenuItem::new("Copy value")
                .on_select_tx(act::<E>(move |e, tx| tx.copy(raw_value(e.rows.cell(r, c))))),
        )
        .item(
            MenuItem::new("Copy row as JSON")
                .on_select_tx(act::<E>(move |e, tx| tx.copy(row_json(&e.rows, r)))),
        )
        .item(
            MenuItem::new("Copy column name").on_select_tx(act::<E>(move |e, tx| {
                if let Some(m) = e.rows.schema().columns.get(c) {
                    tx.copy(m.name.clone())
                }
            })),
        )
        .item(
            MenuItem::new("Copy as IN (…) list").on_select_tx(act::<E>(move |e, tx| {
                let rows = e.selected_rows();
                tx.copy(in_list(&e.rows, c, rows.into_iter()))
            })),
        )
        .item(
            MenuItem::new("Copy rows")
                .shortcut("⌘C")
                .on_select_tx(act::<E>(|e, tx| {
                    let rows = e.selected_rows();
                    copy_or_ask(
                        to_tsv(&e.rows, rows.into_iter(), false),
                        &mut e.copy_ask,
                        tx,
                    )
                })),
        )
        .item(
            MenuItem::new("Copy rows with header")
                .shortcut("⇧⌘C")
                .on_select_tx(act::<E>(|e, tx| {
                    let rows = e.selected_rows();
                    copy_or_ask(to_tsv(&e.rows, rows.into_iter(), true), &mut e.copy_ask, tx)
                })),
        );
    if numeric {
        m = m
            .separator()
            .item(
                MenuItem::new("Group digits")
                    .checked(grouped)
                    .on_select_tx(act::<E>(move |e, _| {
                        if !e.group_digits.remove(&c) {
                            e.group_digits.insert(c);
                        }
                    })),
            );
    }
    m.on_close(|s: &mut AppState| {
        if let Some(e) = E::get_mut(s) {
            e.menu = None;
        }
    })
    .build(k, vcx.layer)
}

/// "Copy 63 MB?" for copies over 50 MB.
fn copy_ask<E: EntrySource>(s: &AppState, vcx: &mut ViewCtx<'_>) {
    let k = vcx.th.kit;
    let Some(text) = E::get(s).and_then(|e| e.copy_ask.as_ref()) else {
        return;
    };
    let mb = text.len() as f64 / 1e6;
    let buttons = row()
        .gap(8.0)
        .child(
            Button::new("Cancel")
                .on_press(|s: &mut AppState| {
                    if let Some(e) = E::get_mut(s) {
                        e.copy_ask = None;
                    }
                })
                .build(k)
                .key("results/copy-cancel"),
        )
        .child(
            Button::new("Copy anyway")
                .variant(ButtonVariant::Contrast)
                .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                    if let Some(t) = E::get_mut(s).and_then(|e| e.copy_ask.take()) {
                        tx.copy(t);
                    }
                })
                .build(k)
                .key("results/copy-confirm"),
        );
    Dialog::new("results/copy-ask", format!("Copy {mb:.0} MB?"))
        .open(true)
        .description("Large copies can take a while to paste.")
        .child(buttons)
        .on_close(|s: &mut AppState| {
            if let Some(e) = E::get_mut(s) {
                e.copy_ask = None;
            }
        })
        .build(k, vcx.layer);
}
