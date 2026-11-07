//! `history`: query history and Cloud saved queries (WB-028), as two of the Query tab's side
//! panes (registered in `query/side_panes.rs`).
//!
//! - **Recording.** `poll` turns each new entry of the query feature's finished-run log
//!   (`QueryFeatureState::finished`, read past [`HistoryState::seen_seq`]) into a
//!   `wb_core::history::HistoryEntry`: SQL through `wb_bridge::policy::redact_sql` (WB-048) and
//!   capped at 64 KiB, appended by `HistoryStore`'s worker under the persistence root
//!   (`history/<target-hash>.jsonl`; a memory store when the app has no root, as in headless runs).
//!   Settings `[history] enabled` (default on) and `skip_prod` (default off) gate it.
//! - **History pane** ([`pane`], ⌘Y): search, scope, filters and rows; the search runs on a
//!   `rune::Latest` (60 ms debounce) over the loaded entries, loaded once on a thread.
//! - **Saved pane** ([`saved`]): a Cloud service's saved queries through `cloud saved-query`.
//! - **Parameters bar** ([`params`]): `{name:Type}` inputs over the editor.
//!
//! Keys: `history/pane`, `history/search`, `history/scope`, `history/outcome`,
//! `history/pinned-only`, `history/list`, `history/row/<id>` (+ `/pin`, `/open`, `/insert`,
//! `/run`, `/copy`, `/forget`), `history/menu`, `history/empty`, `history/clear`,
//! `history/confirm-run`, `history/confirm-clear`; [`saved`]'s `history/saved/…` and
//! [`params`]' `history/params…`.

pub mod pane;
pub mod params;
pub mod saved;
pub mod saved_view;
pub mod scenes;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, mpsc};
use std::time::{Duration, SystemTime};

use rune::{Cx, Latest, PointerPress, TextEdit, Tx, row};
use rune_kit::{Button, ButtonVariant, Dialog};
use uuid::Uuid;
use wb_core::history::{self as core, Filter, HistoryEntry, HistoryStore, OutcomeFilter};
use wb_core::{EnvTag, TargetId};

use crate::action::Action;
use crate::feature::{Feature, ViewCtx};
use crate::features::query::side_pane::{self, SidePaneSpec};
use crate::features::query::state::{FinishedRun, RunMode, RunOutcome};
use crate::shell::TabId;
use crate::state::AppState;
use crate::widgets::modal::Modal as _;

/// The feature id and element-key prefix.
pub const ID: &str = "history";
/// The side panes' ids. They sort after `schema`, so Schema stays the pane a new tab opens on.
pub const PANE_ID: &str = "sql-history";
pub const SAVED_PANE_ID: &str = "sql-saved";
/// The search's debounce.
pub const DEBOUNCE: Duration = Duration::from_millis(60);

pub static FEATURE: Feature = Feature {
    id: ID,
    poll: Some(poll),
    overlays: Some(overlays),
    ..Feature::NONE
};

/// The History side pane (⌘Y).
pub static PANE: SidePaneSpec = SidePaneSpec {
    id: PANE_ID,
    title: "History",
    view: pane::view,
};

/// The Saved side pane (Cloud services' saved queries).
pub static SAVED_PANE: SidePaneSpec = SidePaneSpec {
    id: SAVED_PANE_ID,
    title: "Saved",
    view: saved::view,
};

pub static TOGGLE: Action = Action {
    id: "history.toggle",
    title: "Toggle query history",
    section: "Query",
    keywords: &["history", "recent", "queries", "side pane"],
    shortcut: Some("cmd+y"),
    enabled: has_query_tab,
    run: |s, _| toggle(s),
    ..Action::BASE
};

pub static SAVE_TO_CLOUD: Action = Action {
    id: "history.save_to_cloud",
    title: "Save query to Cloud…",
    section: "Query",
    keywords: &["saved query", "share", "console"],
    command_preview: Some(|_| {
        Some("clickhousectl cloud saved-query create SERVICE_ID --sql-file - --json".to_owned())
    }),
    enabled: saved::can_save,
    run: |s, _| saved::open_dialog(s),
    ..Action::BASE
};

fn has_query_tab(s: &AppState) -> Result<(), &'static str> {
    crate::features::query::active(s)
        .map(|_| ())
        .ok_or("no query tab is active")
}

/// Which entries the History pane lists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Scope {
    /// The tab's target only.
    #[default]
    This,
    All,
}

/// Loading the history files (once, on a thread).
#[derive(Default)]
pub enum Load {
    #[default]
    Idle,
    Loading(mpsc::Receiver<io::Result<Vec<HistoryEntry>>>),
    Ready,
    Failed(String),
}

/// One listed row: an entry, and how many identical consecutive runs it stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    pub id: Uuid,
    pub count: usize,
}

/// What a search answer was computed for.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SearchKey {
    pub q: String,
    pub filter: Filter,
    /// [`HistoryState::version`] of the entries searched.
    pub version: u64,
}

type Answer = (SearchKey, Vec<Row>);

/// `AppState::history`.
pub struct HistoryState {
    /// Opened on first use: under the persistence root, else in memory.
    pub store: Option<Arc<HistoryStore>>,
    /// The last finished-run `seq` recorded.
    pub seen_seq: u64,
    /// Every loaded entry, all targets, oldest first.
    pub entries: Arc<Vec<HistoryEntry>>,
    /// Bumped whenever `entries` changes.
    pub version: u64,
    pub load: Load,
    pub search: TextEdit,
    pub scope: Scope,
    pub outcome: OutcomeFilter,
    pub pinned_only: bool,
    pub latest: Latest<Answer>,
    /// The key of the newest search asked for.
    pub asked: Option<SearchKey>,
    /// The rows of the newest answer, and what it answered.
    pub rows: Vec<Row>,
    pub rows_for: Option<SearchKey>,
    /// Answers landed (tests count them).
    pub answers: u64,
    /// The keyboard cursor in the list.
    pub cursor: Option<Uuid>,
    /// A row's context menu, open at a point.
    pub menu: Option<(Uuid, PointerPress)>,
    /// "Run again" of a writing statement asks first.
    pub confirm_run: Option<Uuid>,
    /// "Clear history for this target" asks first.
    pub confirm_clear: Option<TargetId>,
    /// The wall clock relative times count from: `None` reads the system clock (scenes fix it).
    pub clock: Option<SystemTime>,
    pub waker_set: bool,
    pub saved: saved::SavedState,
    pub params: HashMap<TabId, params::ParamsState>,
}

impl Default for HistoryState {
    fn default() -> Self {
        HistoryState {
            store: None,
            seen_seq: 0,
            entries: Arc::new(Vec::new()),
            version: 0,
            load: Load::Idle,
            search: TextEdit::new(""),
            scope: Scope::This,
            outcome: OutcomeFilter::Any,
            pinned_only: false,
            latest: Latest::default().debounce(DEBOUNCE),
            asked: None,
            rows: Vec::new(),
            rows_for: None,
            answers: 0,
            cursor: None,
            menu: None,
            confirm_run: None,
            confirm_clear: None,
            clock: None,
            waker_set: false,
            saved: saved::SavedState::default(),
            params: HashMap::new(),
        }
    }
}

impl HistoryState {
    pub fn entry(&self, id: Uuid) -> Option<&HistoryEntry> {
        self.entries.iter().find(|e| e.id == id)
    }

    fn changed_entries(&mut self) {
        self.version += 1;
    }

    /// The clock relative times count from.
    pub fn now(&self) -> SystemTime {
        self.clock.unwrap_or_else(SystemTime::now)
    }
}

/// `[history]` in `settings.toml`: `enabled` (default true) and `skip_prod` (default false).
fn setting(s: &AppState, name: &str, default: bool) -> bool {
    s.store
        .settings
        .extra
        .get("history")
        .and_then(|t| t.get(name))
        .and_then(toml::Value::as_bool)
        .unwrap_or(default)
}

/// The store, opened on first use.
pub fn store(s: &mut AppState) -> Arc<HistoryStore> {
    if let Some(st) = &s.history.store {
        return st.clone();
    }
    let st = Arc::new(match s.store.store().root() {
        Some(root) => HistoryStore::open(root),
        None => HistoryStore::memory(),
    });
    s.history.store = Some(st.clone());
    st
}

/// ⌘Y: opens the side pane on History, or closes it when History shows.
pub fn toggle(s: &mut AppState) {
    let Some(tab) = crate::features::query::active(s) else {
        return;
    };
    if shows(s, tab, PANE_ID) {
        s.query.tab_mut(tab).side.pane.toggle();
        s.shell.generation += 1;
    } else {
        side_pane::show(s, tab, PANE_ID);
        s.history.search.focused = true;
        want_load(s);
    }
}

/// Whether `tab`'s side pane is open on `pane`.
pub fn shows(s: &AppState, tab: TabId, pane: &str) -> bool {
    let Some(t) = s.query.tabs.get(&tab) else {
        return false;
    };
    let panes = crate::features::query::side_panes::SIDE_PANES;
    let sel = t
        .side
        .selected
        .as_deref()
        .filter(|id| panes.iter().any(|p| p.id == *id))
        .or_else(|| panes.first().map(|p| p.id));
    t.side.pane.is_open() && sel == Some(pane)
}

/// The tab whose History pane shows now.
fn shown_tab(s: &AppState) -> Option<TabId> {
    crate::features::query::active(s).filter(|t| shows(s, *t, PANE_ID))
}

/// WB-024's `StatementKind`, snake_case.
pub fn kind_name(k: wb_query::split::StatementKind) -> String {
    format!("{k:?}").to_lowercase()
}

/// A finished run as a history entry: SQL redacted and capped.
pub fn entry_from(r: &FinishedRun) -> HistoryEntry {
    let sql = wb_bridge::policy::redact_sql(&r.sql);
    let mut e = HistoryEntry::run(r.target.clone(), &r.target_name, r.started, &sql);
    e.database = r.database.clone();
    e.kind = kind_name(r.kind);
    e.route = match r.route {
        wb_query::transport::Route::Http => core::Route::Http,
        wb_query::transport::Route::QueryApi => core::Route::QueryApi,
    };
    e.query_id = match e.route {
        core::Route::Http => r.query_id.clone(),
        core::Route::QueryApi => None,
    };
    e.outcome = match r.outcome {
        RunOutcome::Ok => core::Outcome::Ok,
        RunOutcome::Capped => core::Outcome::Capped,
        RunOutcome::Error => core::Outcome::Error,
        RunOutcome::Cancelled => core::Outcome::Cancelled,
        RunOutcome::Abandoned => core::Outcome::Abandoned,
    };
    e.error = r.error.clone();
    e.stats = core::EntryStats {
        result_rows: r.result_rows,
        read_rows: r.read_rows,
        read_bytes: r.read_bytes,
        written_rows: r.written_rows,
        elapsed_ms: Some(r.elapsed.as_millis() as u64),
    };
    e.file = r.file.clone();
    e
}

/// Records the finished runs past `seen_seq`. True when the loaded entries changed.
fn record_new(s: &mut AppState) -> bool {
    let seen = s.history.seen_seq;
    let new: Vec<FinishedRun> = s
        .query
        .finished
        .iter()
        .filter(|r| r.seq > seen)
        .cloned()
        .collect();
    let Some(last) = new.last().map(|r| r.seq) else {
        return false;
    };
    s.history.seen_seq = last;
    if !setting(s, "enabled", true) {
        return false;
    }
    let skip_prod = setting(s, "skip_prod", false);
    let st = store(s);
    let mut changed = false;
    for r in new {
        let prod = s
            .inventory
            .store
            .get(&r.target)
            .is_some_and(|t| t.env == Some(EnvTag::Prod));
        if skip_prod && prod {
            continue;
        }
        let e = entry_from(&r);
        st.record(e.clone());
        Arc::make_mut(&mut s.history.entries).push(e);
        changed = true;
    }
    if changed {
        s.history.changed_entries();
    }
    changed
}

/// Starts loading the history files, once.
pub fn want_load(s: &mut AppState) {
    if !matches!(s.history.load, Load::Idle) {
        return;
    }
    let st = store(s);
    if rune::is_headless() {
        let r = st.load_all();
        land_load(s, r);
        return;
    }
    let (tx, rx) = mpsc::channel();
    let waker = s.services.waker();
    std::thread::spawn(move || {
        let _ = tx.send(st.load_all());
        if let Some(w) = waker {
            w();
        }
    });
    s.history.load = Load::Loading(rx);
}

fn land_load(s: &mut AppState, r: io::Result<Vec<HistoryEntry>>) {
    match r {
        Ok(mut loaded) => {
            // Entries recorded while the load ran are in the files too, or not yet: keep one.
            let have: std::collections::HashSet<Uuid> = loaded.iter().map(|e| e.id).collect();
            loaded.extend(
                s.history
                    .entries
                    .iter()
                    .filter(|e| !have.contains(&e.id))
                    .cloned(),
            );
            s.history.entries = Arc::new(loaded);
            s.history.load = Load::Ready;
        }
        Err(e) => s.history.load = Load::Failed(e.to_string()),
    }
    s.history.changed_entries();
}

fn poll_load(s: &mut AppState) -> bool {
    let Load::Loading(rx) = &s.history.load else {
        return false;
    };
    match rx.try_recv() {
        Ok(r) => {
            land_load(s, r);
            true
        }
        Err(mpsc::TryRecvError::Empty) => false,
        Err(mpsc::TryRecvError::Disconnected) => {
            s.history.load = Load::Failed("the history loader stopped".into());
            true
        }
    }
}

/// The search key for `tab`'s pane as it stands.
pub fn search_key(s: &AppState, tab: TabId) -> SearchKey {
    let target = match s.history.scope {
        Scope::This => s.query.tabs.get(&tab).and_then(|t| t.target.clone()),
        Scope::All => None,
    };
    SearchKey {
        q: s.history.search.text.trim().to_owned(),
        filter: Filter {
            outcome: s.history.outcome,
            pinned_only: s.history.pinned_only,
            // `This target` with no target lists nothing rather than everything.
            target: target.or_else(|| {
                (s.history.scope == Scope::This).then(|| TargetId::Remote { id: Uuid::nil() })
            }),
        },
        version: s.history.version,
    }
}

/// The rows a search gives.
pub fn compute(entries: &[HistoryEntry], key: &SearchKey) -> Vec<Row> {
    let found = core::search(entries, &key.q, &key.filter);
    core::collapse(&found)
        .into_iter()
        .map(|(e, count)| Row { id: e.id, count })
        .collect()
}

/// Asks for the rows of `tab`'s pane when its key changed: synchronously headless (so every
/// run's tree is the same), else on the `Latest`.
fn want_search(s: &mut AppState, tab: TabId, tx: &mut Tx) {
    let key = search_key(s, tab);
    if s.history.asked.as_ref() == Some(&key) {
        return;
    }
    s.history.asked = Some(key.clone());
    if rune::is_headless() {
        let rows = compute(&s.history.entries, &key);
        land_rows(s, (key, rows));
        return;
    }
    let entries = s.history.entries.clone();
    s.history.latest.request(
        (entries, key),
        |(entries, key): (Arc<Vec<HistoryEntry>>, SearchKey)| {
            let rows = compute(&entries, &key);
            (key, rows)
        },
    );
    if s.services.waker().is_none() {
        tx.wake_after(Duration::from_millis(16));
    }
}

fn land_rows(s: &mut AppState, (key, rows): Answer) {
    s.history.rows = rows;
    s.history.rows_for = Some(key);
    s.history.answers += 1;
    if s.history
        .cursor
        .is_some_and(|c| !s.history.rows.iter().any(|r| r.id == c))
    {
        s.history.cursor = None;
    }
}

fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    if !s.history.waker_set
        && let Some(w) = s.services.waker()
    {
        s.history.latest.set_waker(w);
        s.history.waker_set = true;
    }
    let mut changed = record_new(s);
    changed |= poll_load(s);
    if let Some(answer) = s.history.latest.take() {
        land_rows(s, answer);
        changed = true;
    }
    if let Some(tab) = shown_tab(s) {
        want_load(s);
        let before = s.history.answers;
        want_search(s, tab, tx);
        changed |= s.history.answers != before;
    }
    if (s.history.latest.is_pending() || matches!(s.history.load, Load::Loading(_)))
        && s.services.waker().is_none()
    {
        tx.wake_after(Duration::from_millis(16));
    }
    changed |= saved::poll(s, now);
    changed |= params::poll(s);
    changed
}

// ---------------------------------------------------------------------------------------------
// Row actions.

/// A new query tab on the entry's target and database with its SQL; the new tab's id.
pub fn open(s: &mut AppState, id: Uuid) -> Option<TabId> {
    let e = s.history.entry(id)?.clone();
    Some(open_sql(s, e.target, e.database, &e.sql))
}

/// A new query tab on `target`/`database` holding `sql`, focused.
pub fn open_sql(s: &mut AppState, target: TargetId, database: Option<String>, sql: &str) -> TabId {
    let tab = crate::features::query::new_tab(s);
    let t = s.query.tab_mut(tab);
    t.target = Some(target);
    t.database = database;
    t.set_text(sql);
    let end = t.edit.text.len();
    t.edit.set_caret(end);
    t.edit.focused = true;
    s.shell.generation += 1;
    tab
}

/// Inserts the entry's SQL at the caret of the active query tab.
pub fn insert(s: &mut AppState, id: Uuid) {
    let (Some(tab), Some(sql)) = (
        crate::features::query::active(s),
        s.history.entry(id).map(|e| e.sql.clone()),
    ) else {
        return;
    };
    let t = s.query.tab_mut(tab);
    t.edit.insert(&sql);
    t.edit.break_history_group();
    t.edit.focused = true;
    crate::features::query::run::shift_ranges(s, tab);
    s.shell.generation += 1;
}

/// Whether the entry's SQL writes (WB-024's kinds, re-split from the SQL).
pub fn writes(e: &HistoryEntry) -> bool {
    wb_query::split::split(&e.sql)
        .iter()
        .any(|st| st.kind.writes())
}

/// "Run again": a new tab, then run all of it; a writing statement asks first.
pub fn run_again(s: &mut AppState, id: Uuid, tx: &mut Tx) {
    let Some(e) = s.history.entry(id) else {
        return;
    };
    if writes(e) {
        s.history.confirm_run = Some(id);
        return;
    }
    run_now(s, id, tx);
}

fn run_now(s: &mut AppState, id: Uuid, tx: &mut Tx) {
    if let Some(tab) = open(s, id) {
        crate::features::query::run::start(s, tab, RunMode::All, tx);
    }
}

/// Pins or unpins the entry.
pub fn set_pinned(s: &mut AppState, id: Uuid, pinned: bool) {
    let Some(target) = s.history.entry(id).map(|e| e.target.clone()) else {
        return;
    };
    store(s).set_pinned(&target, id, pinned);
    if let Some(e) = Arc::make_mut(&mut s.history.entries)
        .iter_mut()
        .find(|e| e.id == id)
    {
        e.pinned = pinned;
    }
    s.history.changed_entries();
}

/// Forgets the entry.
pub fn forget(s: &mut AppState, id: Uuid) {
    let Some(target) = s.history.entry(id).map(|e| e.target.clone()) else {
        return;
    };
    store(s).forget(&target, id);
    Arc::make_mut(&mut s.history.entries).retain(|e| e.id != id);
    s.history.changed_entries();
}

/// Deletes `target`'s history file (after the confirm).
pub fn clear(s: &mut AppState, target: &TargetId) {
    if let Err(e) = store(s).clear(target) {
        log::warn!("history: clear failed: {e}");
    }
    Arc::make_mut(&mut s.history.entries).retain(|e| e.target != *target);
    s.history.changed_entries();
}

/// The newest `n` distinct statements across targets, for the palette (WB-009).
#[allow(dead_code, reason = "WB-009's recent-queries provider reads it")]
pub fn recent(s: &AppState, n: usize) -> Vec<HistoryEntry> {
    core::recent(&s.history.entries, n)
        .into_iter()
        .cloned()
        .collect()
}

/// The target's display name now, else as recorded.
pub fn target_name(s: &AppState, e: &HistoryEntry) -> String {
    s.inventory
        .store
        .get(&e.target)
        .map_or_else(|| e.target_name.clone(), |t| t.display_name.clone())
}

fn overlays(s: &AppState, cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    let k = vcx.th.kit;
    if let Some(id) = s.history.confirm_run
        && let Some(e) = s.history.entry(id)
    {
        let name = target_name(s, e);
        let buttons = row()
            .gap(8.0)
            .child(
                Button::new("Cancel")
                    .on_press(|s: &mut AppState| s.history.confirm_run = None)
                    .build(k)
                    .key("history/confirm-run/cancel"),
            )
            .child(
                Button::new(format!("Run on {name}"))
                    .variant(ButtonVariant::Warning)
                    .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                        s.history.confirm_run = None;
                        run_now(s, id, tx);
                    })
                    .build(k)
                    .key("history/confirm-run/confirm"),
            );
        Dialog::new("history/confirm-run", format!("Run this again on {name}?"))
            .open(true)
            .description(
                "This statement changes data or schema. It runs in a new tab against the same \
                 target and database.",
            )
            .child(buttons)
            .on_close(|s: &mut AppState| s.history.confirm_run = None)
            .mount(k, vcx.layer);
    }
    if let Some(target) = &s.history.confirm_clear {
        let name = s
            .inventory
            .store
            .get(target)
            .map_or_else(|| "this target".to_owned(), |t| t.display_name.clone());
        let t = target.clone();
        let buttons = row()
            .gap(8.0)
            .child(
                Button::new("Cancel")
                    .on_press(|s: &mut AppState| s.history.confirm_clear = None)
                    .build(k)
                    .key("history/confirm-clear/cancel"),
            )
            .child(
                Button::new("Clear history")
                    .variant(ButtonVariant::Danger)
                    .on_press(move |s: &mut AppState| {
                        s.history.confirm_clear = None;
                        clear(s, &t);
                    })
                    .build(k)
                    .key("history/confirm-clear/confirm"),
            );
        Dialog::new(
            "history/confirm-clear",
            format!("Clear history for {name}?"),
        )
        .open(true)
        .description("Every recorded statement for this target, pinned ones too, is deleted.")
        .child(buttons)
        .on_close(|s: &mut AppState| s.history.confirm_clear = None)
        .mount(k, vcx.layer);
    }
    saved::overlays(s, cx, vcx);
}
