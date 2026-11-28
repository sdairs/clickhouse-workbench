//! The results area's sub-tabs: Results and Messages, then the panes other issues register.
//!
//! Registration point (design/06-swarm-playbook.md), owned by WB-026: WB-032 (`chart`) and
//! WB-031 (`stats`, `explain`) each append one `&<path>::PANE,` line to `PANES`, in that order
//! (chart, stats, explain). A pane's `view` draws the active entry of query tab `TabId`; its
//! `available` hides its sub-tab for entries it has nothing for.

use std::path::{Path, PathBuf};

use rune::{El, GrowthSpec, ScrollSpec, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, SegmentedControl};
use wb_bridge::StagedItem;
use wb_core::TargetId;
use wb_query::error::QueryError;

use super::entries::spaced;
use super::{ActiveEntry, ResultEntry};
use crate::feature::ViewCtx;
use crate::features::jobs::{ToastKind, ToastSpec};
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

/// UX v2 semantic result pane category (`07-ux-v2.md`: Table or Chart as primary views;
/// Messages, Stats, and Explain grouped under Details).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Pane {
    Table,
    Chart,
    Messages,
    Stats,
    Explain,
}

impl Pane {
    /// Maps a result sub-tab id (`"results"`, `"chart"`, `"messages"`, `"stats"`, `"explain"`)
    /// to its [`Pane`] variant.
    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "results" => Some(Self::Table),
            "chart" => Some(Self::Chart),
            "messages" => Some(Self::Messages),
            "stats" => Some(Self::Stats),
            "explain" => Some(Self::Explain),
            _ => None,
        }
    }

    #[allow(dead_code, reason = "UX v2 pane id helper")]
    pub fn id(self) -> &'static str {
        match self {
            Self::Table => "results",
            Self::Chart => "chart",
            Self::Messages => "messages",
            Self::Stats => "stats",
            Self::Explain => "explain",
        }
    }
}

/// Whether `pane` is a secondary detail view (`Messages`, `Stats`, `Explain`) rather than a
/// primary data view (`Table`, `Chart`).
pub fn is_detail_pane(pane: Pane) -> bool {
    matches!(pane, Pane::Messages | Pane::Stats | Pane::Explain)
}

/// Whether a sub-tab id corresponds to a secondary detail pane (`Messages`, `Stats`, `Explain`).
pub fn is_detail_pane_id(id: &str) -> bool {
    Pane::from_id(id).is_some_and(is_detail_pane)
}

/// Label for the compact overflow menu button: `"Details ▾"` when every overflowed sub-tab is a
/// detail pane (`Messages`, `Stats`, `Explain`), else `"More ▾"`.
pub fn more_button_label(hidden: &[(&'static str, &'static str)]) -> &'static str {
    if !hidden.is_empty() && hidden.iter().all(|(id, _)| is_detail_pane_id(id)) {
        "Details ▾"
    } else {
        "More ▾"
    }
}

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

/// The "More ▾" chip's key: the sub-tabs that don't fit beside Export (FU-16 item 1).
pub const MORE_KEY: &str = "results/panes-more";
/// The bar's width before its first layout: the query column beside the schema pane and the
/// inspector at 1280 × 800, so a one-frame snapshot already lays out as the settled one.
const GUESS_W: f32 = 410.0;
/// Room the sort spinner takes when it shows.
const SPINNER_W: f32 = 84.0;
/// Space kept between the sub-tabs and Export.
const BAR_GAP: f32 = 8.0;

/// A small ghost button's width for `label`.
fn button_w(label: &str, k: &rune_kit::Kit) -> f32 {
    rune::text::measure(label, &[], k.ty.small_medium, None).0 + 2.0 * 10.0 + 2.0
}

/// One segment's width: the control's equal segments are as wide as the widest label.
fn segment_w(titles: &[&str], k: &rune_kit::Kit) -> f32 {
    let font = rune::TextStyle {
        line_height: 13.0,
        ..k.ty.ui
    };
    titles
        .iter()
        .map(|t| rune::text::measure(t, &[], font, None).0)
        .fold(0.0_f32, f32::max)
        + 2.0 * 12.0
        + 2.0
}

/// Which of `n` sub-tabs show in a bar `avail` points wide, the rest going into "More ▾": as many
/// as fit in order, the selected one always shown (it takes the last shown place). Returns the
/// shown indexes in order and whether "More ▾" is needed.
pub fn fit_tabs(
    n: usize,
    sel: Option<usize>,
    avail: f32,
    seg: f32,
    export_w: f32,
    more_w: f32,
) -> (Vec<usize>, bool) {
    let room = (avail - export_w - BAR_GAP).max(0.0);
    if seg * n as f32 <= room {
        return ((0..n).collect(), false);
    }
    let k = (((room - more_w - BAR_GAP).max(0.0) / seg).floor() as usize).clamp(1, n);
    let mut shown: Vec<usize> = (0..k).collect();
    if let Some(sel) = sel.filter(|s| *s >= k && *s < n) {
        shown.pop();
        shown.push(sel);
    }
    (shown, true)
}

/// The segmented control over the sub-tabs, with the sort spinner at its end. Export ▾ is laid
/// out first, pinned right at its natural width; the sub-tabs take what is left, and those that
/// don't fit go into "More ▾". Nothing is clipped (FU-16 item 1).
pub fn switcher(s: &AppState, id: TabId, e: &ResultEntry, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let tabs = tabs(e);
    let current = e.pane_id();
    let titles: Vec<&str> = tabs.iter().map(|t| t.1).collect();
    let sel = tabs.iter().position(|t| t.0 == current);
    let seg = segment_w(&titles, k);
    let mut export_w = button_w("Export ▾", k);
    if e.sorting() {
        export_w += SPINNER_W;
    }
    let more_w = button_w("Details ▾", k).max(button_w("More ▾", k));
    let avail = rune::memo::layout_with("results/bar", |r| r[2]).unwrap_or(GUESS_W);
    let (shown, more) = fit_tabs(tabs.len(), sel, avail, seg, export_w, more_w);
    let shown_titles: Vec<&str> = shown.iter().map(|i| titles[*i]).collect();
    let shown_sel = sel.and_then(|s| shown.iter().position(|i| *i == s));
    let ids: Vec<&'static str> = shown.iter().map(|i| tabs[*i].0).collect();
    let control = SegmentedControl::new(&shown_titles, shown_sel)
        .label("Result view")
        .fit()
        .on_pick(move |s: &mut AppState, i: usize, _| pick(s, id, ids.get(i).copied()))
        .build(k)
        .key("results/panes");
    let mut left = row()
        .key("results/bar-tabs")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .child(control);
    if more {
        let hidden: Vec<(&'static str, &'static str)> = (0..tabs.len())
            .filter(|i| !shown.contains(i))
            .map(|i| tabs[i])
            .collect();
        let more_label = more_button_label(&hidden);
        left = left.child(
            Button::new(more_label)
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Ghost)
                .help(hidden.iter().map(|t| t.1).collect::<Vec<_>>().join(", "))
                .on_press(move |s: &mut AppState| {
                    if let Some(e) = active_entry_mut(s, id) {
                        e.more_open = !e.more_open;
                    }
                })
                .build(k)
                .key(MORE_KEY),
        );
        if e.more_open {
            more_menu(id, &hidden, vcx);
        }
    }
    let mut bar = row()
        .key("results/bar")
        .w_full()
        .gap(BAR_GAP)
        .center_y()
        .child(left);
    if e.sorting() {
        bar = bar.child(
            row()
                .key("results/sort-spinner")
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
    // Export never shrinks: it keeps its natural width at the right edge (FU-16 item 1). The row
    // count is the status line's, not repeated here (FU-11 item 6).
    bar = bar.child(
        row()
            .key("results/bar-export")
            .min_w(export_w - if e.sorting() { SPINNER_W } else { 0.0 })
            .child(crate::features::export::menu::button(id, e, vcx)), // WB-032
    );
    let _ = s;
    bar
}

fn active_entry_mut(s: &mut AppState, id: TabId) -> Option<&mut ResultEntry> {
    let t = s.query.tabs.get_mut(&id)?;
    let a = t.results.active;
    t.results.entries.get_mut(a)
}

fn pick(s: &mut AppState, id: TabId, pane: Option<&'static str>) {
    if let (Some(e), Some(p)) = (active_entry_mut(s, id), pane) {
        e.pane = Some(p);
        e.more_open = false;
    }
}

/// "More ▾" / "Details ▾"'s menu: the sub-tabs that didn't fit, with detail panes (`Messages`,
/// `Stats`, `Explain`) grouped under a subtle `"DETAILS"` label (UX v2).
fn more_menu(id: TabId, hidden: &[(&'static str, &'static str)], vcx: &mut ViewCtx<'_>) {
    let k = vcx.th.kit;
    let mut body = col()
        .key("results/panes-more-menu")
        .role("menu")
        .label("More result views")
        .w(180.0)
        .padding(4.0)
        .gap(2.0);
    let item_row = |pid: &'static str, title: &'static str| {
        k.interactive(
            row()
                .key(format!("results/panes-more/{pid}"))
                .role("menuitem")
                .label(title)
                .w_full()
                .min_h(28.0)
                .px(10.0)
                .center_y()
                .radius(k.radius.sm)
                .child(
                    text(title)
                        .font(k.ty.ui)
                        .color(k.c.text_strong)
                        .a11y_hidden(),
                )
                .on_press(move |s: &mut AppState| pick(s, id, Some(pid))),
        )
    };
    let (details, primary): (Vec<_>, Vec<_>) = hidden
        .iter()
        .copied()
        .partition(|(pid, _)| is_detail_pane_id(pid));
    for (pid, title) in primary {
        body = body.child(item_row(pid, title));
    }
    if !details.is_empty() {
        body = body.child(
            row()
                .key("results/panes-more/details-label")
                .w_full()
                .px(10.0)
                .pt(4.0)
                .pb(2.0)
                .a11y_hidden()
                .child(
                    text("Details")
                        .font(k.ty.text_xsmall_medium)
                        .color(k.c.text_faint),
                ),
        );
        for (pid, title) in details {
            body = body.child(item_row(pid, title));
        }
    }
    vcx.layer.push(
        rune::el()
            .key("results/panes-more-scrim")
            .role("none")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .on_press(move |s: &mut AppState| {
                if let Some(e) = active_entry_mut(s, id) {
                    e.more_open = false;
                }
            }),
    );
    vcx.layer.push(rune_kit::popover::anchored(
        k,
        rune_kit::popover::raised(k, body, k.radius.md),
        MORE_KEY,
        rune_kit::Placement::BottomStart,
        4.0,
    ));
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
                    crate::features::query::editor::editor_message(
                        &s.query.tabs[&id].edit.text,
                        e.range.as_ref(),
                        se,
                    ),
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
            let mut actions = row().gap(8.0).center_y().flex_wrap();
            if wb_query::chctl::refused_auto_enable(err) {
                actions = actions.child(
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
            actions = actions.child(
                Button::new("Send to agent")
                    .control_size(ControlSize::Small)
                    .variant(ButtonVariant::Outline)
                    .help("Stage this query error and open an agent session")
                    .on_press(move |s: &mut AppState| send_error_to_agent(s, id))
                    .build(k)
                    .key("results/send-to-agent"),
            );
            m = m.child(actions);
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
    // Export ▾ is disabled for a statement with its own FORMAT: say why in one line, as the
    // Parquet entry does in the menu (FU-16 item 12); the button's tooltip has it too.
    if let Some(why) = crate::features::export::menu::statement_reason(e) {
        c = c.child(
            text(format!(
                "Export needs a tabular result: {}.",
                lower_first(why)
            ))
            .key("results/raw-export-reason")
            .font(k.ty.small)
            .color(k.c.text_muted)
            .truncate()
            .w_full(),
        );
    }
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

/// Builds a [`StagedItem::QueryError`] from query tab `id`'s active failed result entry.
pub fn build_query_error_staged_item(s: &AppState, id: TabId) -> Option<StagedItem> {
    let tab = s.query.tabs.get(&id)?;
    let entry = tab.results.active_entry()?;
    let err = entry.error.as_ref()?;
    let target = tab
        .target
        .as_ref()
        .map(|tid| {
            s.inventory
                .store
                .get(tid)
                .map_or_else(|| tid.key(), |t| t.display_name.clone())
        })
        .unwrap_or_else(|| "unknown target".to_owned());
    let (error_code, error_message) = match err {
        QueryError::Server(se) => (Some(se.code), se.message.clone()),
        other => (None, other.to_string()),
    };
    let sql = if entry.sql.trim().is_empty() {
        tab.edit.text.clone()
    } else {
        entry.sql.to_string()
    };
    Some(StagedItem::QueryError {
        target,
        database: tab.database.clone(),
        sql,
        error_code,
        error_message,
    })
}

fn query_project_dir(s: &AppState, id: TabId) -> Option<PathBuf> {
    s.projects.active_path().map(Path::to_path_buf).or_else(|| {
        match s.query.tabs.get(&id).and_then(|t| t.target.as_ref()) {
            Some(
                TargetId::LocalClickHouse { project, .. } | TargetId::LocalPostgres { project, .. },
            ) => Some(project.clone()),
            _ => None,
        }
    })
}

fn push_send_toast(s: &mut AppState, title: &str, body: String, kind: ToastKind) {
    s.agents.toast_seq += 1;
    s.toasts.push(ToastSpec {
        key: format!("results-send-agent-{}", s.agents.toast_seq),
        title: title.to_owned(),
        body: Some(body),
        kind,
        action: None,
    });
}

fn send_error_to_agent(s: &mut AppState, id: TabId) {
    let Some(item) = build_query_error_staged_item(s, id) else {
        return;
    };
    let Some(project_dir) = query_project_dir(s, id) else {
        push_send_toast(
            s,
            "Open a project first",
            "Open a project folder before sending a query error to an agent.".to_owned(),
            ToastKind::Info,
        );
        return;
    };
    if let Err(e) = crate::features::agents::send_to_agent(s, &project_dir, item) {
        push_send_toast(
            s,
            "Could not send query error to agent",
            e,
            ToastKind::Failure,
        );
    }
}

fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_lowercase().chain(c).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn raw_lines_split_at_newlines() {
        assert_eq!(raw_lines(b"a,b\n1,2\n"), [0, 4]);
        assert_eq!(raw_lines(b"x"), [0]);
    }

    #[test]
    fn tabs_that_do_not_fit_go_into_more_and_the_selected_one_stays() {
        // Five 80-point tabs, a 70-point Export, a 60-point More: 500 points fit them all.
        assert_eq!(
            fit_tabs(5, Some(0), 500.0, 80.0, 70.0, 60.0),
            (vec![0, 1, 2, 3, 4], false)
        );
        // 410 points: room for three beside More.
        assert_eq!(
            fit_tabs(5, Some(0), 410.0, 80.0, 70.0, 60.0),
            (vec![0, 1, 2], true)
        );
        // The selected tab (Chart, last) takes the last shown place.
        assert_eq!(
            fit_tabs(5, Some(4), 410.0, 80.0, 70.0, 60.0),
            (vec![0, 1, 4], true)
        );
        // Never fewer than one.
        assert_eq!(fit_tabs(5, None, 100.0, 80.0, 70.0, 60.0), (vec![0], true));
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

    #[test]
    fn build_query_error_staged_item_captures_sql_target_db_code_and_message() {
        let mut s = AppState::default();
        super::super::scenes::multi(&mut s);
        let id = crate::features::query::active(&s).expect("active query tab");

        let item = build_query_error_staged_item(&s, id).expect("staged query error");
        let StagedItem::QueryError {
            ref target,
            ref database,
            ref sql,
            error_code,
            ref error_message,
        } = item
        else {
            panic!("expected StagedItem::QueryError, got {item:?}");
        };
        assert_eq!(target, "default");
        assert_eq!(database.as_deref(), Some("analytics"));
        assert!(sql.contains("analytics.missing"), "{sql}");
        assert_eq!(error_code, Some(60));
        assert!(
            error_message.contains("analytics.missing"),
            "{error_message}"
        );

        let md = wb_bridge::staged_context::render_markdown(&item);
        assert!(md.contains("# Query Error"), "{md}");
        assert!(md.contains("60"), "{md}");
        assert!(md.contains("analytics.missing"), "{md}");
    }

    #[test]
    fn send_error_to_agent_toasts_gracefully_without_open_project() {
        let mut s = AppState::default();
        let id = crate::features::query::new_tab(&mut s);
        {
            let tab = s.query.tab_mut(id);
            tab.target = Some(TargetId::CloudService {
                org: "org-1".into(),
                id: "svc-1".into(),
            });
            tab.database = Some("default".into());
            tab.set_text("SELECT * FROM nope");
            let mut entry = ResultEntry::new(
                std::sync::Arc::from("SELECT * FROM nope"),
                wb_query::split::StatementKind::Select,
                0..18,
            );
            entry.state = EntryState::Done(RunOutcome::Error);
            entry.error = wb_query::error::parse_exception(super::super::scenes::UNKNOWN_TABLE)
                .map(QueryError::Server);
            tab.results.entries.push(entry);
            tab.results.active = 0;
        }
        assert_eq!(s.toasts.len(), 0);
        send_error_to_agent(&mut s, id);
        assert_eq!(s.toasts.len(), 1);
    }

    #[test]
    fn error_messages_view_shows_send_to_agent_button() {
        let rt = super::super::layout_tests::settled(super::super::scenes::multi);
        assert!(
            rt.find("results/send-to-agent").is_some(),
            "results/send-to-agent button missing on error view"
        );
    }

    #[test]
    fn is_detail_pane_distinguishes_details_from_primary_views() {
        assert!(!is_detail_pane(Pane::Table));
        assert!(!is_detail_pane(Pane::Chart));
        assert!(is_detail_pane(Pane::Messages));
        assert!(is_detail_pane(Pane::Stats));
        assert!(is_detail_pane(Pane::Explain));

        assert_eq!(Pane::from_id("results"), Some(Pane::Table));
        assert_eq!(Pane::from_id("chart"), Some(Pane::Chart));
        assert_eq!(Pane::from_id("messages"), Some(Pane::Messages));
        assert_eq!(Pane::from_id("stats"), Some(Pane::Stats));
        assert_eq!(Pane::from_id("explain"), Some(Pane::Explain));
        assert_eq!(Pane::from_id("unknown"), None);

        assert!(!is_detail_pane_id("results"));
        assert!(!is_detail_pane_id("chart"));
        assert!(is_detail_pane_id("messages"));
        assert!(is_detail_pane_id("stats"));
        assert!(is_detail_pane_id("explain"));
    }

    #[test]
    fn more_button_label_uses_details_when_only_detail_panes_overflow() {
        assert_eq!(
            more_button_label(&[("stats", "Stats"), ("explain", "Explain")]),
            "Details ▾"
        );
        assert_eq!(more_button_label(&[("messages", "Messages")]), "Details ▾");
        assert_eq!(
            more_button_label(&[("explain", "Explain"), ("chart", "Chart")]),
            "More ▾"
        );
        assert_eq!(more_button_label(&[]), "More ▾");
    }

    #[test]
    fn more_menu_shows_details_grouping_label_for_overflowed_detail_panes() {
        let mut s = AppState::default();
        crate::features::query::status_scenes::done(&mut s);
        let env = rune::Env {
            system_dark: true,
            scale: 2.0,
        };
        // Narrow width guarantees sub-tabs overflow into MORE_KEY even without an inspector pane.
        let mut rt = rune::Runtime::new(s, crate::view::view, (820.0, 800.0), env);
        rt.on_key = Some(crate::shell::on_key);
        rt.poll = Some(crate::shell::poll);
        rt.frame(0.0);
        for _ in 0..8 {
            rt.frame(1.0 / 60.0);
        }
        let (x, y) = rt.find(MORE_KEY).expect("overflow button");
        rt.pointer_move(x, y);
        rt.frame(1.0 / 60.0);
        rt.pointer_down(x, y);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert!(
            rt.find("results/panes-more/details-label").is_some(),
            "expected Details grouping cue in overflow menu"
        );
    }
}
