//! The entry strip (WB-026 "Result entries"): one chip per executed statement when a run has
//! more than one (`1 SELECT ✓ 24 rows`, `2 INSERT ✓ 1.2k written`, `3 ✕ Code 60`), ⌥⌘← / ⌥⌘→
//! to move between them, and picking one re-selects its statement in the editor.

use rune::{Cursor, El, row, text};
use wb_query::error::QueryError;

use super::ResultEntry;
use crate::feature::ViewCtx;
use crate::features::query::state::{EntryState, RunOutcome};
use crate::shell::TabId;
use crate::state::AppState;

/// `1.2k`, `24`, `3.4M`.
pub fn short_count(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => trim(format!("{:.1}k", n as f64 / 1e3)),
        1_000_000..1_000_000_000 => trim(format!("{:.1}M", n as f64 / 1e6)),
        _ => trim(format!("{:.1}B", n as f64 / 1e9)),
    }
}

fn trim(s: String) -> String {
    s.replace(".0", "")
}

/// `100 000`: digits grouped with spaces, for prose.
pub fn spaced(n: u64) -> String {
    super::cell::group_digits(&n.to_string()).replace('\u{2009}', " ")
}

/// The statement's first keyword, upper-case (`SELECT`).
pub fn kind_word(e: &ResultEntry) -> String {
    format!("{:?}", e.kind).to_uppercase()
}

/// The chip's status text: `✓ 24 rows`, `✓ 1.2k written`, `✕ Code 60`, `◐ in progress`
/// (02-ux: amber ◐ is a transition, "running" is green ●).
pub fn status(e: &ResultEntry) -> (&'static str, String) {
    match e.state {
        EntryState::Queued => ("·", "queued".into()),
        EntryState::Running => ("◐", "in progress".into()),
        EntryState::Done(RunOutcome::Ok | RunOutcome::Capped) => {
            let rows = e.rows.len() as u64;
            let written = e.progress.as_ref().map_or(0, |p| p.written_rows);
            let what = if e.has_rows() {
                let one = if rows == 1 { "row" } else { "rows" };
                format!("{} {one}", short_count(rows))
            } else if !e.bytes.is_empty() {
                format!("{} bytes", short_count(e.bytes.len() as u64))
            } else if written > 0 {
                format!("{} written", short_count(written))
            } else {
                "OK".into()
            };
            ("✓", what)
        }
        EntryState::Done(RunOutcome::Error) => (
            "✕",
            match &e.error {
                Some(QueryError::Server(se)) => format!("Code {}", se.code),
                Some(QueryError::Auth { .. }) => "auth".into(),
                Some(QueryError::Connect { .. }) => "connect".into(),
                Some(QueryError::Timeout) => "timeout".into(),
                _ => "failed".into(),
            },
        ),
        EntryState::Done(RunOutcome::Cancelled) => ("○", "cancelled".into()),
        EntryState::Done(RunOutcome::Abandoned) => ("○", "abandoned".into()),
    }
}

/// The strip, or nothing for a single entry.
pub fn strip(s: &AppState, id: TabId, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let r = &s.query.tabs[&id].results;
    let mut strip = row().key("results/entries").w_full().gap(6.0).center_y();
    if r.entries.len() < 2 {
        return strip.h(0.0);
    }
    for (i, e) in r.entries.iter().enumerate() {
        let (glyph, what) = status(e);
        let on = i == r.active;
        let ink = match glyph {
            "✕" => k.c.danger.fg,
            "✓" => k.c.success.fg,
            _ => k.c.text_muted,
        };
        let label = if e.is_error() {
            format!("{} {glyph} {what}", i + 1)
        } else {
            format!("{} {} {glyph} {what}", i + 1, kind_word(e))
        };
        let chip = row()
            .key(format!("results/entry/{i}"))
            .role("radio")
            .label(label.clone())
            .checked(on)
            .h(24.0)
            .px(10.0)
            .center_y()
            .radius(k.radius.sm)
            .cursor(Cursor::Pointer)
            .fill(if on { k.c.layer_02 } else { k.c.layer_01 })
            .border(
                1.0,
                if on {
                    k.c.border_strong
                } else {
                    k.c.border_weak
                },
            )
            .hover(k.c.hover)
            .on_press(move |s: &mut AppState| select(s, id, i))
            .child(text(label).font(k.ty.small_medium).color(if on {
                ink
            } else {
                ink.mix(k.c.text_muted, 0.4)
            }));
        strip = strip.child(chip);
    }
    strip
}

/// Selects entry `i` of tab `id` and selects its statement in the editor.
pub fn select(s: &mut AppState, id: TabId, i: usize) {
    let Some(t) = s.query.tabs.get_mut(&id) else {
        return;
    };
    if i >= t.results.entries.len() {
        return;
    }
    t.results.active = i;
    if let Some(r) = t.results.entries[i].range.clone() {
        t.edit.set_selection(r.start, r.end);
    }
}

/// ⌥⌘← / ⌥⌘→ on the active query tab.
pub fn step(s: &mut AppState, by: isize) {
    let Some(id) = crate::features::query::active(s) else {
        return;
    };
    let Some(t) = s.query.tabs.get(&id) else {
        return;
    };
    let n = t.results.entries.len();
    if n == 0 {
        return;
    }
    let to = (t.results.active as isize + by).clamp(0, n as isize - 1) as usize;
    select(s, id, to);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_shorten() {
        assert_eq!(short_count(24), "24");
        assert_eq!(short_count(1200), "1.2k");
        assert_eq!(short_count(1000), "1k");
        assert_eq!(short_count(3_400_000), "3.4M");
        assert_eq!(spaced(100_000), "100 000");
    }
}
