//! Find in a terminal (WB-042, ⌘F): a bar above the grid with the query, match case and regex
//! toggles, "3 of 17", previous / next (⇧↩ / ↩) and close (Escape, focus back to the grid).
//!
//! The search runs over scrollback and screen with `VtBackend::find` on a `rune::Latest`
//! worker (80 ms debounce), capped at [`LIMIT`] ("1000+"). Next and previous scroll the viewport
//! so the match sits in the middle; matches in view are a highlight layer (the current one
//! stronger). An invalid regex shows inline and searches nothing. New output keeps the matches
//! (shifted as the history grows) but marks the count stale until the query changes or ↩.

use std::time::Duration;

use rune::{El, Key, KeyEvent, Latest, TextEdit, Tx, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, TextInput};
use wb_term::{GridSnapshot, Match, SearchQuery, SelRange};

use super::SessionId;
use super::metrics::Metrics;
use crate::feature::ViewCtx;
use crate::state::AppState;
use crate::theme::brand;

/// Matches shown before the count says "1000+".
pub const LIMIT: usize = 1_000;
/// Typing pauses this long before a search starts.
pub const DEBOUNCE: Duration = Duration::from_millis(80);

/// A landed search.
pub struct Answer {
    pub session: SessionId,
    pub query: SearchQuery,
    pub matches: Vec<Match>,
    /// The history length the search ran against.
    pub history: usize,
}

pub struct FindState {
    pub open: bool,
    pub edit: TextEdit,
    pub case_sensitive: bool,
    pub regex: bool,
    /// The matches, top to bottom, at most [`LIMIT`].
    pub matches: Vec<Match>,
    /// More than [`LIMIT`] matched.
    pub capped: bool,
    pub current: Option<usize>,
    /// Output arrived since the search: positions shifted, the count may be off.
    pub stale: bool,
    pub error: Option<String>,
    /// Which session the matches are of.
    pub session: Option<SessionId>,
    /// The history length the matches were found at; lines move up by its growth.
    pub history_at: usize,
    /// Bumped whenever the matches change (the highlight layer's memo).
    pub seq: u64,
    latest: Latest<Answer>,
    /// After the next answer lands, step forward (`true`) or back.
    advance: Option<bool>,
    /// A field nothing reads (the rename field's stand-in before a rename starts).
    pub scratch: TextEdit,
}

impl Default for FindState {
    fn default() -> Self {
        FindState {
            open: false,
            edit: TextEdit::default(),
            case_sensitive: false,
            regex: false,
            matches: Vec::new(),
            capped: false,
            current: None,
            stale: false,
            error: None,
            session: None,
            history_at: 0,
            seq: 0,
            latest: Latest::default().debounce(DEBOUNCE),
            advance: None,
            scratch: TextEdit::default(),
        }
    }
}

impl FindState {
    pub fn query(&self) -> SearchQuery {
        SearchQuery {
            text: self.edit.text.clone(),
            case_sensitive: self.case_sensitive,
            regex: self.regex,
        }
    }

    pub fn is_pending(&self) -> bool {
        self.latest.is_pending()
    }

    fn clear(&mut self) {
        self.matches.clear();
        self.capped = false;
        self.current = None;
        self.stale = false;
        self.seq += 1;
    }

    /// The count line: "3 of 17", "3 of 1000+", "No matches", the regex error, or nothing.
    pub fn count_text(&self) -> String {
        if let Some(e) = &self.error {
            return e.clone();
        }
        if self.edit.text.is_empty() {
            return String::new();
        }
        if self.matches.is_empty() {
            return if self.is_pending() {
                "Searching…".to_owned()
            } else {
                "No matches".to_owned()
            };
        }
        let total = if self.capped {
            format!("{LIMIT}+")
        } else {
            self.matches.len().to_string()
        };
        let at = self.current.map_or(0, |c| c + 1);
        let mut t = format!("{at} of {total}");
        if self.stale {
            t.push_str(" · ↩ to update");
        }
        t
    }
}

/// ⌘F: opens the bar (or focuses it again) over the active session and searches what it holds.
pub fn open(s: &mut AppState) {
    if s.terminal.view().is_none() {
        return;
    }
    let f = &mut s.terminal.find;
    f.open = true;
    f.edit.focused = true;
    let len = f.edit.text.len();
    f.edit.set_selection(0, len);
    request(s);
}

/// Escape: closes the bar; focus goes back to the grid (`focus_return`).
pub fn close(s: &mut AppState) {
    let f = &mut s.terminal.find;
    f.open = false;
    f.latest.cancel();
    f.advance = None;
    f.error = None;
    f.clear();
}

/// The active tab changed: matches belong to the old one.
pub fn session_changed(s: &mut AppState) {
    s.terminal.find.clear();
    if s.terminal.find.open {
        request(s);
    }
}

/// New output on screen: the matches stay but are marked stale.
pub fn output_arrived(s: &mut AppState) {
    let f = &mut s.terminal.find;
    if f.open && !f.matches.is_empty() && !f.stale {
        f.stale = true;
        f.seq += 1;
    }
}

/// Searches the active session for the bar's query (debounced, off the UI thread).
pub fn request(s: &mut AppState) {
    let waker = s.services.waker();
    let Some((id, session, history)) = s.terminal.active_session().and_then(|t| {
        t.view
            .as_ref()
            .map(|v| (t.id, v.session.clone(), v.snap.history_len))
    }) else {
        return;
    };
    let f = &mut s.terminal.find;
    let q = f.query();
    f.error = q.error();
    if q.text.is_empty() || f.error.is_some() {
        f.latest.cancel();
        f.clear();
        return;
    }
    if let Some(w) = waker {
        f.latest.set_waker(w);
    }
    f.latest
        .request((id, session, q, history), |(id, session, q, history)| {
            let matches = session.with_backend(|b| b.find(&q, LIMIT + 1));
            Answer {
                session: id,
                query: q,
                matches,
                history,
            }
        });
}

/// Searches the active session now, on this thread (scenes, which can't wait for a worker).
pub fn search_now(s: &mut AppState) {
    let Some((id, session, history)) = s.terminal.active_session().and_then(|t| {
        t.view
            .as_ref()
            .map(|v| (t.id, v.session.clone(), v.snap.history_len))
    }) else {
        return;
    };
    let f = &mut s.terminal.find;
    let q = f.query();
    f.error = q.error();
    f.clear();
    if q.text.is_empty() || f.error.is_some() {
        return;
    }
    let mut m = session.with_backend(|b| b.find(&q, LIMIT + 1));
    f.capped = m.len() > LIMIT;
    m.truncate(LIMIT);
    f.matches = m;
    f.session = Some(id);
    f.history_at = history;
}

/// Lands an answer; true when the bar or highlights changed.
pub fn poll(s: &mut AppState, tx: &mut Tx) -> bool {
    let f = &mut s.terminal.find;
    let Some(a) = f.latest.take() else {
        if f.is_pending() && s.services.waker().is_none() {
            tx.wake_after(Duration::from_millis(16));
        }
        return false;
    };
    if Some(a.session) != s.terminal.active || a.query != f.query() {
        return false;
    }
    let mut m = a.matches;
    f.capped = m.len() > LIMIT;
    m.truncate(LIMIT);
    let before = f.current;
    f.matches = m;
    f.session = Some(a.session);
    f.history_at = a.history;
    f.stale = false;
    f.seq += 1;
    f.current = if f.matches.is_empty() {
        None
    } else {
        Some(before.unwrap_or(0).min(f.matches.len() - 1))
    };
    match f.advance.take() {
        Some(fwd) => step(s, fwd),
        None => {
            if s.terminal.find.current.is_some() {
                reveal(s);
            }
        }
    }
    true
}

/// ↩ / ⇧↩: the next or previous match, wrapping; a stale count searches again first.
pub fn step(s: &mut AppState, forward: bool) {
    let f = &mut s.terminal.find;
    if f.stale || (f.matches.is_empty() && f.is_pending()) {
        f.advance = Some(forward);
        request(s);
        return;
    }
    let n = f.matches.len();
    if n == 0 {
        return;
    }
    f.current = Some(match (f.current, forward) {
        (None, true) => 0,
        (None, false) => n - 1,
        (Some(c), true) => (c + 1) % n,
        (Some(c), false) => (c + n - 1) % n,
    });
    f.seq += 1;
    reveal(s);
}

/// How far lines moved up since the search (the history grew).
fn shift(f: &FindState, snap: &GridSnapshot) -> i64 {
    snap.history_len.saturating_sub(f.history_at) as i64
}

/// Scrolls the viewport so the current match sits in the middle.
fn reveal(s: &mut AppState) {
    let f = &s.terminal.find;
    let Some(m) = f.current.and_then(|c| f.matches.get(c)).copied() else {
        return;
    };
    let history_at = f.history_at;
    let Some(v) = s.terminal.view_mut() else {
        return;
    };
    let line = m.start.line - v.snap.history_len.saturating_sub(history_at) as i64;
    let rows = v.snap.size.rows as i64;
    let want = (rows / 2 - line).clamp(0, v.snap.history_len as i64);
    let delta = want - v.snap.display_offset as i64;
    if delta != 0 {
        v.session.with_backend(|b| b.scroll_viewport(delta as i32));
    }
}

/// The bar: `terminal/find`.
pub fn bar(s: &AppState, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let f = &s.terminal.find;
    let input = TextInput::new(&f.edit)
        .height(24.0)
        .width(Some(260.0))
        .leading_icon(k.glyph.search)
        .label("Find in terminal")
        .placeholder("Find")
        .invalid(f.error.is_some())
        .on_edit(|s: &mut AppState| &mut s.terminal.find.edit)
        .on_change(|s: &mut AppState, _: &mut Tx| {
            s.terminal.find.current = None;
            request(s);
        })
        .on_key(field_key)
        .build(k)
        .key("terminal/find/input");
    let toggle = |key: &'static str,
                  label: &'static str,
                  help: &'static str,
                  on: bool,
                  flip: fn(&mut AppState)| {
        Button::new(label)
            .variant(if on {
                ButtonVariant::Neutral
            } else {
                ButtonVariant::Ghost
            })
            .control_size(ControlSize::Small)
            .help(help)
            .expanded(on)
            .on_press(move |s: &mut AppState| {
                flip(s);
                request(s);
            })
            .build(k)
            .key(key)
            .label(help)
            .checked(on)
    };
    let count_color = if f.error.is_some() {
        k.c.danger.fg
    } else if f.stale {
        k.c.text_faint
    } else {
        k.c.text_muted
    };
    let count = f.count_text();
    row()
        .key("terminal/find")
        .role("search")
        .label("Find in terminal")
        .w_full()
        .h(34.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .child(
            el().pin(Some(0.0), None, Some(0.0), Some(0.0))
                .h(1.0)
                .fill(k.c.border_muted)
                .a11y_hidden(),
        )
        .focus_return("terminal/view")
        .child(input)
        .child(toggle(
            "terminal/find/case",
            "Aa",
            "Match case",
            f.case_sensitive,
            |s| s.terminal.find.case_sensitive ^= true,
        ))
        .child(toggle(
            "terminal/find/regex",
            ".*",
            "Regular expression",
            f.regex,
            |s| s.terminal.find.regex ^= true,
        ))
        .child(
            text(count.clone())
                .key("terminal/find/count")
                .role("status")
                .label(count)
                .font(k.ty.small)
                .color(count_color)
                .min_w(84.0),
        )
        .child(
            IconButton::new(k.glyph.chevron_up)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label("Previous match")
                .shortcut("⇧↩")
                .on_press(|s: &mut AppState| step(s, false))
                .build(k)
                .key("terminal/find/prev"),
        )
        .child(
            IconButton::new(k.glyph.chevron_down)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label("Next match")
                .shortcut("↩")
                .on_press(|s: &mut AppState| step(s, true))
                .build(k)
                .key("terminal/find/next"),
        )
        .child(el().grow(1.0))
        .child(
            IconButton::new(k.glyph.close)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label("Close find")
                .shortcut("⎋")
                .on_press(close)
                .build(k)
                .key("terminal/find/close"),
        )
}

/// The field's keys: ↩ next, ⇧↩ previous, Escape closes.
fn field_key(s: &mut AppState, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    match ev.key {
        Key::Enter => {
            step(s, !ev.mods.shift);
            true
        }
        Key::Escape => {
            close(s);
            true
        }
        _ => false,
    }
}

/// The matches in view as translucent rects, the current one stronger, memoized on the match
/// set, the current match and the scroll position.
pub fn highlight_layer(
    f: &FindState,
    id: SessionId,
    snap: &GridSnapshot,
    m: Metrics,
) -> Option<El> {
    if !f.open || f.matches.is_empty() || f.session != Some(id) {
        return None;
    }
    let (cols, rows, off) = (snap.size.cols, snap.size.rows, snap.display_offset as i64);
    let sh = shift(f, snap);
    let (top, bottom) = (-off, rows as i64 - 1 - off);
    Some(rune::memo(
        "terminal/find/highlights",
        (f.seq, f.current, off, sh, cols, rows, m.key()),
        || {
            let mut layer = el()
                .key("terminal/find/highlights")
                .absolute(0.0, 0.0)
                .size(cols as f32 * m.cell_w, rows as f32 * m.cell_h)
                .inert()
                .a11y_hidden();
            for (i, mt) in f.matches.iter().enumerate() {
                let r = SelRange {
                    start: wb_term::BufPoint::new(mt.start.line - sh, mt.start.col),
                    end: wb_term::BufPoint::new(mt.end.line - sh, mt.end.col),
                    block: false,
                };
                if r.end.line < top || r.start.line > bottom {
                    continue;
                }
                let current = f.current == Some(i);
                let fill = if current {
                    brand::PRIMARY_300.alpha(0.6)
                } else {
                    brand::PRIMARY_300.alpha(0.22)
                };
                for line in r.start.line.max(top)..=r.end.line.min(bottom) {
                    let Some(span) = r.cols_in_line(line, cols) else {
                        continue;
                    };
                    let vr = (line + off) as f32;
                    let mut e = el()
                        .absolute(span.start as f32 * m.cell_w, vr * m.cell_h)
                        .size((span.end - span.start) as f32 * m.cell_w, m.cell_h)
                        .radius(2.0)
                        .fill(fill);
                    if current {
                        e = e.key("current").border(1.0, brand::PRIMARY_300);
                    }
                    layer = layer.child(e);
                }
            }
            layer
        },
    ))
}
