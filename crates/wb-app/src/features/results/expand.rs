//! The expand popover (WB-026 "Expand popover"): the cell's value pretty-printed (JSON indented
//! by two, strings with their real line breaks), syntax-coloured, selectable, with a Copy button
//! and its byte and char counts, anchored to the cell. Escape or a click outside closes it.

use rune::{El, ScrollSpec, Tx, col, rich, row, text};
use rune_kit::syntax::{SyntaxTheme, highlight};
use rune_kit::{Button, ControlSize, Placement, popover};

use super::cell::{pretty, raw_value};
use super::grid::{EntrySource, cell_key};
use crate::feature::ViewCtx;
use crate::state::AppState;

/// Text shown at most (1 MiB).
pub const SHOW_LIMIT: usize = 1 << 20;

/// `text` cut to at most `limit` bytes on a char boundary.
fn cut(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn close<E: EntrySource>(s: &mut AppState) {
    if let Some(e) = E::get_mut(s) {
        e.expanded = None;
    }
}

/// The popover's width (points).
const POPOVER_W: f32 = 520.0;

/// Builds the open popover of `E`'s entry into the overlay layer.
pub fn popover<E: EntrySource>(s: &AppState, vcx: &mut ViewCtx<'_>) {
    let k = vcx.th.kit;
    let Some(e) = E::get(s) else {
        return;
    };
    let Some((r, c)) = e.expanded else {
        return;
    };
    let Some(meta) = e.rows.schema().columns.get(c) else {
        return;
    };
    if r >= e.rows.len() {
        return;
    }
    let cell = e.rows.cell(r, c);
    let (full, lang) = pretty(cell);
    let shown = cut(&full, SHOW_LIMIT);
    let spans = match lang {
        Some(l) => SyntaxTheme::from_kit(k).spans(&highlight(Some(l), shown), 0),
        None => Vec::new(),
    };
    let raw = raw_value(cell);
    let counts = format!("{} chars · {} bytes", raw.chars().count(), raw.len());
    let head = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(format!("{} · {}", meta.name, meta.type_text))
                        .font(k.ty.small_medium)
                        .color(k.c.text_strong)
                        .truncate(),
                )
                .child(
                    text(counts)
                        .key("results/expand/counts")
                        .font(k.ty.small)
                        .color(k.c.text_faint),
                ),
        )
        .child(
            Button::new("Copy")
                .control_size(ControlSize::Small)
                .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                    if let Some(e) = E::get(s)
                        && r < e.rows.len()
                    {
                        tx.copy(pretty(e.rows.cell(r, c)).0);
                    }
                })
                .build(k)
                .key("results/expand/copy"),
        );
    let mut body = col().w_full().gap(4.0).child(
        rich(shown.to_owned(), spans)
            .key("results/expand/text")
            .font(k.ty.mono)
            .color(k.c.text_base)
            .wrap()
            .selectable(true)
            .selection_color(k.selection()),
    );
    if shown.len() < full.len() {
        body = body.child(
            text("Showing the first 1 MiB.")
                .font(k.ty.small)
                .color(k.c.text_muted),
        );
    }
    let content: El = col()
        .key("results/expand")
        .role("dialog")
        .label(format!("{} value", meta.name))
        .w(POPOVER_W)
        .max_h(440.0)
        .padding(12.0)
        .gap(8.0)
        .modal(true, close::<E>)
        .child(head)
        .child(
            col()
                .w_full()
                .shrink()
                .min_h(0.0)
                .padding(8.0)
                .radius(k.radius.sm)
                .fill(k.c.layer_01)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(body),
        );
    let surface = popover::raised(k, content, k.radius.md);
    // Below the cell, unless that spills past the grid's right edge (over the inspector): then
    // over the grid's right edge instead (FU-05).
    let cell = cell_key(r, c);
    let spills = match (
        rune::memo::window_layout(&cell),
        rune::memo::window_layout(super::GRID_KEY),
    ) {
        (Some(cr), Some(gr)) => cr[0] + POPOVER_W > gr[0] + gr[2],
        _ => false,
    };
    let (anchor, placement) = if spills {
        (super::GRID_KEY, Placement::TopEnd)
    } else {
        (cell.as_str(), Placement::BottomStart)
    };
    vcx.layer
        .push(popover::anchored(k, surface, anchor, placement, 4.0));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cut_keeps_char_boundaries() {
        assert_eq!(cut("héllo", 2), "h");
        assert_eq!(cut("abc", 10), "abc");
    }
}
