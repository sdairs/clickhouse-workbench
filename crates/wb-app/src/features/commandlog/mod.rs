//! `commandlog` (WB-008): every clickhousectl command the app runs, in the dock's **Command log**
//! tab: a filterable table, the selected record in the inspector, "Copy command" (row menu and
//! ⌘C) and "Copy as script" for the filtered rows.
//!
//! - The store is `wb_core::command_log::CommandLog`, the app's one `CommandSink`
//!   (`services::sink`): the runner, the fakes and hand-made records all write to it. `setup`
//!   calls [`attach`], which mirrors it to `commands.jsonl` on the app's store and reads the
//!   previous session back (shown under a "Previous session" divider).
//! - `poll` lands a new snapshot only when the log's generation moved and the tab or a selected
//!   record is on screen, so it returns false on frames where nothing arrived.
//! - The table follows the newest row while nothing is selected or the newest row is (rune-kit's
//!   `Table` has no `stick_bottom`, so `poll` scrolls the newest row into view).
//! - Everything shown or copied passes WB-048's value redaction (the store and
//!   `command_log::{command_text, shell_line, export_script}` apply it).
//!
//! Element keys (all inside the tab's root `commandlog`, so found by path suffix):
//! `commandlog/table` (rows: `…/rows/<id>`; each row's command cell is
//! `commandlog/row/<id>`), `commandlog/filter`, `commandlog/kind`, `commandlog/copy-script`,
//! `commandlog/empty`, `commandlog/no-match`, `commandlog/previous-session`,
//! `commandlog/this-session`, `commandlog/inspector`, `commandlog/inspector/copy-command`.
//!
//! Action (registered in `actions.rs`): `commandlog.copy-script` ([`COPY_SCRIPT`]).

mod inspector;
pub mod scenes;
mod view;

use std::sync::Arc;
use std::time::SystemTime;

use rune::{KeyEvent, TextEdit, Tx};
use rune_kit::TableState;
use wb_chctl::CommandRecord;
use wb_core::command_log::{self, CAPACITY, CommandLog, LogFilter, PREVIOUS};

use crate::action::Action;
use crate::feature::{DockSpec, Feature, Selection};
use crate::features::FEATURES;
use crate::state::AppState;

pub static FEATURE: Feature = Feature {
    id: "commandlog",
    dock: Some(DockSpec {
        items: view::items,
        view: view::view,
    }),
    inspector: Some(inspector::inspector),
    poll: Some(poll),
    on_key: Some(on_key),
    ..Feature::NONE
};

/// The dock item id, and the `Selection` feature name.
pub const DOCK_ID: &str = "commandlog";
/// The tab's root key: one path segment, so it scopes scroll requests (`Tx::scroll_into_view_in`
/// matches a scope against whole segments; a key with `/` never matches).
pub const ROOT_KEY: &str = "commandlog";
/// The table's own key (`TableState::key`), inside [`ROOT_KEY`]: its path ends `commandlog/table`.
pub const TABLE_KEY: &str = "table";
/// Row ids of the two dividers.
pub const PREVIOUS_ROW: &str = "previous-session";
pub const THIS_ROW: &str = "this-session";

/// `commandlog.copy-script`.
pub static COPY_SCRIPT: Action = Action {
    id: "commandlog.copy-script",
    title: "Copy the command log as a script",
    section: "Command log",
    keywords: &["commands", "log", "shell", "bash", "export"],
    enabled: copy_script_enabled,
    run: copy_script,
    ..Action::BASE
};

/// One table row: a record, or a divider between sessions.
#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    /// "Previous session": the records read back from `commands.jsonl` follow.
    Previous,
    /// "This session": this run's records follow (shown only after a previous session).
    This,
    Record(Box<CommandRecord>),
}

impl Row {
    /// The table's row id.
    pub fn id(&self) -> std::borrow::Cow<'_, str> {
        match self {
            Row::Previous => PREVIOUS_ROW.into(),
            Row::This => THIS_ROW.into(),
            Row::Record(r) => r.id.to_string().into(),
        }
    }

    pub fn record(&self) -> Option<&CommandRecord> {
        match self {
            Row::Record(r) => Some(r),
            _ => None,
        }
    }
}

/// `AppState::commandlog`.
pub struct State {
    /// The store every `Chctl` the app builds records into.
    pub log: Arc<CommandLog>,
    pub table: TableState,
    /// The filter field's text.
    pub filter: TextEdit,
    pub kind: LogFilter,
    /// The log as last landed, oldest first, and how many leading entries are the previous
    /// session's.
    all: Vec<CommandRecord>,
    previous: usize,
    /// What the table shows: the filtered records with their dividers.
    pub rows: Vec<Row>,
    /// The log generation last landed.
    seen: u64,
    /// The table follows its newest row.
    pub follow: bool,
    /// Whether the tab was on screen at the last poll (it scrolls to the end when it opens).
    was_showing: bool,
    attached: bool,
}

impl Default for State {
    fn default() -> Self {
        State {
            log: CommandLog::new(None, CAPACITY),
            table: TableState::new().key(TABLE_KEY),
            filter: TextEdit::default(),
            kind: LogFilter::All,
            all: Vec::new(),
            previous: 0,
            rows: Vec::new(),
            seen: u64::MAX,
            follow: true,
            was_showing: false,
            attached: false,
        }
    }
}

impl State {
    /// The records the table shows, oldest first.
    pub fn shown(&self) -> impl Iterator<Item = &CommandRecord> {
        self.rows.iter().filter_map(Row::record)
    }

    /// Every record landed so far.
    pub fn all(&self) -> &[CommandRecord] {
        &self.all
    }
}

/// Mirrors the log to `commands.jsonl` on the app's store and reads the previous session back
/// (once; `services::setup` calls it).
pub fn attach(s: &mut AppState) {
    let st = &mut s.commandlog;
    if st.attached {
        return;
    }
    st.attached = true;
    st.log.attach_store(s.store.store().clone());
    st.log.load_previous(PREVIOUS);
}

/// Opens the dock on the Command log.
pub fn open_dock(s: &mut AppState) {
    s.shell.dock.open = true;
    s.shell.dock.active = Some(DOCK_ID.to_owned());
    s.shell.sync();
}

/// Whether the Command log tab is on screen: the dock open on it (it is the default item when
/// none was picked and it comes first).
pub fn showing(s: &AppState) -> bool {
    let dock = &s.shell.dock;
    if !dock.open {
        return false;
    }
    match dock.active.as_deref() {
        Some(a) => a == DOCK_ID,
        None => FEATURES
            .iter()
            .filter_map(|f| f.dock.as_ref())
            .flat_map(|d| (d.items)(s))
            .next()
            .is_some_and(|i| i.id == DOCK_ID),
    }
}

/// The selected record's id, if a record is selected.
pub fn selected(s: &AppState) -> Option<u64> {
    match &s.shell.selection {
        Selection::Item { feature, id } if *feature == DOCK_ID => id.parse().ok(),
        _ => None,
    }
}

/// The selected record as landed.
pub fn selected_record(s: &AppState) -> Option<&CommandRecord> {
    let id = selected(s)?;
    s.commandlog.all.iter().find(|r| r.id == id)
}

/// Selects record `id` (the table, the inspector) and follows the end only if it is the newest.
pub fn select(s: &mut AppState, id: u64) {
    s.commandlog.table.select(id.to_string());
    s.shell.selection = Selection::Item {
        feature: DOCK_ID,
        id: id.to_string(),
    };
    s.commandlog.follow = s.commandlog.shown().last().is_some_and(|r| r.id == id);
    s.shell.sync();
}

/// Rebuilds `rows` from the landed log, the filter text and the kind.
pub fn refilter(s: &mut AppState) {
    let st = &mut s.commandlog;
    let (prev, this) = st.all.split_at(st.previous.min(st.all.len()));
    let text = st.filter.text.clone();
    let keep = |rs: &[CommandRecord]| -> Vec<Row> {
        command_log::filter(rs, &text, st.kind)
            .into_iter()
            .map(|r| Row::Record(Box::new(r.clone())))
            .collect()
    };
    let (prev, this) = (keep(prev), keep(this));
    let mut rows = Vec::with_capacity(prev.len() + this.len() + 2);
    if !prev.is_empty() {
        rows.push(Row::Previous);
        rows.extend(prev);
        rows.push(Row::This);
    }
    rows.extend(this);
    st.rows = rows;
}

/// Lands the log when it moved and is on screen; follows the newest row. True only when it
/// landed something.
fn poll(s: &mut AppState, _now: f64, tx: &mut Tx) -> bool {
    let showing = showing(s);
    let opened = showing && !s.commandlog.was_showing;
    s.commandlog.was_showing = showing;
    if !showing && selected(s).is_none() {
        return false;
    }
    let landed = land(s);
    if showing && (landed || opened) && s.commandlog.follow {
        follow_end(s, tx);
    } else if opened && let Some(id) = selected(s) {
        // Opening on a selection shows the selected row.
        tx.scroll_into_view_in(ROOT_KEY, id.to_string());
    }
    landed
}

/// Takes a new snapshot if the log moved. True when it did.
pub fn land(s: &mut AppState) -> bool {
    let Some((g, all)) = s.commandlog.log.snapshot_since(s.commandlog.seen) else {
        return false;
    };
    let st = &mut s.commandlog;
    st.seen = g;
    st.previous = st.log.previous_len().min(all.len());
    st.all = all;
    refilter(s);
    true
}

/// Scrolls the newest row into view.
fn follow_end(s: &AppState, tx: &mut Tx) {
    if let Some(last) = s.commandlog.rows.last() {
        tx.scroll_into_view_in(ROOT_KEY, last.id().into_owned());
    }
}

/// ⌘C on a selected record copies its runnable line.
fn on_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if !ev.is_command('c') || ev.mods.shift || ev.mods.alt {
        return false;
    }
    let Some(r) = selected_record(s) else {
        return false;
    };
    tx.copy(command_log::shell_line(r));
    true
}

fn copy_script_enabled(s: &AppState) -> Result<(), &'static str> {
    if s.commandlog.log.is_empty() {
        Err("No commands yet")
    } else {
        Ok(())
    }
}

/// `commandlog.copy-script`: the filtered rows as a runnable script, oldest first.
pub fn copy_script(s: &mut AppState, tx: &mut Tx) {
    land(s);
    tx.copy(script(s, SystemTime::now()));
}

/// The script "Copy as script" copies at `now`.
pub fn script(s: &AppState, now: SystemTime) -> String {
    let rows: Vec<&CommandRecord> = s.commandlog.shown().collect();
    command_log::export_script(&rows, now)
}

#[cfg(test)]
mod tests;
