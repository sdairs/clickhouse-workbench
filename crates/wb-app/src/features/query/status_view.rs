//! The status line's view (WB-027): what `status.rs`'s state and worker feed, drawn. The running
//! line (glyph, live boxes sized by placeholders, the progress bar, Cancel), the final stats
//! line, and the [`Fit`] that drops memory, then bytes, when the pane is narrow. Keys are listed
//! in `status.rs`.

use rune::LiveText;
use rune::{Align, Color, El, TextStyle, col, el, row, text};
use rune_kit::Kit;
use wb_query::error::QueryError;
use wb_query::progress::StatsSource;
use wb_query::transport::ProgressSource;

use super::state::{EntryState, Readiness, ResultEntry, RunOutcome};
use super::status::{
    BAR_H, BAR_W, Fit, PH_BYTES, PH_ELAPSED, PH_ELAPSED_LONG, PH_MEM, PH_PCT, PH_RESULT, PH_ROWS,
    Shape, fmt_bytes, fmt_elapsed, fmt_rows,
};
use crate::feature::ViewCtx;
use crate::shell::TabId;
use crate::state::AppState;

/// The entry the line describes: the running one while the tab runs, else the active one.
fn shown(s: &AppState, id: TabId) -> Option<&ResultEntry> {
    let t = s.query.tabs.get(&id)?;
    t.results
        .entries
        .iter()
        .find(|e| e.state == EntryState::Running)
        .or_else(|| t.results.active_entry())
}

/// The final line's glyph, ink and text for a finished entry: `✓ 24 rows · 1.2M rows read ·
/// 38 MiB · 0.041 s · 112 MiB mem`, `✕ Code 60 UNKNOWN_TABLE · after 1.2 s`, `○ cancelled`.
pub fn final_line(e: &ResultEntry, k: &Kit) -> (&'static str, Color, String) {
    let st = &e.status.stats;
    let approx = if st.source == StatsSource::Poll {
        "~"
    } else {
        ""
    };
    let elapsed = if st.wall.is_zero() && st.server_elapsed.is_none() {
        e.elapsed
    } else {
        st.elapsed()
    };
    let rows = e.rows.len() as u64;
    let mut stats = Vec::new();
    if st.read_rows > 0 || st.read_bytes > 0 {
        stats.push(format!("{approx}{} rows read", fmt_rows(st.read_rows)));
        stats.push(format!("{approx}{}", fmt_bytes(st.read_bytes)));
    }
    stats.push(fmt_elapsed(elapsed));
    if st.peak_memory.max(st.memory) > 0 {
        stats.push(format!(
            "{approx}{} mem",
            fmt_bytes(st.peak_memory.max(st.memory))
        ));
    }
    if st.written_rows > 0 {
        stats.push(format!("{} written", fmt_rows(st.written_rows)));
    }
    let spaced = |n: u64| crate::features::results::entries::spaced(n);
    match e.state {
        EntryState::Done(RunOutcome::Ok | RunOutcome::Capped) => {
            let head = if e.has_rows() {
                let one = if rows == 1 { "row" } else { "rows" };
                let capped = if e.rows.is_capped() { " (capped)" } else { "" };
                format!("{} {one}{capped}", spaced(rows))
            } else if !e.bytes.is_empty() {
                format!("{} bytes", spaced(e.bytes.len() as u64))
            } else {
                "OK".into()
            };
            let mut parts = vec![head];
            parts.extend(stats);
            ("✓", k.c.success.fg, parts.join(" · "))
        }
        EntryState::Done(RunOutcome::Error) => {
            let head = match &e.error {
                Some(QueryError::Server(se)) => match &se.name {
                    Some(n) => format!("Code {} {n}", se.code),
                    None => format!("Code {}", se.code),
                },
                Some(QueryError::Auth { .. }) => "Authentication failed".into(),
                Some(QueryError::Connect { .. }) => "Could not connect".into(),
                Some(QueryError::Timeout) => "Timed out".into(),
                Some(QueryError::Truncated { .. }) => "The response ended early".into(),
                _ => "Failed".into(),
            };
            let mut parts = vec![head, format!("after {}", fmt_elapsed(elapsed))];
            if rows > 0 {
                parts.push(format!("{} rows received", spaced(rows)));
            }
            ("✕", k.c.danger.fg, parts.join(" · "))
        }
        EntryState::Done(RunOutcome::Cancelled) => {
            let mut parts = vec![format!("Cancelled after {}", fmt_elapsed(elapsed))];
            if rows > 0 {
                parts.push(format!("{} rows received", spaced(rows)));
            }
            ("○", k.c.text_muted, parts.join(" · "))
        }
        EntryState::Done(RunOutcome::Abandoned) => {
            ("○", k.c.text_muted, "Abandoned when the tab closed".into())
        }
        EntryState::Queued | EntryState::Running => ("·", k.c.text_muted, String::new()),
    }
}

fn tnum(t: TextStyle) -> TextStyle {
    t.features("'tnum' 1")
}

fn sep(k: &Kit) -> El {
    text("·").font(k.ty.small).color(k.c.text_faint)
}

fn live_box(key: &'static str, placeholder: &'static str, h: &LiveText, k: &Kit) -> El {
    text(placeholder)
        .live_text(h)
        .key(key)
        .font(tnum(k.ty.small))
        .color(k.c.text_muted)
}

fn glyph(g: &'static str, ink: Color, k: &Kit) -> El {
    text(g)
        .key("query/status/glyph")
        .font(k.ty.small_medium)
        .color(ink)
}

/// The status line of query tab `id` (nothing before its first run).
pub fn line(s: &AppState, id: TabId, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let Some(t) = s.query.tabs.get(&id) else {
        return el().key("query/status").h(0.0);
    };
    let Some(e) = shown(s, id) else {
        return el().key("query/status").h(0.0);
    };
    let bar = row()
        .key("query/status")
        .role("status")
        .w_full()
        .min_h(28.0)
        .px(10.0)
        .py(4.0)
        .gap(6.0)
        .center_y();
    if e.state == EntryState::Running {
        return running(s, id, t, e, bar, vcx);
    }
    if let Some(note) = &e.status.cancel {
        return super::cancel::notice(s, id, e, note, bar, vcx);
    }
    let (g, ink, words) = final_line(e, k);
    if words.is_empty() {
        return el().key("query/status").h(0.0);
    }
    bar.child(glyph(g, ink, k)).child(
        text(words)
            .key("query/status/text")
            .font(tnum(k.ty.small))
            .color(k.c.text_muted),
    )
}

/// `(i, n)` for entry `e`, the `i`-th of the run's `n` statements, once an earlier one of them has
/// answered: the connection is up, so the line says which statement runs, not "connecting…"
/// (FU-16 item 6). `None` before any statement answered.
pub fn statement_of(t: &super::state::QueryTab, e: &ResultEntry) -> Option<(usize, usize)> {
    let entries = &t.results.entries;
    let i = entries.iter().position(|x| std::ptr::eq(x, e))?;
    let answered = entries.iter().any(|x| {
        !std::ptr::eq(x, e) && (x.status.source.is_some() || matches!(x.state, EntryState::Done(_)))
    });
    (answered && entries.len() > 1).then_some((i + 1, entries.len()))
}

fn running(
    s: &AppState,
    id: TabId,
    t: &super::state::QueryTab,
    e: &ResultEntry,
    bar: El,
    vcx: &mut ViewCtx<'_>,
) -> El {
    let k = vcx.th.kit;
    let live = &t.status.live;
    let amber = k.c.warning.fg;
    if t.status.cancelling {
        return bar.child(glyph("◐", amber, k)).child(
            text("cancelling…")
                .key("query/status/text")
                .font(k.ty.small)
                .color(k.c.text_muted),
        );
    }
    let cancel = super::cancel::button(id, k);
    let Some(source) = e.status.source else {
        let words = match super::run::readiness(s, id) {
            Readiness::Ready { wakes: true, .. } => {
                let name = t
                    .target
                    .as_ref()
                    .and_then(|tid| s.inventory.store.get(tid))
                    .map_or_else(|| "the service".to_owned(), |t| t.display_name.clone());
                format!("waking {name}…")
            }
            _ => match statement_of(t, e) {
                Some((i, n)) => format!("running statement {i}/{n}…"),
                None => "connecting…".to_owned(),
            },
        };
        return bar
            .child(glyph("⟳", amber, k))
            .child(
                text(words)
                    .key("query/status/text")
                    .font(k.ty.small)
                    .color(k.c.text_muted),
            )
            .child(el().grow(1.0))
            .child(cancel);
    };
    let shape = live.shape();
    let ph_elapsed = if shape.long {
        PH_ELAPSED_LONG
    } else {
        PH_ELAPSED
    };
    let counters = source != ProgressSource::ElapsedOnly;
    let fit = if counters {
        let need = widths(k, shape, ph_elapsed);
        rune::memo::layout_with("query/status/live", move |r| Fit::of(r[2], need))
            .unwrap_or(Fit::All)
    } else {
        Fit::All
    };
    let mut line = row()
        .gap(GAP)
        .center_y()
        .child(glyph("⟳", amber, k))
        // Right-aligned: the clock's slack sits beside the glyph, not before the separator.
        .child(live_box("query/status/elapsed", ph_elapsed, &live.elapsed, k).align(Align::End))
        .child(sep(k));
    if !counters {
        line = line
            .child(
                text("waiting for the Query API")
                    .key("query/status/text")
                    .font(k.ty.small)
                    .color(k.c.text_muted),
            )
            .child(sep(k));
    } else {
        // `310M rows read (41%)` reads as one item: a word space, not a separator gap.
        let mut read = row().gap(PCT_GAP).center_y().child(live_box(
            "query/status/rows",
            PH_ROWS,
            &live.rows,
            k,
        ));
        if shape.pct {
            read = read.child(live_box("query/status/pct", PH_PCT, &live.pct, k));
        }
        line = line.child(read).child(sep(k));
        if fit != Fit::NoBytes {
            line = line
                .child(live_box("query/status/bytes", PH_BYTES, &live.bytes, k))
                .child(sep(k));
        }
        if shape.mem && fit == Fit::All {
            line = line
                .child(live_box("query/status/mem", PH_MEM, &live.mem, k))
                .child(sep(k));
        }
    }
    line = line.child(live_box("query/status/result", PH_RESULT, &live.result, k));
    // What does not fit is dropped (memory, then bytes); a pane narrower still clips the
    // numbers (fading their end), never the Cancel button. A zero basis: the boxes' width
    // never becomes the pane's minimum, and the width read below never depends on them.
    let mut left = col()
        .key("query/status/live")
        .gap(3.0)
        .w(0.0)
        .grow(1.0)
        .shrink()
        .clip_fade(0.0, 0.0, 16.0, 0.0)
        .child(line);
    if counters {
        left = left.child(
            el().key("query/status/bar")
                .size(BAR_W, BAR_H)
                .radius(1.5)
                .live_fill(&live.track)
                .child(
                    el().size(0.0, BAR_H)
                        .radius(1.5)
                        .fill(amber)
                        .live_rect(&live.bar),
                ),
        );
    }
    bar.child(left).child(cancel)
}

/// The gap between the line's boxes and separators.
const GAP: f32 = 6.0;
/// Between `rows read` and its `(41%)`.
const PCT_GAP: f32 = 2.0;

/// The running line's width for each [`Fit`], `[all, no_mem, no_bytes]`, from its
/// placeholders as the boxes set them.
fn widths(k: &Kit, shape: Shape, ph_elapsed: &str) -> [f32; 3] {
    let w = |t: &str, style: TextStyle| rune::text::measure(t, &[], style, None).0;
    let num = |t: &str| w(t, tnum(k.ty.small));
    let item = |t: &str| num(t) + GAP;
    let sep = w("·", k.ty.small) + GAP;
    // glyph, elapsed, ·, rows read [, pct], ·, … , result rows.
    let mut base = w("⟳", k.ty.small_medium) + GAP + item(ph_elapsed) + sep;
    base += item(PH_ROWS) + sep + num(PH_RESULT);
    if shape.pct {
        base += num(PH_PCT) + PCT_GAP;
    }
    let bytes = item(PH_BYTES) + sep;
    let mem = if shape.mem { item(PH_MEM) + sep } else { 0.0 };
    [base + bytes + mem, base + bytes, base]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_goes_first_then_bytes() {
        let need = [400.0, 320.0, 260.0];
        assert_eq!(Fit::of(434.0, need), Fit::All);
        assert_eq!(Fit::of(338.0, need), Fit::NoMem);
        assert_eq!(Fit::of(300.0, need), Fit::NoBytes);
        assert_eq!(Fit::of(100.0, need), Fit::NoBytes);
    }
}
