//! [`VtBackend`] over `alacritty_terminal`: `Term<Proxy>` fed by `vte::ansi::Processor`.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection as ASel, SelectionRange, SelectionType};
use alacritty_terminal::term::cell::{Cell as ACell, Flags};
use alacritty_terminal::term::{Config, Osc52, Term, TermDamage, TermMode};
use alacritty_terminal::vte::ansi::{
    self, Color, CursorShape as ACursorShape, NamedColor, Processor, StdSyncHandler,
};
use regex_automata::meta::Regex;
use regex_automata::util::syntax;

use super::osc::OscScanner;
use super::{BackendConfig, VtBackend};
use crate::TermSize;
use crate::selection::{BufPoint, Match, SearchQuery, SelKind, SelRange, Selection};
use crate::snapshot::{
    Attrs, Cell, Cursor, CursorShape, Damage, GridSnapshot, Modes, MouseMode, Rgb, RowSnapshot,
    TermEvent,
};

/// Collects `Term` events; drained after every feed.
#[derive(Clone, Default)]
struct Proxy(Arc<Mutex<Vec<Event>>>);

impl EventListener for Proxy {
    fn send_event(&self, event: Event) {
        if let Ok(mut q) = self.0.lock() {
            q.push(event);
        }
    }
}

struct Dims {
    cols: usize,
    lines: usize,
}

impl Dimensions for Dims {
    fn total_lines(&self) -> usize {
        self.lines
    }
    fn screen_lines(&self) -> usize {
        self.lines
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

fn dims(size: TermSize) -> Dims {
    let s = size.clamped();
    Dims {
        cols: s.cols as usize,
        lines: s.rows as usize,
    }
}

/// Link tables above this size are rebuilt from the visible rows.
const MAX_LINKS: usize = 4096;

pub(crate) struct AlacrittyBackend {
    term: Term<Proxy>,
    parser: Processor<StdSyncHandler>,
    proxy: Proxy,
    events: Vec<TermEvent>,
    osc: OscScanner,
    cfg: BackendConfig,
    size: TermSize,
    links: HashMap<String, u16>,
    link_list: Vec<Arc<str>>,
    /// Next snapshot recopies every row (scrollback cleared, link table reset).
    force_full: bool,
    seq: u64,
    last_offset: usize,
    /// The selection's text when it was set: a change means its cells were overwritten.
    sel_text: Option<String>,
}

impl AlacrittyBackend {
    pub(crate) fn new(size: TermSize, cfg: BackendConfig) -> Self {
        let size = size.clamped();
        let config = Config {
            scrolling_history: cfg.scrollback.min(BackendConfig::MAX_SCROLLBACK),
            semantic_escape_chars: cfg.semantic_escape_chars.clone(),
            kitty_keyboard: cfg.kitty_keyboard,
            osc52: Osc52::OnlyCopy,
            ..Config::default()
        };
        let proxy = Proxy::default();
        let term = Term::new(config, &dims(size), proxy.clone());
        AlacrittyBackend {
            term,
            parser: Processor::new(),
            proxy,
            events: Vec::new(),
            osc: OscScanner::default(),
            cfg,
            size,
            links: HashMap::new(),
            link_list: Vec::new(),
            force_full: true,
            seq: 0,
            last_offset: 0,
            sel_text: None,
        }
    }

    fn pump_events(&mut self) {
        let raw = match self.proxy.0.lock() {
            Ok(mut q) => std::mem::take(&mut *q),
            Err(_) => return,
        };
        for ev in raw {
            let mapped = match ev {
                Event::Title(t) => TermEvent::Title(t),
                Event::ResetTitle => TermEvent::ResetTitle,
                Event::Bell => TermEvent::Bell,
                Event::ClipboardStore(_, s) => TermEvent::ClipboardStore(s),
                Event::PtyWrite(s) => TermEvent::PtyWrite(s.into_bytes()),
                Event::ColorRequest(i, f) => {
                    let c = self.index_color(i);
                    TermEvent::PtyWrite(
                        f(ansi::Rgb {
                            r: c.r,
                            g: c.g,
                            b: c.b,
                        })
                        .into_bytes(),
                    )
                }
                Event::TextAreaSizeRequest(f) => {
                    let s = self.size;
                    let ws = WindowSize {
                        num_lines: s.rows,
                        num_cols: s.cols,
                        cell_width: s.cell_w_px,
                        cell_height: s.cell_h_px,
                    };
                    TermEvent::PtyWrite(f(ws).into_bytes())
                }
                // OSC 52 reads are refused (Osc52::OnlyCopy); the rest is UI-irrelevant.
                _ => continue,
            };
            self.events.push(mapped);
        }
    }

    fn index_color(&self, i: usize) -> Rgb {
        if let Some(c) = self.term.colors()[i] {
            return Rgb::new(c.r, c.g, c.b);
        }
        let p = &self.cfg.palette;
        match i {
            0..=255 => p.indexed(i as u8),
            257 => p.bg,
            258 => p.cursor,
            _ => p.fg,
        }
    }

    fn color(&self, c: Color) -> Rgb {
        match c {
            Color::Spec(rgb) => Rgb::new(rgb.r, rgb.g, rgb.b),
            Color::Indexed(i) => self.index_color(i as usize),
            Color::Named(n) => match n {
                NamedColor::Foreground | NamedColor::BrightForeground => self.index_color(256),
                NamedColor::Background => self.index_color(257),
                NamedColor::Cursor => self.index_color(258),
                NamedColor::DimForeground => self.index_color(256).scaled(2, 3),
                n if (n as usize) < 16 => self.index_color(n as usize),
                // Dim named colours: DimBlack.. map onto 0..8 scaled.
                n => self
                    .index_color((n as usize).saturating_sub(259) % 8)
                    .scaled(2, 3),
            },
        }
    }

    fn link_index(&mut self, uri: &str) -> u16 {
        if let Some(&i) = self.links.get(uri) {
            return i;
        }
        if self.link_list.len() >= MAX_LINKS {
            return 0;
        }
        self.link_list.push(Arc::from(uri));
        let i = self.link_list.len() as u16;
        self.links.insert(uri.to_owned(), i);
        i
    }

    fn convert(&mut self, c: &ACell) -> Cell {
        let f = c.flags;
        let mut fg = self.color(c.fg);
        let mut bg = self.color(c.bg);
        if f.contains(Flags::DIM) {
            fg = fg.scaled(2, 3);
        }
        if f.contains(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
        }
        let mut attrs = Attrs::empty();
        attrs.set(Attrs::BOLD, f.contains(Flags::BOLD));
        attrs.set(Attrs::DIM, f.contains(Flags::DIM));
        attrs.set(Attrs::ITALIC, f.contains(Flags::ITALIC));
        attrs.set(
            Attrs::UNDERLINE,
            f.intersects(Flags::UNDERLINE | Flags::DOTTED_UNDERLINE | Flags::DASHED_UNDERLINE),
        );
        attrs.set(Attrs::DOUBLE_UNDERLINE, f.contains(Flags::DOUBLE_UNDERLINE));
        attrs.set(Attrs::CURLY_UNDERLINE, f.contains(Flags::UNDERCURL));
        attrs.set(Attrs::STRIKE, f.contains(Flags::STRIKEOUT));
        attrs.set(Attrs::HIDDEN, f.contains(Flags::HIDDEN));
        let (ch, width) = if f.contains(Flags::WIDE_CHAR_SPACER) {
            (' ', 0)
        } else if f.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
            (' ', 1)
        } else if f.contains(Flags::WIDE_CHAR) {
            (c.c, 2)
        } else {
            (c.c, 1)
        };
        let link = match c.hyperlink() {
            Some(h) => self.link_index(h.uri()),
            None => 0,
        };
        Cell {
            ch: if ch == '\t' { ' ' } else { ch },
            fg,
            bg,
            attrs,
            width,
            link,
        }
    }

    fn build_row(&mut self, viewport_row: usize, offset: usize) -> RowSnapshot {
        let cols = self.term.columns();
        let line = Line(viewport_row as i32 - offset as i32);
        let mut cells = Vec::with_capacity(cols);
        let mut combining = Vec::new();
        let mut wrapped = false;
        for col in 0..cols {
            let ac = self.term.grid()[line][Column(col)].clone();
            if let Some(marks) = ac.zerowidth() {
                combining.push((col as u16, marks.iter().collect::<String>()));
            }
            if col + 1 == cols {
                wrapped = ac.flags.contains(Flags::WRAPLINE);
            }
            cells.push(self.convert(&ac));
        }
        RowSnapshot {
            version: 0,
            cells,
            wrapped,
            combining,
        }
    }

    fn to_point(&self, p: BufPoint) -> Point {
        let top = -(self.term.grid().history_size() as i64);
        let bottom = self.term.screen_lines() as i64 - 1;
        let line = p.line.clamp(top, bottom) as i32;
        let col = (p.col as usize).min(self.term.columns() - 1);
        Point::new(Line(line), Column(col))
    }

    fn to_asel(&self, sel: &Selection) -> ASel {
        let (start, end) = sel.ordered();
        let ty = match sel.kind {
            SelKind::Cells => SelectionType::Simple,
            SelKind::Words => SelectionType::Semantic,
            SelKind::Lines => SelectionType::Lines,
            SelKind::Block => SelectionType::Block,
        };
        let (a, b) = if sel.kind == SelKind::Block {
            (self.to_point(sel.anchor), self.to_point(sel.head))
        } else {
            (self.to_point(start), self.to_point(end))
        };
        let mut s = ASel::new(ty, a, Side::Left);
        s.update(b, Side::Right);
        s
    }

    fn range_text(&self, range: SelectionRange, kind: SelKind) -> String {
        let SelectionRange {
            start,
            end,
            is_block,
        } = range;
        let text = if is_block {
            let (c0, c1) = (start.column.min(end.column), start.column.max(end.column));
            let mut lines = Vec::new();
            for l in start.line.0..=end.line.0 {
                let a = Point::new(Line(l), c0);
                let b = Point::new(Line(l), c1);
                lines.push(self.term.bounds_to_string(a, b).replace('\n', ""));
            }
            lines.join("\n")
        } else {
            let mut t = self.term.bounds_to_string(start, end);
            if kind == SelKind::Lines {
                t.push('\n');
            }
            t
        };
        text.split('\n')
            .map(|l| l.trim_end_matches(' '))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn sel_range(&self) -> Option<SelRange> {
        let r = self.term.selection.as_ref()?.to_range(&self.term)?;
        let p = |pt: Point| BufPoint::new(pt.line.0 as i64, pt.column.0 as u16);
        Some(SelRange {
            start: p(r.start),
            end: p(r.end),
            block: r.is_block,
        })
    }

    /// Clear the selection once output changed the cells it covers. History lines can't be
    /// overwritten, so only a selection reaching the screen is checked.
    fn drop_overwritten_selection(&mut self) {
        let Some(range) = self.sel_range() else {
            self.term.selection = None;
            self.sel_text = None;
            return;
        };
        if range.end.line < 0 {
            return;
        }
        if self.selection_text() != self.sel_text {
            self.term.selection = None;
            self.sel_text = None;
        }
    }

    fn flush_if_expired(&mut self) {
        if self
            .parser
            .sync_timeout()
            .sync_timeout()
            .is_some_and(|t| t <= Instant::now())
        {
            self.flush_sync();
        }
    }
}

impl VtBackend for AlacrittyBackend {
    fn feed(&mut self, bytes: &[u8]) {
        self.flush_if_expired();
        let mut alt = Vec::new();
        self.osc.scan(bytes, &mut self.events, &mut alt);
        let mut pos = 0;
        for sw in alt {
            self.parser.advance(&mut self.term, &bytes[pos..sw.end]);
            pos = sw.end;
            if sw.enter != self.term.mode().contains(TermMode::ALT_SCREEN) {
                self.term.swap_alt();
            }
        }
        self.parser.advance(&mut self.term, &bytes[pos..]);
        self.pump_events();
    }

    fn resize(&mut self, size: TermSize) {
        let size = size.clamped();
        self.size = size;
        self.term.resize(dims(size));
    }

    fn snapshot(&mut self, into: &mut GridSnapshot) -> Damage {
        self.flush_if_expired();
        let rows = self.term.screen_lines();
        let offset = self.term.grid().display_offset();
        let mut damaged: Vec<usize> = match self.term.damage() {
            TermDamage::Full => (0..rows).collect(),
            TermDamage::Partial(it) => it.map(|d| d.line).filter(|&l| l < rows).collect(),
        };
        self.term.reset_damage();

        let reshaped = into.rows.len() != rows
            || into.size.cols != self.size.cols
            || into.size.rows != self.size.rows
            || into
                .rows
                .first()
                .is_some_and(|r| r.cells.len() != self.term.columns());
        if self.link_list.len() >= MAX_LINKS {
            self.links.clear();
            self.link_list.clear();
            self.force_full = true;
        }
        let full = reshaped || self.force_full;
        if full || offset != 0 || self.last_offset != offset {
            damaged = (0..rows).collect();
        }
        self.force_full = false;
        self.last_offset = offset;
        if reshaped {
            into.rows = vec![RowSnapshot::default(); rows];
        }

        let mut changed = Vec::new();
        damaged.sort_unstable();
        damaged.dedup();
        for r in damaged {
            let mut row = self.build_row(r, offset);
            let old = &into.rows[r];
            if !full
                && old.cells == row.cells
                && old.wrapped == row.wrapped
                && old.combining == row.combining
            {
                continue;
            }
            self.seq += 1;
            row.version = self.seq;
            into.rows[r] = row;
            changed.push(r as u16);
        }

        if !changed.is_empty() {
            self.drop_overwritten_selection();
        }
        let rc = self.term.renderable_content().cursor;
        let vrow = rc.point.line.0 + offset as i32;
        let style = self.term.cursor_style();
        let cursor = Cursor {
            col: rc.point.column.0 as u16,
            row: vrow.clamp(0, rows as i32 - 1) as u16,
            shape: match style.shape {
                ACursorShape::Underline => CursorShape::Underline,
                ACursorShape::Beam => CursorShape::Beam,
                ACursorShape::HollowBlock => CursorShape::HollowBlock,
                _ => CursorShape::Block,
            },
            visible: rc.shape != ACursorShape::Hidden && (0..rows as i32).contains(&vrow),
            blinking: style.blinking,
        };
        let modes = self.modes();
        let selection = self.sel_range();
        let history_len = self.term.grid().history_size();
        let (fg, bg) = (self.index_color(256), self.index_color(257));

        let meta_changed = into.cursor != cursor
            || into.modes != modes
            || into.selection != selection
            || into.display_offset != offset
            || into.history_len != history_len
            || into.default_fg != fg
            || into.default_bg != bg
            || into.size != self.size
            || into.links.len() != self.link_list.len();
        if into.links.len() != self.link_list.len() {
            into.links = self.link_list.clone();
        }
        into.size = self.size;
        into.cursor = cursor;
        into.modes = modes;
        into.selection = selection;
        into.display_offset = offset;
        into.history_len = history_len;
        into.default_fg = fg;
        into.default_bg = bg;
        if meta_changed && changed.is_empty() {
            self.seq += 1;
        }
        if meta_changed || !changed.is_empty() {
            into.seq = self.seq;
        }
        if full {
            Damage::Full
        } else if changed.is_empty() {
            Damage::None
        } else {
            Damage::Rows(changed)
        }
    }

    fn modes(&self) -> Modes {
        let m = *self.term.mode();
        let mouse = if m.contains(TermMode::MOUSE_MOTION) {
            MouseMode::Motion
        } else if m.contains(TermMode::MOUSE_DRAG) {
            MouseMode::Drag
        } else if m.contains(TermMode::MOUSE_REPORT_CLICK) {
            MouseMode::Click
        } else {
            MouseMode::None
        };
        let mut kitty = 0u8;
        for (flag, bit) in [
            (TermMode::DISAMBIGUATE_ESC_CODES, 1),
            (TermMode::REPORT_EVENT_TYPES, 2),
            (TermMode::REPORT_ALTERNATE_KEYS, 4),
            (TermMode::REPORT_ALL_KEYS_AS_ESC, 8),
            (TermMode::REPORT_ASSOCIATED_TEXT, 16),
        ] {
            if m.contains(flag) {
                kitty |= bit;
            }
        }
        Modes {
            alt_screen: m.contains(TermMode::ALT_SCREEN),
            app_cursor: m.contains(TermMode::APP_CURSOR),
            app_keypad: m.contains(TermMode::APP_KEYPAD),
            bracketed_paste: m.contains(TermMode::BRACKETED_PASTE),
            mouse,
            sgr_mouse: m.contains(TermMode::SGR_MOUSE),
            focus_events: m.contains(TermMode::FOCUS_IN_OUT),
            alternate_scroll: m.contains(TermMode::ALTERNATE_SCROLL),
            kitty_flags: kitty,
        }
    }

    fn bracketed_paste_mode(&self) -> bool {
        self.term.mode().contains(TermMode::BRACKETED_PASTE)
    }

    fn scroll_viewport(&mut self, lines: i32) {
        if lines != 0 {
            self.term.scroll_display(Scroll::Delta(lines));
        }
    }

    fn scroll_to_bottom(&mut self) {
        self.term.scroll_display(Scroll::Bottom);
    }

    fn text(&self, range: &Selection) -> String {
        let sel = self.to_asel(range);
        match sel.to_range(&self.term) {
            Some(r) => self.range_text(r, range.kind),
            None => String::new(),
        }
    }

    fn find(&self, q: &SearchQuery, limit: usize) -> Vec<Match> {
        if q.text.is_empty() || limit == 0 {
            return Vec::new();
        }
        let pattern = if q.regex {
            q.text.clone()
        } else {
            regex_syntax::escape(&q.text)
        };
        let Ok(re) = Regex::builder()
            .syntax(syntax::Config::new().case_insensitive(!q.case_sensitive))
            .build(&pattern)
        else {
            return Vec::new();
        };
        let grid = self.term.grid();
        let cols = self.term.columns();
        let top = -(grid.history_size() as i32);
        let bottom = self.term.screen_lines() as i32 - 1;
        let mut out = Vec::new();
        let mut hay = String::new();
        let mut map: Vec<(usize, BufPoint)> = Vec::new();
        let search = |hay: &mut String, map: &mut Vec<(usize, BufPoint)>, out: &mut Vec<Match>| {
            for m in re.find_iter(hay.as_str()) {
                if out.len() >= limit || m.is_empty() {
                    break;
                }
                let at = |byte: usize| {
                    let i = map.partition_point(|(b, _)| *b <= byte).saturating_sub(1);
                    map[i].1
                };
                out.push(Match {
                    start: at(m.start()),
                    end: at(m.end() - 1),
                });
            }
            hay.clear();
            map.clear();
        };
        for l in top..=bottom {
            let row = &grid[Line(l)];
            for c in 0..cols {
                let cell = &row[Column(c)];
                if cell
                    .flags
                    .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    continue;
                }
                map.push((hay.len(), BufPoint::new(l as i64, c as u16)));
                hay.push(cell.c);
                for z in cell.zerowidth().into_iter().flatten() {
                    hay.push(*z);
                }
            }
            if !row[Column(cols - 1)].flags.contains(Flags::WRAPLINE) {
                search(&mut hay, &mut map, &mut out);
                if out.len() >= limit {
                    break;
                }
            }
        }
        if !hay.is_empty() && out.len() < limit {
            search(&mut hay, &mut map, &mut out);
        }
        out
    }

    fn drain_events(&mut self, out: &mut Vec<TermEvent>) {
        out.append(&mut self.events);
    }

    fn set_selection(&mut self, sel: Option<Selection>) {
        self.term.selection = sel.map(|s| self.to_asel(&s));
        self.sel_text = self.selection_text();
    }

    fn selection_text(&self) -> Option<String> {
        let s = self.term.selection.as_ref()?;
        let kind = match s.ty {
            SelectionType::Lines => SelKind::Lines,
            SelectionType::Block => SelKind::Block,
            _ => SelKind::Cells,
        };
        Some(self.range_text(s.to_range(&self.term)?, kind))
    }

    fn sync_deadline(&self) -> Option<Instant> {
        self.parser.sync_timeout().sync_timeout()
    }

    fn flush_sync(&mut self) {
        if self.parser.sync_timeout().sync_timeout().is_some() {
            self.parser.stop_sync(&mut self.term);
            self.pump_events();
        }
    }

    fn clear_scrollback(&mut self) {
        self.term.scroll_display(Scroll::Bottom);
        self.term.grid_mut().clear_history();
        self.term.selection = None;
        self.sel_text = None;
        self.force_full = true;
    }
}

#[cfg(test)]
#[path = "alacritty_tests.rs"]
mod tests;
