//! `results` (WB-026): the Query tab's bottom half. One [`ResultEntry`] per executed statement,
//! a strip that switches between them, sub-tabs (Results, Messages, then the panes WB-031 and
//! WB-032 register in [`panes::PANES`]), and a virtualized `rune_kit::Table` over WB-024's
//! column-typed `ResultSet`: typed cells, NULL styling, sort of loaded rows, column resize, a
//! cell cursor, the expand popover, copy as TSV and the row-cap notice. [`grid::grid`] is the
//! plain grid, reusable by the Table page (WB-033).
//!
//! Keys: `results/area`, `results/entries`, `results/entry/<i>`, `results/panes`,
//! `results/pane/<id>`, `results/grid`, `results/cell/<row>-<col>`, `results/cap-notice`,
//! `results/sort-notice`, `results/sort-spinner`, `results/empty-rows`, `results/loading`,
//! `results/expand`, `results/messages`, `results/send-to-agent`, `results/raw`, `results/menu`, `results/copy-ask`.

pub mod cell;
pub mod copy;
pub mod entries;
pub mod expand;
pub mod grid;
#[cfg(test)]
pub(crate) mod layout_tests;
pub mod panes;
pub mod scenes;
pub mod sort;
#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rune::{El, PointerPress, Tx, col, text};
use rune_kit::TableState;
use wb_query::error::QueryError;
use wb_query::progress::Progress;
use wb_query::result::ResultSet;
use wb_query::split::StatementKind;

use crate::action::Action;
use crate::feature::{AppTime, Feature, ViewCtx};
use crate::features::query::state::{EntryState, RunOutcome};
use crate::shell::TabId;
use crate::state::AppState;

/// The grid's element key (one results grid is on screen at a time).
pub const GRID_KEY: &str = "results/grid";
/// The `TableState` key: a single key part, since scroll requests read `/` as a path.
pub const TABLE_KEY: &str = "results-table";

/// One statement's result in a query tab.
pub struct ResultEntry {
    /// The SQL as executed.
    pub sql: Arc<str>,
    pub kind: StatementKind,
    /// Its range in the buffer; `None` once an edit changed its text.
    pub range: Option<Range<usize>>,
    pub query_id: Option<String>,
    pub rows: ResultSet,
    /// Raw bytes of a statement with its own `FORMAT`.
    pub bytes: Vec<u8>,
    pub state: EntryState,
    pub error: Option<QueryError>,
    pub progress: Option<Progress>,
    pub started: Option<Instant>,
    pub elapsed: Duration,
    /// The grid's sort, resized columns, selection and row cursor.
    pub table: TableState,
    /// Display order → source row, when sorted.
    pub perm: Option<Arc<[u32]>>,
    /// The cell cursor's column (a schema column index).
    pub cursor_col: usize,
    /// The expand popover's cell: (source row, column).
    pub expanded: Option<(usize, usize)>,
    /// Numeric columns shown with digit grouping.
    pub group_digits: HashSet<usize>,
    /// The sub-tab picked for this entry; `None` follows the entry (Messages for errors and
    /// statements without rows, else Results).
    pub pane: Option<&'static str>,
    /// Column widths sampled from the first rows, once.
    pub widths: Option<Arc<[f32]>>,
    /// The cell under the pointer: (source row, column).
    pub hover: Option<(usize, usize)>,
    /// The open context menu: where, and its cell.
    pub menu: Option<(PointerPress, usize, usize)>,
    /// A copy over 50 MB waiting for "Copy anyway".
    pub copy_ask: Option<String>,
    /// A row to select and scroll to on the next poll (scenes cannot send scroll requests).
    pub reveal: Option<usize>,
    pub last_sort: Option<(String, rune_kit::SortDir)>,
    pub sort_generation: u64,
    pub sort_job: Option<sort::SortJob>,
    /// WB-027: the status line's numbers and cancel outcome.
    pub status: crate::features::query::status::EntryStatus,
    /// The sub-tab bar's "More ▾" menu is open (FU-16 item 1).
    pub more_open: bool,
    /// The server's time zone (`X-ClickHouse-Timezone`), once the statement started.
    pub server_tz: Option<String>,
}

impl std::fmt::Debug for ResultEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResultEntry")
            .field("sql", &self.sql)
            .field("kind", &self.kind)
            .field("state", &self.state)
            .field("rows", &self.rows.len())
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

impl ResultEntry {
    pub fn new(sql: Arc<str>, kind: StatementKind, range: Range<usize>) -> Self {
        ResultEntry {
            sql,
            kind,
            range: Some(range),
            query_id: None,
            rows: ResultSet::default(),
            bytes: Vec::new(),
            state: EntryState::Queued,
            error: None,
            progress: None,
            started: None,
            elapsed: Duration::ZERO,
            table: TableState::new().key(TABLE_KEY).multi_select(true),
            perm: None,
            cursor_col: 0,
            expanded: None,
            group_digits: HashSet::new(),
            pane: None,
            widths: None,
            hover: None,
            menu: None,
            copy_ask: None,
            reveal: None,
            last_sort: None,
            sort_generation: 0,
            sort_job: None,
            status: Default::default(),
            more_open: false,
            server_tz: None,
        }
    }

    pub fn is_error(&self) -> bool {
        self.state == EntryState::Done(RunOutcome::Error)
    }

    /// Whether the statement produced a result set (a schema arrived).
    pub fn has_rows(&self) -> bool {
        !self.rows.schema().columns.is_empty()
    }

    /// The source row shown at display position `i`.
    pub fn source_row(&self, i: usize) -> usize {
        self.perm
            .as_ref()
            .and_then(|p| p.get(i))
            .map_or(i, |&r| r as usize)
    }

    /// Whether a sort is running on a worker.
    pub fn sorting(&self) -> bool {
        self.sort_job.is_some()
    }

    /// The sub-tab shown: the picked one, else Messages for errors, cancels and statements
    /// without rows or bytes, else Results.
    pub fn pane_id(&self) -> &'static str {
        if let Some(p) = self.pane {
            return p;
        }
        match self.state {
            EntryState::Done(RunOutcome::Error | RunOutcome::Cancelled | RunOutcome::Abandoned) => {
                "messages"
            }
            EntryState::Done(_) if !self.has_rows() && self.bytes.is_empty() => "messages",
            _ => "results",
        }
    }

    /// The source rows the selection names, in display order (the cursor row when none).
    pub fn selected_rows(&self) -> Vec<usize> {
        let picked: HashSet<usize> = self
            .table
            .selected()
            .filter_map(|id| id.parse().ok())
            .filter(|&r| r < self.rows.len())
            .collect();
        if picked.is_empty() {
            return self
                .table
                .cursor()
                .and_then(|c| c.parse().ok())
                .filter(|&r: &usize| r < self.rows.len())
                .into_iter()
                .collect();
        }
        if picked.len() == 1 {
            return picked.into_iter().collect();
        }
        (0..self.rows.len())
            .map(|i| self.source_row(i))
            .filter(|r| picked.contains(r))
            .collect()
    }

    /// The cell cursor: (source row, column), when a row has the cursor.
    pub fn cursor_cell(&self) -> Option<(usize, usize)> {
        let r: usize = self.table.cursor()?.parse().ok()?;
        let cols = self.rows.schema().columns.len();
        (r < self.rows.len() && cols > 0).then_some((r, self.cursor_col.min(cols - 1)))
    }
}

/// A query tab's results area. Lives in each `QueryTab` (WB-025); entries reset on each run.
#[derive(Debug, Default)]
pub struct ResultsState {
    pub entries: Vec<ResultEntry>,
    /// The selected entry.
    pub active: usize,
}

impl ResultsState {
    pub fn active_entry(&self) -> Option<&ResultEntry> {
        self.entries.get(self.active)
    }
}

pub static FEATURE: Feature = Feature {
    id: "results",
    poll: Some(poll),
    ..Feature::NONE
};

/// Samples widths of new results, lands finished sorts and scene reveals.
fn poll(s: &mut AppState, _now: AppTime, tx: &mut Tx) -> bool {
    let mut changed = false;
    let mut pending = false;
    let k = crate::theme::kit();
    for t in s.query.tabs.values_mut() {
        for e in &mut t.results.entries {
            if e.widths.is_none() && !e.rows.is_empty() {
                e.widths = Some(grid::sample_widths(&e.rows, k).into());
                changed = true;
            }
            changed |= sort::land(e);
            pending |= e.sorting();
            if let Some(r) = e.reveal.take() {
                let pos = (0..e.rows.len()).find(|&i| e.source_row(i) == r);
                if pos.is_some() {
                    e.table.reveal(r.to_string(), tx);
                    changed = true;
                }
            }
        }
    }
    if pending && s.services.waker().is_none() {
        // Headless and tests have no waker: look again next frame while a sort runs.
        tx.wake_after(Duration::from_millis(16));
    }
    changed
}

/// The active query tab's entry the grid shows.
pub struct ActiveEntry;

impl grid::EntrySource for ActiveEntry {
    fn get(s: &AppState) -> Option<&ResultEntry> {
        let id = crate::features::query::active(s)?;
        s.query.tabs.get(&id)?.results.active_entry()
    }
    fn get_mut(s: &mut AppState) -> Option<&mut ResultEntry> {
        let id = crate::features::query::active(s)?;
        let r = &mut s.query.tabs.get_mut(&id)?.results;
        let a = r.active;
        r.entries.get_mut(a)
    }
}

fn active_entry(s: &AppState) -> Result<(), &'static str> {
    use grid::EntrySource;
    ActiveEntry::get(s)
        .filter(|e| e.has_rows())
        .map(|_| ())
        .ok_or("no result rows")
}

fn several_entries(s: &AppState) -> Result<(), &'static str> {
    let id = crate::features::query::active(s).ok_or("no query tab is active")?;
    (s.query.tabs.get(&id).map_or(0, |t| t.results.entries.len()) > 1)
        .then_some(())
        .ok_or("only one result")
}

pub static COPY: Action = Action {
    id: "results.copy",
    title: "Copy result rows",
    section: "Results",
    keywords: &["tsv", "clipboard", "spreadsheet"],
    enabled: active_entry,
    run: |s, tx| grid::copy_rows::<ActiveEntry>(s, false, tx),
    ..Action::BASE
};

pub static COPY_WITH_HEADER: Action = Action {
    id: "results.copy_with_header",
    title: "Copy result rows with header",
    section: "Results",
    keywords: &["tsv", "clipboard", "columns"],
    shortcut: Some("shift+cmd+c"),
    enabled: active_entry,
    run: |s, tx| grid::copy_rows::<ActiveEntry>(s, true, tx),
    ..Action::BASE
};

pub static EXPAND: Action = Action {
    id: "results.expand",
    title: "Expand cell",
    section: "Results",
    keywords: &["value", "json", "popover"],
    enabled: active_entry,
    run: |s, tx| grid::expand_cursor::<ActiveEntry>(s, tx),
    ..Action::BASE
};

pub static NEXT_ENTRY: Action = Action {
    id: "results.next_entry",
    title: "Next result",
    section: "Results",
    keywords: &["statement"],
    shortcut: Some("alt+cmd+right"),
    enabled: several_entries,
    run: |s, _| entries::step(s, 1),
    ..Action::BASE
};

pub static PREV_ENTRY: Action = Action {
    id: "results.prev_entry",
    title: "Previous result",
    section: "Results",
    keywords: &["statement"],
    shortcut: Some("alt+cmd+left"),
    enabled: several_entries,
    run: |s, _| entries::step(s, -1),
    ..Action::BASE
};

/// The results area of query tab `id`: the entry strip, sub-tabs, notices and the pane.
pub fn view(s: &AppState, id: TabId, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let Some(tab) = s.query.tabs.get(&id) else {
        return col().key("results/area");
    };
    let r = &tab.results;
    let area = col().key("results/area").w_full().fill(k.c.page);
    let Some(e) = r.active_entry() else {
        return area.min_h(64.0).padding(12.0).child(
            text("Results appear here. ⌘↩ runs the statement under the caret, ⇧⌘↩ runs them all.")
                .key("results/empty")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .wrap()
                .w_full(),
        );
    };
    let mut area = area
        .grow(1.0)
        .min_h(220.0)
        .px(10.0)
        .pt(8.0)
        .gap(6.0)
        .child(entries::strip(s, id, vcx))
        .child(panes::switcher(s, id, e, vcx));
    for n in grid::notices(e, vcx) {
        area = area.child(n);
    }
    area.child(panes::body(s, id, e, vcx))
}
