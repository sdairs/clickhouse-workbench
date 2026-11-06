//! The cell grid (D-15): each viewport row is one `rune::memo` on its version, holding
//! background rects (only where they differ from the default) and `rich` text segments placed
//! at their columns; the selection is a translucent layer over the rows, rebuilt only when it
//! changes; the cursor is one element bound to a `Live` rect.
//!
//! A text segment is a run of cells whose glyphs are known to take exactly one cell (ASCII,
//! Latin-1, box drawing and block elements). Any other character (wide, fallback, combined)
//! is a segment of its own at its column, so a fallback glyph with another advance can't drift
//! the rest of the row.

use std::cell::Cell as StdCell;

use rune::{Color, Cx, El, LoopSpec, PopupItem, PopupMenu, Span, Tx, col, el, rich, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize};
use wb_term::{Attrs, Cell, CursorShape, GridSnapshot, Rgb, RowSnapshot};

use super::input;
use super::metrics::{self, Metrics};
use super::{SessionId, TermView, TerminalSession};
use crate::feature::ViewCtx;
use crate::state::AppState;
use crate::theme::brand;

/// Padding between the dock card's edge and the grid (points).
pub const PAD: f32 = 6.0;

thread_local! {
    static ROW_BUILDS: StdCell<u64> = const { StdCell::new(0) };
}

/// How many row memos this thread has built (the damage test counts a commit's builds).
#[cfg(test)]
pub fn row_builds() -> u64 {
    ROW_BUILDS.get()
}

pub fn color(c: Rgb) -> Color {
    brand::srgb(((c.r as u32) << 16) | ((c.g as u32) << 8) | c.b as u32)
}

/// A started session's grid: `terminal/view` with its rows, selection, find highlights, the
/// ⌘-hover link and the cursor, and the exit line once the process has gone.
pub fn view(
    s: &AppState,
    t: &TerminalSession,
    v: &TermView,
    cx: &mut Cx<AppState>,
    vcx: &mut ViewCtx<'_>,
) -> El {
    metrics::observe(cx.layout_size(metrics::PROBE_KEY).map(|s| s[0]));
    let m = metrics::current();
    let snap = &v.snap;
    // The live handle may be set from here: the first layouts can still move the metrics.
    v.cursor.set(cursor_rect(snap, m, v.preedit.is_some()));
    let (cols, rows) = (snap.size.cols, snap.size.rows);
    let (gw, gh) = (cols as f32 * m.cell_w, rows as f32 * m.cell_h);

    let mut grid = el()
        .key("terminal/grid")
        .size(gw, gh)
        .fill(color(snap.default_bg));
    let row_stack = col().key("terminal/rows").size(gw, gh).children(
        snap.rows
            .iter()
            .enumerate()
            .map(|(i, r)| memo_row(i, r, snap, m)),
    );
    grid = grid.child(row_stack.absolute(0.0, 0.0));
    if let Some(hl) = super::find::highlight_layer(&s.terminal.find, t.id, snap, m) {
        grid = grid.child(hl);
    }
    if let Some(sel) = selection_layer(snap, m) {
        grid = grid.child(sel);
    }
    if let Some(link) = super::links::hover_layer(&s.terminal.links, t.id, snap, m) {
        grid = grid.child(link);
    }
    grid = grid.child(cursor(v, m));
    if let Some(p) = &v.preedit {
        grid = grid.child(preedit(p, snap, m));
    }

    let mut body = col()
        .key("terminal/view")
        .role("textbox")
        .label(t.title_text(&s.terminal.profiles))
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .padding(PAD)
        .gap(6.0)
        .fill(color(snap.default_bg))
        .clip_soft(0.0)
        .focusable(true)
        .focus_ring(1.0, -1.0, vcx.th.kit.c.border_focus)
        .cursor(rune::Cursor::Text)
        .on_key(input::on_key)
        .on_physical_input(input::on_physical)
        .on_drag(input::on_drag)
        .on_wheel(input::on_wheel)
        .on_pointer_move_local(input::on_pointer_move)
        .on_secondary_press_local(input::on_secondary)
        .on_layout_tx(input::on_layout)
        .child(
            text(metrics::PROBE)
                .key(metrics::PROBE_KEY)
                .font(metrics::style())
                .absolute(0.0, 0.0)
                .opacity(0.0)
                .inert()
                .a11y_hidden(),
        )
        .child(whole_rows(grid, cx, m, rows, gw, v.exit.is_some()));
    if let Some(e) = &v.exit {
        body = body.child(exited(t.id, e, vcx));
    }
    body
}

/// `grid` cut to the whole rows `terminal/view` has room for (FU-05). The PTY is resized to fit
/// on layout, so this only bites until that lands (a first frame, a replayed scene, a resize in
/// flight): the last row is never drawn in half.
fn whole_rows(
    grid: El,
    cx: &mut Cx<AppState>,
    m: metrics::Metrics,
    rows: u16,
    gw: f32,
    exited: bool,
) -> El {
    let reserve = if exited { 24.0 + 6.0 } else { 0.0 };
    let room = cx.layout_with("terminal/view", move |r| {
        ((r[3] - 2.0 * PAD - reserve) / m.cell_h).floor().max(1.0) as u16
    });
    match room {
        Some(fit) if fit < rows => el()
            .key("terminal/grid-clip")
            .size(gw, fit as f32 * m.cell_h)
            .clip_soft(0.0)
            .child(grid),
        _ => grid,
    }
}

/// The line under the grid once the process exited, with Restart and Close; the grid stays
/// readable above it.
fn exited(id: SessionId, e: &wb_term::ExitStatus, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let (glyph, msg, c) = if e.success() {
        ("✓", "Process exited".to_owned(), k.c.text_muted)
    } else {
        (
            "✕",
            format!("Process exited with code {}", e.exit_code()),
            k.c.danger.fg,
        )
    };
    row()
        .key("terminal/exited")
        .role("status")
        .label(msg.clone())
        .gap(6.0)
        .center_y()
        .child(text(glyph).font(k.ty.small).color(c).a11y_hidden())
        .child(
            text(msg)
                .font(k.ty.small)
                .color(k.c.text_muted)
                .a11y_hidden(),
        )
        .child(el().w(6.0))
        .child(
            Button::new("Restart")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut AppState| super::dock::restart(s, id))
                .build(k)
                .key("terminal/exited/restart"),
        )
        .child(
            Button::new("Close")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut AppState| super::close::close_now(s, id))
                .build(k)
                .key("terminal/exited/close"),
        )
}

fn memo_row(i: usize, r: &RowSnapshot, snap: &GridSnapshot, m: Metrics) -> El {
    let (fg, bg, cols) = (snap.default_fg, snap.default_bg, snap.size.cols);
    rune::memo(
        format!("terminal/row/{i}"),
        (r.version, fg, bg, cols, m.key()),
        || {
            ROW_BUILDS.set(ROW_BUILDS.get() + 1);
            build_row(r, fg, bg, cols, m)
        },
    )
}

/// Characters whose glyph is one cell wide in the grid font: they may share a text segment.
fn single_advance(c: char) -> bool {
    matches!(c as u32, 0x20..=0x7e | 0xa0..=0xff | 0x2500..=0x259f)
}

/// What a cell's text looks like (the parts a `Span` carries).
#[derive(Clone, Copy, PartialEq)]
struct Look {
    fg: Rgb,
    bold: bool,
    italic: bool,
    underline: bool,
}

impl Look {
    fn of(c: &Cell) -> Look {
        Look {
            fg: c.fg,
            bold: c.attrs.contains(Attrs::BOLD),
            italic: c.attrs.contains(Attrs::ITALIC),
            underline: c
                .attrs
                .intersects(Attrs::UNDERLINE | Attrs::DOUBLE_UNDERLINE | Attrs::CURLY_UNDERLINE),
        }
    }

    fn span(self, start: usize, end: usize, default_fg: Rgb) -> Option<Span> {
        let plain = Look {
            fg: default_fg,
            bold: false,
            italic: false,
            underline: false,
        };
        if self == plain {
            return None;
        }
        let mut s = Span::new(start, end);
        if self.fg != default_fg {
            s = s.color(color(self.fg));
        }
        if self.bold {
            s = s.bold();
        }
        if self.italic {
            s = s.italic();
        }
        if self.underline {
            s = s.underline(color(self.fg));
        }
        Some(s)
    }
}

/// A text segment being collected.
#[derive(Default)]
struct Segment {
    col: u16,
    text: String,
    spans: Vec<Span>,
    strikes: Vec<(usize, usize, Rgb)>,
    /// The current run of one look: (start byte, look).
    run: Option<(usize, Look)>,
}

impl Segment {
    fn close_run(&mut self, default_fg: Rgb) {
        if let Some((start, look)) = self.run.take()
            && let Some(s) = look.span(start, self.text.len(), default_fg)
        {
            self.spans.push(s);
        }
    }

    fn push(&mut self, cell: &Cell, marks: Option<&str>, default_fg: Rgb) {
        let look = Look::of(cell);
        if self.run.is_none_or(|(_, l)| l != look) {
            self.close_run(default_fg);
            self.run = Some((self.text.len(), look));
        }
        let start = self.text.len();
        if cell.attrs.contains(Attrs::HIDDEN) {
            self.text.push(' ');
        } else {
            self.text.push(cell.ch);
            if let Some(m) = marks {
                self.text.push_str(m);
            }
        }
        if cell.attrs.contains(Attrs::STRIKE) {
            self.strikes.push((start, self.text.len(), cell.fg));
        }
    }

    fn build(mut self, default_fg: Rgb, m: Metrics) -> El {
        self.close_run(default_fg);
        let strikes = self
            .strikes
            .into_iter()
            .map(|(a, b, c)| (a, b, Some(color(c))));
        rich(self.text, self.spans)
            .font(metrics::style())
            .color(color(default_fg))
            .strikes(strikes)
            .absolute(self.col as f32 * m.cell_w, 0.0)
            .a11y_hidden()
    }
}

/// A blank cell nothing is drawn for (its background is a rect, if it has one).
fn blank(c: &Cell) -> bool {
    (c.ch == ' ' || c.attrs.contains(Attrs::HIDDEN))
        && !c.attrs.intersects(
            Attrs::UNDERLINE | Attrs::DOUBLE_UNDERLINE | Attrs::CURLY_UNDERLINE | Attrs::STRIKE,
        )
}

fn build_row(r: &RowSnapshot, fg: Rgb, bg: Rgb, cols: u16, m: Metrics) -> El {
    let mut out = row()
        .role("row")
        .label(r.text())
        .size(cols as f32 * m.cell_w, m.cell_h);
    // Backgrounds: one rect per run of a non-default colour.
    let mut c0 = 0usize;
    while c0 < r.cells.len() {
        let b = r.cells[c0].bg;
        let mut c1 = c0 + 1;
        while c1 < r.cells.len() && r.cells[c1].bg == b {
            c1 += 1;
        }
        if b != bg {
            out = out.child(
                el().absolute(c0 as f32 * m.cell_w, 0.0)
                    .size((c1 - c0) as f32 * m.cell_w, m.cell_h)
                    .fill(color(b)),
            );
        }
        c0 = c1;
    }
    // Text segments.
    let marks = |col: usize| {
        r.combining
            .iter()
            .find(|(c, _)| *c as usize == col)
            .map(|(_, s)| s.as_str())
    };
    let mut seg: Option<Segment> = None;
    let mut pending_blanks = 0u16;
    let flush = |seg: &mut Option<Segment>, out: El| match seg.take() {
        Some(s) => out.child(s.build(fg, m)),
        None => out,
    };
    for (col, cell) in r.cells.iter().enumerate() {
        if cell.width == 0 {
            continue;
        }
        if blank(cell) {
            pending_blanks += 1;
            continue;
        }
        let mk = marks(col);
        let alone = cell.width > 1 || mk.is_some() || !single_advance(cell.ch);
        if alone || pending_blanks > 1 {
            out = flush(&mut seg, out);
        } else if let Some(s) = seg.as_mut() {
            // A single blank between two words stays inside the segment.
            for _ in 0..pending_blanks {
                s.push(&Cell::blank(fg, bg), None, fg);
            }
        }
        pending_blanks = 0;
        let s = seg.get_or_insert_with(|| Segment {
            col: col as u16,
            ..Segment::default()
        });
        s.push(cell, mk, fg);
        if alone {
            out = flush(&mut seg, out);
        }
    }
    flush(&mut seg, out)
}

/// The selection as translucent rects over the rows, memoized on the selection.
fn selection_layer(snap: &GridSnapshot, m: Metrics) -> Option<El> {
    let sel = snap.selection?;
    let (cols, rows, off) = (snap.size.cols, snap.size.rows, snap.display_offset);
    Some(rune::memo(
        "terminal/selection",
        (sel, off, cols, rows, m.key()),
        || {
            let fill = brand::PRIMARY_300.alpha(0.3);
            let rects = (0..rows).filter_map(|r| {
                let line = r as i64 - off as i64;
                let span = sel.cols_in_line(line, cols)?;
                Some(
                    el().absolute(span.start as f32 * m.cell_w, r as f32 * m.cell_h)
                        .size((span.end - span.start) as f32 * m.cell_w, m.cell_h)
                        .fill(fill),
                )
            });
            el().absolute(0.0, 0.0)
                .size(cols as f32 * m.cell_w, rows as f32 * m.cell_h)
                .a11y_hidden()
                .children(rects)
        },
    ))
}

/// The cursor's rect in grid points: zero-sized when hidden, scrolled away or under an IME
/// composition (which draws its own caret).
pub fn cursor_rect(snap: &GridSnapshot, m: Metrics, composing: bool) -> [f32; 4] {
    let c = snap.cursor;
    if !c.visible || composing || snap.rows.is_empty() {
        return [0.0; 4];
    }
    let wide = snap
        .rows
        .get(c.row as usize)
        .and_then(|r| r.cells.get(c.col as usize))
        .is_some_and(|cell| cell.width == 2);
    let (x, y) = (c.col as f32 * m.cell_w, c.row as f32 * m.cell_h);
    let w = if wide { 2.0 * m.cell_w } else { m.cell_w };
    match c.shape {
        CursorShape::Block | CursorShape::HollowBlock => [x, y, w, m.cell_h],
        CursorShape::Beam => [x, y, 1.5, m.cell_h],
        CursorShape::Underline => [x, y + m.cell_h - 2.0, w, 2.0],
    }
}

fn cursor(v: &TermView, m: Metrics) -> El {
    let hollow = !v.focused || v.snap.cursor.shape == CursorShape::HollowBlock;
    let c = brand::PRIMARY_300;
    let mut e = el()
        .key("terminal/cursor")
        .absolute(0.0, 0.0)
        .size(m.cell_w, m.cell_h)
        .live_rect(&v.cursor)
        .a11y_hidden();
    e = if hollow {
        e.border(1.0, c)
    } else {
        e.fill(c.alpha(0.55))
    };
    if v.focused {
        e = e.ime_cursor();
    }
    if v.snap.cursor.blinking && v.focused {
        // Rune holds a loop still under Reduce Motion.
        e = e.looping(LoopSpec::opacity(1.0, 0.0, 0.0, 1.0));
    }
    e
}

/// An IME composition, drawn at the cursor and underlined.
fn preedit(p: &str, snap: &GridSnapshot, m: Metrics) -> El {
    let c = snap.cursor;
    let n = p.len();
    rich(
        p.to_owned(),
        vec![Span::new(0, n).underline(brand::PRIMARY_300)],
    )
    .key("terminal/preedit")
    .font(metrics::style())
    .color(color(snap.default_fg))
    .fill(color(snap.default_bg))
    .absolute(c.col as f32 * m.cell_w, c.row as f32 * m.cell_h)
}

/// The context menu: Copy, Paste, Select All, Clear, Clear Scrollback.
pub fn context_menu(has_selection: bool) -> PopupMenu {
    PopupMenu::new()
        .item(PopupItem::new("copy", "Copy").enabled(has_selection))
        .item(PopupItem::new("paste", "Paste"))
        .item(PopupItem::new("select-all", "Select All"))
        .separator()
        .item(PopupItem::new("clear", "Clear"))
        .item(PopupItem::new("clear-scrollback", "Clear Scrollback"))
}

/// Runs a context-menu pick.
pub fn pick(s: &mut AppState, id: Option<&str>, tx: &mut Tx) {
    match id {
        Some("copy") => input::copy(s, tx),
        Some("paste") => input::paste(tx),
        Some("select-all") => input::select_all(s),
        Some("clear") => input::clear(s, false),
        Some("clear-scrollback") => input::clear(s, true),
        _ => {}
    }
}
