//! The results area's sub-tabs: Results and Messages, then the panes other issues register.
//!
//! Registration point (design/06-swarm-playbook.md), owned by WB-026: WB-032 (`chart`) and
//! WB-031 (`stats`, `explain`) each append one `&<path>::PANE,` line to `PANES`, in that order
//! (chart, stats, explain). A pane's `view` draws the active entry of query tab `TabId`; its
//! `available` hides its sub-tab for entries it has nothing for.

use rune::{El, GrowthSpec, ScrollSpec, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, SegmentedControl};
use wb_query::error::QueryError;

use super::entries::spaced;
use super::{ActiveEntry, ResultEntry};
use crate::feature::ViewCtx;
use crate::features::query::state::{EntryState, RunOutcome};
use crate::shell::TabId;
use crate::state::AppState;

/// A registered result pane.
pub struct PaneSpec {
    /// Unique, no `/`: the sub-tab's id (`results/pane/<id>`).
    pub id: &'static str,
    pub title: &'static str,
    pub view: fn(&AppState, TabId, &mut ViewCtx<'_>) -> El,
    pub available: fn(&ResultEntry) -> bool,
}

#[rustfmt::skip]
pub static PANES: &[&PaneSpec] = &[
    &crate::features::explain::STATS_PANE,
    &crate::features::explain::EXPLAIN_PANE,
    &crate::features::chart::PANE,
];

/// Raw output shown at most (then "truncated; export to see all").
pub const RAW_LIMIT: usize = 2 << 20;

/// The sub-tabs for `e`: `(id, title)`. A pane the entry is on keeps its sub-tab even when it has
/// nothing for the entry (it shows its empty state), so the control never loses its selection
/// (FU-11 item 16).
pub fn tabs(e: &ResultEntry) -> Vec<(&'static str, &'static str)> {
    let mut v = vec![("results", "Results"), ("messages", "Messages")];
    v.extend(
        PANES
            .iter()
            .filter(|p| (p.available)(e) || e.pane == Some(p.id))
            .map(|p| (p.id, p.title)),
    );
    v
}

/// The segmented control over the sub-tabs, with the sort spinner at its end.
pub fn switcher(s: &AppState, id: TabId, e: &ResultEntry, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let tabs = tabs(e);
    let current = e.pane_id();
    let titles: Vec<&str> = tabs.iter().map(|t| t.1).collect();
    let sel = tabs.iter().position(|t| t.0 == current);
    let ids: Vec<&'static str> = tabs.iter().map(|t| t.0).collect();
    let control = SegmentedControl::new(&titles, sel)
        .label("Result view")
        .fit()
        .on_pick(move |s: &mut AppState, i: usize, _| {
            if let Some(t) = s.query.tabs.get_mut(&id) {
                let a = t.results.active;
                if let (Some(e), Some(p)) = (t.results.entries.get_mut(a), ids.get(i)) {
                    e.pane = Some(p);
                }
            }
        })
        .build(k)
        .key("results/panes");
    // No row gap: beside the side pane four sub-tabs and Export ▾ fit in the query column only
    // with every point the spacer would otherwise spend on two gaps.
    let mut bar = row()
        .w_full()
        .center_y()
        .child(control)
        .child(rune::el().grow(1.0).min_w(2.0));
    if e.sorting() {
        bar = bar.child(
            row()
                .key("results/sort-spinner")
                .pr(10.0)
                .gap(6.0)
                .center_y()
                .child(
                    rune_kit::Spinner::new()
                        .size(12.0)
                        .color(vcx.th.t.status(crate::theme::StatusHue::Transition))
                        .build(k),
                )
                .child(text("Sorting…").font(k.ty.small).color(k.c.text_muted)),
        );
    }
    // Export stays pinned right and never clipped, and the sub-tabs keep their natural width
    // (no tab label is ellipsized); the row count is the status line's, not repeated here
    // (FU-11 item 6).
    bar = bar.child(crate::features::export::menu::button(id, e, vcx)); // WB-032
    let _ = s;
    bar
}

/// The current sub-tab's content.
pub fn body(s: &AppState, id: TabId, e: &ResultEntry, vcx: &mut ViewCtx<'_>) -> El {
    let pane = e.pane_id();
    let content = match pane {
        "messages" => messages(s, id, e, vcx),
        "results" if !e.bytes.is_empty() => raw(e, vcx),
        "results" => results(s, e, vcx),
        other => match PANES.iter().find(|p| p.id == other) {
            Some(p) => (p.view)(s, id, vcx),
            None => messages(s, id, e, vcx),
        },
    };
    col()
        .key(format!("results/pane/{pane}"))
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(content)
}

fn results(s: &AppState, e: &ResultEntry, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    if !e.has_rows() {
        let (msg, key) = match e.state {
            EntryState::Queued => ("Waiting for the statements before it.", "results/queued"),
            EntryState::Running => ("Running…", "results/loading"),
            _ => ("This statement returned no result set.", "results/no-rows"),
        };
        let mut r = row().key(key).padding(12.0).gap(8.0).center_y();
        if e.state == EntryState::Running {
            // The transition amber, as every other loading spinner (FU-05).
            r = r.child(
                rune_kit::Spinner::new()
                    .size(12.0)
                    .color(vcx.th.t.status(crate::theme::StatusHue::Transition))
                    .build(k),
            );
        }
        return r.child(text(msg).font(k.ty.small).color(k.c.text_muted));
    }
    super::grid::grid::<ActiveEntry>(super::grid::GridOptions::default(), s, vcx)
}

/// A one-line summary of a statement that ended: `OK · 1 234 rows written · 0.12 s`.
pub fn summary(e: &ResultEntry) -> String {
    let secs = format!("{:.2} s", e.elapsed.as_secs_f64());
    let mut parts = vec!["OK".to_owned()];
    let p = e.progress.clone().unwrap_or_default();
    if e.has_rows() {
        let n = e.rows.len() as u64;
        parts.push(format!(
            "{} {}",
            spaced(n),
            if n == 1 { "row" } else { "rows" }
        ));
    }
    if p.written_rows > 0 {
        parts.push(format!("{} rows written", spaced(p.written_rows)));
    }
    if p.read_rows > 0 {
        parts.push(format!("{} rows read", spaced(p.read_rows)));
    }
    parts.push(secs);
    parts.join(" · ")
}

fn line(k: &rune_kit::Kit, key: String, words: String, ink: rune::Color) -> El {
    text(words)
        .key(key)
        .font(k.ty.small)
        .color(ink)
        .wrap()
        .selectable(true)
        .selection_color(k.selection())
}

/// The Messages sub-tab: the outcome, a server error with its code and position, and the fixes.
fn messages(s: &AppState, id: TabId, e: &ResultEntry, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let mut m = col()
        .key("results/messages")
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .radius(k.radius.md)
        .fill(if e.is_error() {
            k.c.danger.bg
        } else {
            k.c.layer_01
        });
    let first = e.sql.lines().next().unwrap_or_default().to_owned();
    m = m.child(text(first).font(k.ty.mono).color(k.c.text_faint).truncate());
    match (e.state, &e.error) {
        (EntryState::Done(RunOutcome::Error), Some(err)) => {
            let (head, detail) = match err {
                QueryError::Server(se) => (
                    format!(
                        "Code {}{}",
                        se.code,
                        se.name
                            .as_ref()
                            .map(|n| format!(" · {n}"))
                            .unwrap_or_default()
                    ),
                    se.message.clone(),
                ),
                other => ("Failed".to_owned(), other.to_string()),
            };
            m = m
                .child(
                    text(head)
                        .key("results/messages/code")
                        .font(k.ty.small_medium)
                        .color(k.c.danger.fg),
                )
                .child(line(
                    k,
                    "results/messages/text".into(),
                    detail,
                    k.c.text_base,
                ));
            if let QueryError::Server(se) = err
                && let Some(p) = se.position
            {
                let at = crate::features::query::editor::error_position(
                    &s.query.tabs[&id].edit.text,
                    e.range.as_ref(),
                    &p,
                );
                let mut b = row()
                    .gap(8.0)
                    .center_y()
                    .child(text(at).font(k.ty.small).color(k.c.text_muted));
                if s.query.tabs[&id].error_mark.is_some() {
                    b = b.child(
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
                            .key("results/show-error"),
                    );
                }
                m = m.child(b);
            }
            if wb_query::chctl::refused_auto_enable(err) {
                m = m.child(
                    Button::new("Enable Query API…")
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Warning)
                        .on_press(move |s: &mut AppState| {
                            crate::features::query::ask_enable_api(s, id)
                        })
                        .build(k)
                        .key("query/enable-query-api"),
                );
            }
        }
        (EntryState::Done(RunOutcome::Cancelled), _) => {
            let may = matches!(e.error, Some(QueryError::Cancelled { may_complete: true }));
            // The server hasn't confirmed the stop yet (the status line's "still stopping").
            let pending = crate::features::query::cancel::unconfirmed(e);
            let words = if pending {
                "Cancelling… the server hasn't confirmed the stop yet."
            } else if may {
                "Cancelled. The server may still complete the statement."
            } else {
                "Cancelled."
            };
            m = m.child(line(
                k,
                "results/messages/text".into(),
                words.into(),
                k.c.text_base,
            ));
        }
        (EntryState::Done(RunOutcome::Abandoned), _) => {
            m = m.child(line(
                k,
                "results/messages/text".into(),
                "Abandoned when the tab closed.".into(),
                k.c.text_muted,
            ));
        }
        (EntryState::Done(_), _) => {
            m = m.child(line(
                k,
                "results/messages/text".into(),
                summary(e),
                k.c.text_base,
            ));
        }
        (EntryState::Running, _) => {
            m = m.child(text("Running…").font(k.ty.small).color(k.c.text_muted));
        }
        (EntryState::Queued, _) => {
            m = m.child(
                text("Waiting for the statements before it.")
                    .font(k.ty.small)
                    .color(k.c.text_muted),
            );
        }
    }
    col().w_full().child(m)
}

/// Line starts of the shown part of `bytes`.
fn raw_lines(bytes: &[u8]) -> Vec<usize> {
    let shown = &bytes[..bytes.len().min(RAW_LIMIT)];
    let mut v = vec![0];
    v.extend(
        shown
            .iter()
            .enumerate()
            .filter(|(i, b)| **b == b'\n' && i + 1 < shown.len())
            .map(|(i, _)| i + 1),
    );
    v
}

/// A statement with its own `FORMAT`: its bytes as mono text, one selectable line per row.
fn raw(e: &ResultEntry, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let starts = std::rc::Rc::new(raw_lines(&e.bytes));
    let n = starts.len();
    let line_h = 18.0;
    let rows = col()
        .key("results/raw/lines")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            n,
            line_h,
            |_: &AppState, i| std::borrow::Cow::Owned(format!("l{i}")),
            move |s: &AppState, i| {
                use super::grid::EntrySource;
                let words = ActiveEntry::get(s).map_or_else(String::new, |e| {
                    let shown = &e.bytes[..e.bytes.len().min(RAW_LIMIT)];
                    let a = starts.get(i).copied().unwrap_or(shown.len());
                    let b = starts.get(i + 1).copied().unwrap_or(shown.len());
                    let l = String::from_utf8_lossy(&shown[a..b]);
                    l.trim_end_matches(['\n', '\r'])
                        .chars()
                        .take(4096)
                        .collect()
                });
                row().key(format!("l{i}")).h(line_h).center_y().child(
                    text(words)
                        .font(k.ty.mono)
                        .color(k.c.text_base)
                        .selectable(true)
                        .selection_color(k.selection()),
                )
            },
        );
    let mut c = col()
        .key("results/raw")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(4.0)
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .px(10.0)
                .radius(k.radius.md)
                .fill(k.c.layer_01)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(rows),
        );
    if e.bytes.len() > RAW_LIMIT {
        c = c.child(
            text("Truncated at 2 MiB; export to see all.")
                .key("results/raw-truncated")
                .font(k.ty.small)
                .color(k.c.text_muted),
        );
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_lines_split_at_newlines() {
        assert_eq!(raw_lines(b"a,b\n1,2\n"), [0, 4]);
        assert_eq!(raw_lines(b"x"), [0]);
    }

    #[test]
    fn pane_ids_are_unique_and_slash_free() {
        let mut ids: Vec<&str> = vec!["results", "messages"];
        ids.extend(PANES.iter().map(|p| p.id));
        let n = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), n);
        assert!(ids.iter().all(|i| !i.contains('/')));
    }
}
