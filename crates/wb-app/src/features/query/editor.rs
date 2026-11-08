//! The SQL editor (WB-025): a mono text field with ClickHouse highlighting, the current
//! statement's tint and the error mark as decorations, editing keys (Tab, ⇧Tab, Return keeps the
//! indent, ⌘/ toggles `-- `), and the status bar under it.
//!
//! rune-kit's `TextArea` sets its own UI type and has no text-style option at the pinned rev, so
//! the editor is Rune's `text_input` in the mono family with the same caret, selection, focus
//! outline and handlers. Rune's multi-line fields always wrap and have no line gutter, so long
//! lines wrap and the status bar carries `Ln, Col`.

use rune::{El, Key, KeyEvent, ScrollSpec, Span, TextEdit, Tx, col, row, text, text_input};
use rune_kit::Kit;
use rune_kit::syntax::SyntaxTheme;
use wb_query::split::{split, statement_at};
use wb_query::transport::Route;

use super::highlight;
use super::state::QueryTab;
use crate::shell::TabId;
use crate::state::AppState;

/// One indent step.
pub const INDENT: &str = "  ";

/// The editor for `tab`.
/// `prod`: the tab is under WB-049's frame, whose red top edge is the signal there, so the focus
/// outline (a yellow rule under the banner) is left off (FU-10).
pub fn view(id: TabId, tab: &QueryTab, prod: bool, k: &Kit) -> El {
    let style = k.ty.mono;
    let spans = decorations(tab, k);
    let field = text_input(&tab.edit, style)
        .key("query/editor-input")
        .label("SQL")
        .w_full()
        .color(k.c.text_base)
        .placeholder(
            "Write SQL here. ⌘↩ runs the statement under the caret.",
            k.c.text_faint,
        )
        .caret(k.c.text_strong, k.selection())
        .spans(spans)
        .on_edit(move |s: &mut AppState| &mut s.query.tab_mut(id).edit)
        .on_input_key(move |s: &mut AppState, ev: &KeyEvent, tx: &mut Tx| key(s, id, ev, tx))
        .on_input_change(move |s: &mut AppState, _tx: &mut Tx| {
            if super::run::shift_ranges(s, id) {
                // workspace.json saves the buffer once the shell's generation moves.
                s.shell.generation += 1;
            }
        });
    let focused = tab.edit.focused;
    let mut e = col()
        .key("query/editor")
        .role("group")
        .w_full()
        .grow(1.0)
        .min_h(80.0)
        .fill(k.c.bg_deep)
        .padding(10.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(field);
    if focused && !prod {
        e = e.outline(1.0, 0.0, k.c.border_focus);
    }
    e
}

/// Highlight, then the current statement's tint, then the error mark (later spans win).
fn decorations(tab: &QueryTab, k: &Kit) -> Vec<Span> {
    let text = &tab.edit.text;
    let mut out = Vec::new();
    let (a, b) = tab.edit.range();
    if a == b && !text.is_empty() && !tab.running() {
        let stmts = split(text);
        if stmts.len() > 1
            && let Some(i) = statement_at(text, &stmts, tab.edit.focus)
        {
            let r = &stmts[i].range;
            out.push(Span::new(r.start, r.end).bg(k.c.layer_01, 0.0));
        }
    }
    let found = highlight::highlighter().highlight(None, text);
    out.extend(SyntaxTheme::from_kit(k).spans(&found, 0));
    if let Some(m) = &tab.error_mark
        && m.end <= text.len()
        && m.start < m.end
    {
        out.push(
            Span::new(m.start, m.end)
                .underline(k.c.danger.fg)
                .bg(k.c.danger.bg, 0.0),
        );
    }
    out
}

/// The focused editor's keys, before Rune's editing.
fn key(s: &mut AppState, id: TabId, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let m = ev.mods;
    match ev.key {
        _ if crate::features::completion::on_editor_key(s, id, ev, tx) => true,
        // ⌘↩ / ⇧⌘↩ are actions: run them from here, since a focused field sees them first.
        Key::Enter if m.cmd || m.ctrl => crate::action::dispatch_shortcut(s, ev, tx),
        Key::Enter if !m.shift && !m.alt => {
            newline_keep_indent(&mut s.query.tab_mut(id).edit);
            true
        }
        Key::Tab if !m.cmd && !m.alt && !m.ctrl => {
            let e = &mut s.query.tab_mut(id).edit;
            if m.shift {
                outdent(e);
            } else {
                indent(e);
            }
            true
        }
        _ => false,
    }
}

/// The byte range of whole lines the selection (or caret) touches, without the last `\n`.
fn line_block(text: &str, a: usize, b: usize) -> (usize, usize) {
    let start = text[..a].rfind('\n').map_or(0, |i| i + 1);
    // A selection ending at a line start doesn't take that line.
    let b = if b > a && text[..b].ends_with('\n') {
        b - 1
    } else {
        b
    };
    let end = text[b..].find('\n').map_or(text.len(), |i| b + i);
    (start, end)
}

/// Replaces lines `start..end` with `f` of each line, as one undo step, keeping them selected.
fn edit_lines(e: &mut TextEdit, f: impl Fn(&str) -> String) {
    let (a, b) = e.range();
    let (start, end) = line_block(&e.text, a, b);
    let new: Vec<String> = e.text[start..end].split('\n').map(f).collect();
    let new = new.join("\n");
    if new == e.text[start..end] {
        return;
    }
    let delta = new.len() as isize - (end - start) as isize;
    e.undo_group(|e| {
        e.set_selection(start, end);
        e.insert(&new);
    });
    if a == b {
        // One line: the caret moves with the line's text.
        let c = (a as isize + delta).max(start as isize) as usize;
        e.set_caret(c.min(start + new.len()));
    } else {
        e.set_selection(start, start + new.len());
    }
    e.break_history_group();
}

/// Tab: two spaces at the caret, or the selected lines indented.
pub fn indent(e: &mut TextEdit) {
    let (a, b) = e.range();
    if a == b || !e.text[a..b].contains('\n') {
        e.insert(INDENT);
        return;
    }
    edit_lines(e, |l| {
        if l.is_empty() {
            String::new()
        } else {
            format!("{INDENT}{l}")
        }
    });
}

/// ⇧Tab: the selected lines (or the caret's) lose one indent step.
pub fn outdent(e: &mut TextEdit) {
    edit_lines(e, |l| {
        let n = l
            .bytes()
            .take(INDENT.len())
            .take_while(|b| *b == b' ')
            .count();
        let n = if n == 0 && l.starts_with('\t') { 1 } else { n };
        l[n..].to_owned()
    });
}

/// ⌘/: `-- ` added to the selected lines, or removed when every non-blank one has it.
pub fn toggle_comment(e: &mut TextEdit) {
    let (a, b) = e.range();
    let (start, end) = line_block(&e.text, a, b);
    let lines: Vec<&str> = e.text[start..end].split('\n').collect();
    let solid = || lines.iter().filter(|l| !l.trim().is_empty());
    let all = solid().count() > 0 && solid().all(|l| l.trim_start().starts_with("--"));
    let pad = solid()
        .map(|l| l.len() - l.trim_start().len())
        .min()
        .unwrap_or(0);
    edit_lines(e, |l| {
        if l.trim().is_empty() {
            return l.to_owned();
        }
        if all {
            let lead = l.len() - l.trim_start().len();
            let rest = &l[lead + 2..];
            let rest = rest.strip_prefix(' ').unwrap_or(rest);
            format!("{}{rest}", &l[..lead])
        } else {
            format!("{}-- {}", &l[..pad], &l[pad..])
        }
    });
}

/// Return: a newline that keeps the current line's indent.
pub fn newline_keep_indent(e: &mut TextEdit) {
    let (a, _) = e.range();
    let start = e.text[..a].rfind('\n').map_or(0, |i| i + 1);
    let indent: String = e.text[start..a]
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect();
    e.insert(&format!("\n{indent}"));
}

/// 1-based line and column (in characters) of `byte`.
pub fn line_col(text: &str, byte: usize) -> (usize, usize) {
    let byte = byte.min(text.len());
    let line_start = text[..byte].rfind('\n').map_or(0, |i| i + 1);
    let line = text[..byte].matches('\n').count() + 1;
    let col = text[line_start..byte].chars().count() + 1;
    (line, col)
}

/// Where a server error points, in editor lines: "At line 3, column 11". The server counts from
/// the start of the statement it was sent; the statement's offset in the editor (`range`) is
/// added once, so the Messages tab and the status bar's "Error at Ln 3, Col 11" agree. Without a
/// range the server's own line and column are all there is.
pub fn error_position(
    text: &str,
    range: Option<&std::ops::Range<usize>>,
    p: &wb_query::error::ErrorPosition,
) -> String {
    if let Some(r) = range
        && r.end <= text.len()
    {
        let mut abs = (r.start + p.byte).min(r.end);
        while !text.is_char_boundary(abs) {
            abs -= 1;
        }
        let (l, c) = line_col(text, abs);
        return format!("At line {l}, column {c}");
    }
    match (p.line, p.col) {
        (Some(l), Some(c)) => format!("At line {l}, column {c}"),
        _ => format!("At byte {}", p.byte + 1),
    }
}

/// The server's message with its positions in editor terms (FU-16 item 5): each "position N"
/// (1-based, counted from the start of the statement sent) becomes "line L, col C" of the
/// editor, and the server's own "(line N, col M)", which counts from that statement, is
/// dropped. In a multi-statement buffer the message then agrees with "At line 3, column 11" and
/// the status bar. The message's positions are mapped by the same shift as the parsed one, so a
/// marker or clause the app put before the statement doesn't count. Without a range or a parsed
/// position the message is left as it is.
pub fn editor_message(
    text: &str,
    range: Option<&std::ops::Range<usize>>,
    se: &wb_query::error::ServerError,
) -> String {
    const WORD: &str = "position ";
    let msg = &se.message;
    let (Some(r), Some(p)) = (range, se.position) else {
        return msg.clone();
    };
    if r.end > text.len() {
        return msg.clone();
    }
    let number = |from: usize| -> Option<(usize, usize, usize)> {
        let i = from + msg[from..].find(WORD)?;
        let at = i + WORD.len();
        let len = msg[at..].bytes().take_while(u8::is_ascii_digit).count();
        let n = msg[at..at + len].parse().ok()?;
        Some((i, at + len, n))
    };
    let Some(shift) = number(0).and_then(|(_, _, n)| n.checked_sub(p.byte + 1)) else {
        return msg.clone();
    };
    let mut out = String::with_capacity(msg.len());
    let mut at = 0;
    while let Some((i, end, n)) = number(at) {
        out.push_str(&msg[at..i]);
        match n.checked_sub(shift + 1) {
            Some(b) => {
                let mut abs = (r.start + b).min(r.end);
                while !text.is_char_boundary(abs) {
                    abs -= 1;
                }
                let (l, c) = line_col(text, abs);
                out.push_str(&format!("line {l}, col {c}"));
            }
            None => out.push_str(&msg[i..end]),
        }
        at = end;
    }
    out.push_str(&msg[at..]);
    strip_line_col(&out)
}

/// `s` without the server's " (line N, col M)" groups.
fn strip_line_col(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find(" (line ") {
        let tail = &rest[i + " (line ".len()..];
        let n1 = tail.bytes().take_while(u8::is_ascii_digit).count();
        let after = &tail[n1..];
        let ok = n1 > 0 && after.starts_with(", col ");
        let n2 = after
            .get(", col ".len()..)
            .map_or(0, |a| a.bytes().take_while(u8::is_ascii_digit).count());
        let close = after
            .get(", col ".len() + n2..)
            .is_some_and(|a| a.starts_with(')'));
        if ok && n2 > 0 && close {
            out.push_str(&rest[..i]);
            rest = &after[", col ".len() + n2 + 1..];
        } else {
            out.push_str(&rest[..i + 1]);
            rest = &rest[i + 1..];
        }
    }
    out.push_str(rest);
    out
}

/// The status bar: `Ln 12, Col 5 · statement 2/3 · UTF-8`, or a flash. The route (`HTTP` /
/// `Query API`) is the toolbar's chip beside the target, not repeated here (FU-11 item 15).
pub fn status_bar(tab: &QueryTab, now: f64, k: &Kit) -> El {
    let t = &tab.edit.text;
    let (line, colno) = line_col(t, tab.edit.focus);
    let stmts = split(t);
    let at = statement_at(t, &stmts, tab.edit.focus);
    let mut parts = vec![format!("Ln {line}, Col {colno}")];
    match at {
        Some(i) => parts.push(format!("statement {}/{}", i + 1, stmts.len())),
        None => parts.push("no statement".to_owned()),
    }
    parts.push("UTF-8".to_owned());
    let flash = tab.flash_until.is_some_and(|until| now < until);
    let mut bar = row()
        .key("query/status-bar")
        .role("status")
        .w_full()
        .h(24.0)
        .px(10.0)
        .gap(12.0)
        .center_y()
        .fill(k.c.layer_01)
        .child(
            text(parts.join(" · "))
                .key("query/status-text")
                .font(k.ty.small)
                .color(k.c.text_muted),
        );
    if flash {
        bar = bar.child(
            text("Nothing to run: only comments or whitespace here")
                .key("query/status-flash")
                .font(k.ty.small_medium)
                .color(k.c.warning.fg),
        );
    }
    if let Some(m) = &tab.error_mark {
        let (l, c) = line_col(t, m.start);
        let range = m.clone();
        let id_text = format!("Error at Ln {l}, Col {c}");
        bar = bar.child(
            row()
                .key("query/error-mark")
                .role("button")
                .label(format!("{id_text}: select the failing token"))
                .gap(4.0)
                .px(6.0)
                .h(18.0)
                .center_y()
                .radius(4.0)
                .fill(k.c.danger.bg)
                .on_press(move |s: &mut AppState| select_mark(s, range.clone()))
                .child(text(id_text).font(k.ty.small_medium).color(k.c.danger.fg)),
        );
    }
    bar
}

/// Selects the error mark in the active tab's editor (the Messages tab and the status chip).
fn select_mark(s: &mut AppState, range: std::ops::Range<usize>) {
    if let Some(id) = s.shell.tabs.active()
        && let Some(t) = s.query.tabs.get_mut(&id)
    {
        t.edit.set_selection(range.start, range.end);
        t.edit.focused = true;
    }
}

/// `HTTP` or `Query API`.
pub fn route_label(r: Route) -> &'static str {
    match r {
        Route::Http => "HTTP",
        Route::QueryApi => "Query API",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(text: &str, a: usize, b: usize) -> TextEdit {
        let mut e = TextEdit::new(text);
        e.set_selection(a, b);
        e
    }

    #[test]
    fn tab_inserts_two_spaces_or_indents_lines() {
        let mut e = edit("SELECT 1", 0, 0);
        indent(&mut e);
        assert_eq!(e.text, "  SELECT 1");
        let mut e = edit("a\nb\n\nc", 0, 6);
        indent(&mut e);
        assert_eq!(e.text, "  a\n  b\n\n  c");
        assert_eq!(e.range(), (0, e.text.len()));
        outdent(&mut e);
        assert_eq!(e.text, "a\nb\n\nc");
        e.undo();
        assert_eq!(e.text, "  a\n  b\n\n  c", "one undo step per edit");
    }

    #[test]
    fn outdent_on_a_caret_line() {
        let mut e = edit("x\n    SELECT 1", 8, 8);
        outdent(&mut e);
        assert_eq!(e.text, "x\n  SELECT 1");
        assert_eq!(e.range(), (6, 6));
    }

    #[test]
    fn toggle_comment_adds_and_removes() {
        let mut e = edit("SELECT 1\n  FROM t\n", 0, 12);
        toggle_comment(&mut e);
        assert_eq!(e.text, "-- SELECT 1\n--   FROM t\n");
        toggle_comment(&mut e);
        assert_eq!(e.text, "SELECT 1\n  FROM t\n");
        let mut e = edit("  a\n  b", 1, 1);
        toggle_comment(&mut e);
        assert_eq!(e.text, "  -- a\n  b");
    }

    #[test]
    fn return_keeps_indent() {
        let mut e = edit("  SELECT 1", 10, 10);
        newline_keep_indent(&mut e);
        assert_eq!(e.text, "  SELECT 1\n  ");
    }

    #[test]
    fn line_and_column() {
        assert_eq!(line_col("ab\ncé d", 7), (2, 4));
        assert_eq!(line_col("", 0), (1, 1));
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn a_server_error_position_reads_in_editor_lines() {
        // `query-error-mark`: the second statement starts on line 2; the server says line 2,
        // column 11 of that statement, which is line 3, column 11 of the editor.
        let text = "SELECT 1;\nSELECT 1,\nFROM t AS 2 2;";
        let start = text.find("SELECT 1,").unwrap();
        let range = start..text.len() - 1;
        let p = wb_query::error::ErrorPosition {
            byte: text[start..].find("2 2").unwrap(),
            line: Some(2),
            col: Some(11),
        };
        let at = error_position(text, Some(&range), &p);
        assert_eq!(at, "At line 3, column 11");
        let abs = range.start + p.byte;
        assert_eq!(line_col(text, abs), (3, 11), "the status bar's Ln/Col");
        // No statement range: the server's own numbers.
        assert_eq!(error_position(text, None, &p), "At line 2, column 11");
    }

    /// `query-error-mark` (FU-16 item 5): the server counts "position 21 … (line 2, col 11)" in
    /// the second statement; the message names the editor's line 3, column 11, as the chip and
    /// the status bar do.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn a_multi_statement_error_message_names_editor_lines() {
        let text = crate::features::query::scenes::ERRORING;
        let start = text.find("SELECT 1,").unwrap();
        let range = start..text.rfind(';').unwrap();
        let se =
            wb_query::error::parse_exception(crate::features::query::scenes::SYNTAX_ERROR).unwrap();
        let msg = editor_message(text, Some(&range), &se);
        assert!(msg.contains("failed at line 3, col 11 ('2')"), "{msg}");
        assert!(!msg.contains("position 21"), "{msg}");
        assert!(!msg.contains("(line 2, col 11)"), "{msg}");
        let p = se.position.unwrap();
        assert_eq!(
            error_position(text, Some(&range), &p),
            "At line 3, column 11"
        );
        // No range: the server's own words.
        assert_eq!(editor_message(text, None, &se), se.message);
    }
}
