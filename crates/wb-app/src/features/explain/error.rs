//! The Explain pane's error card (WB-031): the code and message as Messages shows a run error.
//!
//! The server's message counts positions in the text it was sent (the `/* chwb:explain */`
//! marker and the `EXPLAIN …` clause first), so "position 104" names nothing the user wrote.
//! [`unshift_message`] maps every "position N" in the message back onto the statement, by the
//! same shift the parsed position already had (FU-11 item 17).

use rune::{El, col, row, text};
use rune_kit::{Button, ControlSize};
use wb_query::error::{QueryError, ServerError};

use crate::feature::ViewCtx;
use crate::state::AppState;

/// Every `position N` in `se`'s message as a position in the statement. The shift is the one
/// between the message's first position and the parsed (already mapped) position, so a message
/// whose position was dropped (it pointed inside the clause) or never parsed is left as it is.
pub fn unshift_message(se: &ServerError) -> String {
    const WORD: &str = "position ";
    let msg = &se.message;
    let Some(p) = se.position else {
        return msg.clone();
    };
    let numbers = |from: usize| -> Option<(usize, usize, usize)> {
        let i = from + msg[from..].find(WORD)? + WORD.len();
        let len = msg[i..].bytes().take_while(u8::is_ascii_digit).count();
        let n = msg[i..i + len].parse().ok()?;
        Some((i, len, n))
    };
    // The message's positions are 1-based; the parsed one is a 0-based byte.
    let Some(shift) = numbers(0).and_then(|(_, _, n)| n.checked_sub(p.byte + 1)) else {
        return msg.clone();
    };
    if shift == 0 {
        return msg.clone();
    }
    let mut out = String::with_capacity(msg.len());
    let mut at = 0;
    let mut from = 0;
    while let Some((i, len, n)) = numbers(from) {
        from = i + len.max(1);
        let Some(m) = n.checked_sub(shift).filter(|m| *m > 0) else {
            continue;
        };
        out.push_str(&msg[at..i]);
        out.push_str(&m.to_string());
        at = i + len;
    }
    out.push_str(&msg[at..]);
    out
}

/// An EXPLAIN that failed: the code and message as Messages shows a run error, with "Show in
/// editor" when the error points into the statement.
pub fn view(s: &AppState, e: &QueryError, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let (head, detail) = match e {
        QueryError::Server(se) => (
            match &se.name {
                Some(n) => format!("Code {} · {n}", se.code),
                None => format!("Code {}", se.code),
            },
            unshift_message(se),
        ),
        other => ("EXPLAIN failed".to_owned(), other.to_string()),
    };
    let mut c = col()
        .key("explain/error")
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .radius(k.radius.md)
        .fill(k.c.danger.bg)
        .child(
            text(head)
                .key("code")
                .font(k.ty.small_medium)
                .color(k.c.danger.fg),
        )
        .child(
            text(detail)
                .key("text")
                .font(k.ty.small)
                .color(k.c.text_base)
                .wrap()
                .selectable(true)
                .selection_color(k.selection()),
        );
    let tab = crate::features::query::active(s);
    let marked = tab
        .and_then(|id| s.query.tabs.get(&id))
        .is_some_and(|t| t.error_mark.is_some());
    if let (Some(id), true, QueryError::Server(_)) = (tab, marked, e) {
        c = c.child(
            row().child(
                Button::new("Show in editor")
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut AppState| {
                        if let Some(t) = s.query.tabs.get_mut(&id)
                            && let Some(m) = t.error_mark.clone()
                        {
                            t.edit.set_selection(m.start, m.end);
                            t.edit.focused = true;
                        }
                    })
                    .build(k)
                    .key("explain/show-error"),
            ),
        );
    }
    col().w_full().child(c)
}
