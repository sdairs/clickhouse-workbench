//! `completion`: context-aware completion in the SQL editor (WB-030). A popup
//! (`rune_kit::PopupList`, [`popup`]) follows typing without taking focus; the editor's key hook
//! ([`on_editor_key`], one line in WB-025's `editor.rs`) routes Up/Down (⌃N/⌃P), Return/Tab, Esc
//! and Left/Right to it while it is open. Items come from `wb_query::complete` run off the UI
//! thread with `rune::Latest` (30 ms debounce) over the tab target's index: the version-level
//! parts loaded once per (target, server version) on the tab's first keystroke, and WB-029's
//! catalog, whose loads completion asks for (databases, a database's tables, a table's columns)
//! when the context needs them; when they land, the open popup asks again.
//!
//! Opens by itself after `.` and after two identifier characters (setting `completion.auto` in
//! `settings.toml`, default on), or with ⌃Space (`completion.trigger`). Closes when the caret
//! leaves the word, on blur, on Esc, or when nothing matches (a ⌃Space popup stays and says so).
//!
//! Keys: `completion/popup` (PopupList: content `completion/popup-content`, items
//! `completion/popup-option-<i>`, while the index loads a trailing
//! `completion/popup-option-loading` row, or the `…/empty` row reading `Loading completions…`),
//! `completion/caret` (the caret-line anchor).

pub mod popup;
pub mod scenes;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use rune::{Key, KeyEvent, Latest, Tx};
use wb_core::TargetId;
use wb_query::catalog::CatalogSnapshot;
use wb_query::complete::{
    self, Completion, Context, Index, IndexLoader, LIMIT, Parts, accept_range, analyze, fragment,
    statement_region,
};

use crate::action::Action;
use crate::feature::Feature;
use crate::features::query::state::{Readiness, text_hash};
use crate::features::schema::state::Job;
use crate::features::schema::tree::LoadMark;
use crate::shell::TabId;
use crate::state::AppState;

/// The feature id and element-key prefix.
pub const ID: &str = "completion";
/// Requests wait this long after the last keystroke.
pub const DEBOUNCE: Duration = Duration::from_millis(30);

pub static FEATURE: Feature = Feature {
    id: ID,
    poll: Some(poll),
    overlays: Some(popup::overlay),
    ..Feature::NONE
};

pub static TRIGGER: Action = Action {
    id: "completion.trigger",
    title: "Show completions",
    section: "Query",
    keywords: &["autocomplete", "suggest", "intellisense"],
    shortcut: Some("ctrl+space"),
    enabled: |s| {
        crate::features::query::active(s)
            .map(|_| ())
            .ok_or("no query tab is active")
    },
    run: |s, _| {
        if let Some(id) = crate::features::query::active(s) {
            s.query.tab_mut(id).edit.focused = true;
            open(s, id, true);
        }
    },
    ..Action::BASE
};

/// A target's version-level parts.
#[derive(Clone, Debug)]
pub enum Base {
    Loading,
    Ready(Arc<Parts>),
    /// The load failed (logged): the built-in keywords and the catalog still complete.
    Failed,
}

/// What the poll saw of the active tab last time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seen {
    pub tab: TabId,
    pub hash: u64,
    pub len: usize,
    pub caret: usize,
}

/// The catalog's shape, to notice a load landing: databases listed, databases with objects,
/// tables with columns.
pub type CatalogSig = (bool, usize, usize);

/// `AppState::completion`.
pub struct CompletionState {
    /// Off: nothing opens, loads or asks (tests that count a transport's requests).
    pub enabled: bool,
    pub open: bool,
    /// Opened with ⌃Space: stays open with no matches.
    pub manual: bool,
    pub tab: Option<TabId>,
    /// The fragment's start (absolute byte) the popup was opened for.
    pub anchor: usize,
    pub items: Vec<Completion>,
    pub active: Option<usize>,
    /// The request generation whose answer may land.
    pub generation: u64,
    pub results: Latest<(u64, Vec<Completion>)>,
    /// The catalog shape the last request saw.
    pub requested_sig: Option<CatalogSig>,
    pub seen: Option<Seen>,
    /// The text hash right after an accept: no auto-open on it.
    pub suppress: Option<u64>,
    pub bases: HashMap<TargetId, Base>,
    pub tx: mpsc::Sender<(TargetId, Result<Parts, String>)>,
    pub rx: mpsc::Receiver<(TargetId, Result<Parts, String>)>,
    pub waker_set: bool,
}

impl Default for CompletionState {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        CompletionState {
            enabled: true,
            open: false,
            manual: false,
            tab: None,
            anchor: 0,
            items: Vec::new(),
            active: None,
            generation: 0,
            results: Latest::default().debounce(DEBOUNCE),
            requested_sig: None,
            seen: None,
            suppress: None,
            bases: HashMap::new(),
            tx,
            rx,
            waker_set: false,
        }
    }
}

impl CompletionState {
    /// The popup is open on `tab`.
    pub fn open_on(&self, tab: TabId) -> bool {
        self.open && self.tab == Some(tab)
    }

    fn close(&mut self) {
        if self.open {
            self.open = false;
            self.manual = false;
            self.items.clear();
            self.active = None;
            self.generation += 1;
            self.results.cancel();
        }
    }
}

/// `completion.auto` in `settings.toml` (default on).
pub fn auto(s: &AppState) -> bool {
    s.store
        .settings
        .extra
        .get("completion")
        .and_then(|t| t.get("auto"))
        .and_then(toml::Value::as_bool)
        .unwrap_or(true)
}

/// The tab's target, database and whether its base is still loading.
fn target_of(s: &AppState, tab: TabId) -> (Option<TargetId>, Option<String>) {
    let t = s.query.tabs.get(&tab);
    (
        t.and_then(|t| t.target.clone()),
        t.and_then(|t| t.database.clone()),
    )
}

/// Whether the popup should say `Loading completions…` rather than `No completions`.
pub fn loading(s: &AppState) -> bool {
    let Some(tab) = s.completion.tab else {
        return false;
    };
    match target_of(s, tab)
        .0
        .and_then(|t| s.completion.bases.get(&t).cloned())
    {
        Some(Base::Loading) => true,
        Some(_) | None => false,
    }
}

/// The index for `target`: its loaded parts (else the built-in keywords) over WB-029's catalog.
pub fn index_for(s: &AppState, target: Option<&TargetId>) -> Index {
    let catalog = target
        .and_then(|t| s.schema.targets.get(t))
        .map(|t| t.catalog.clone())
        .unwrap_or_default();
    match target.and_then(|t| s.completion.bases.get(t)) {
        Some(Base::Ready(p)) => Index::from_shared(p.clone(), catalog),
        _ => Index::builtin().with_catalog(catalog),
    }
}

fn catalog_sig(c: &CatalogSnapshot) -> CatalogSig {
    (
        c.databases().is_some(),
        c.loaded_databases().len(),
        c.loaded_columns().len(),
    )
}

fn sig_of(s: &AppState, target: Option<&TargetId>) -> CatalogSig {
    target
        .and_then(|t| s.schema.targets.get(t))
        .map_or((false, 0, 0), |t| catalog_sig(&t.catalog))
}

/// Opens the popup on `tab` at its caret (manual: ⌃Space).
pub fn open(s: &mut AppState, tab: TabId, manual: bool) {
    let Some(t) = s.query.tabs.get(&tab) else {
        return;
    };
    let caret = t.edit.focus;
    let Some(f) = fragment(&t.edit.text, caret) else {
        return;
    };
    let c = &mut s.completion;
    c.open = true;
    c.manual = manual;
    c.tab = Some(tab);
    c.anchor = f.range.start;
    c.active = None;
    ensure_base(s, tab);
    request(s, tab);
}

/// Asks for items at `tab`'s caret, off the UI thread, and the catalog loads the context needs.
fn request(s: &mut AppState, tab: TabId) {
    let Some(t) = s.query.tabs.get(&tab) else {
        return;
    };
    let text = &t.edit.text;
    let caret = t.edit.focus.min(text.len());
    let region = statement_region(text, caret);
    let stmt = text[region.clone()].to_owned();
    let rel = caret - region.start;
    let (target, db) = target_of(s, tab);
    let (ctx, _) = analyze(&stmt, rel);
    if let Some(target) = &target {
        want_loads(s, target, &ctx, db.as_deref());
    }
    let index = index_for(s, target.as_ref());
    s.completion.requested_sig = Some(sig_of(s, target.as_ref()));
    let c = &mut s.completion;
    c.generation += 1;
    let generation = c.generation;
    c.results.request(
        (generation, index, stmt, rel, db),
        |(g, index, stmt, rel, db)| {
            (
                g,
                complete::complete(&index, &stmt, rel, db.as_deref(), LIMIT),
            )
        },
    );
}

/// Queues WB-029's catalog loads `ctx` needs on `target`: the database list, a database's
/// objects, the columns of a referenced table. A load that failed is not retried from here.
fn want_loads(s: &mut AppState, target: &TargetId, ctx: &Context, db: Option<&str>) {
    let default_db = db.unwrap_or(complete::DEFAULT_DB).to_owned();
    let mut jobs = Vec::new();
    {
        let ts = s.schema.targets.get(target);
        let cat = ts.map(|t| &t.catalog);
        let db_failed =
            |d: &str| ts.is_some_and(|t| matches!(t.db_marks.get(d), Some(LoadMark::Failed(_))));
        let objects = |d: &str, jobs: &mut Vec<Job>| {
            if cat.and_then(|c| c.objects(d)).is_none() && !db_failed(d) {
                jobs.push(Job::Objects(d.to_owned()));
            }
        };
        let columns =
            |d: &str, table: &str, jobs: &mut Vec<Job>| match cat.and_then(|c| c.objects(d)) {
                None => objects(d, jobs),
                Some(o) if o.table(table).is_some() => {
                    let failed = ts.is_some_and(|t| {
                        matches!(
                            t.col_marks.get(&(d.to_owned(), table.to_owned())),
                            Some(LoadMark::Failed(_))
                        )
                    });
                    if cat.and_then(|c| c.columns(d, table)).is_none() && !failed {
                        jobs.push(Job::Columns(d.to_owned(), table.to_owned()));
                    }
                }
                Some(_) => {}
            };
        match ctx {
            Context::TableRef { db: None } => {
                if cat.and_then(CatalogSnapshot::databases).is_none()
                    && ts.is_none_or(|t| t.databases_failed.is_none())
                {
                    jobs.push(Job::Databases);
                }
                objects(&default_db, &mut jobs);
            }
            Context::TableRef { db: Some(d) } => objects(d, &mut jobs),
            Context::ColumnOf { table } => {
                columns(
                    table.db.as_deref().unwrap_or(&default_db),
                    &table.table,
                    &mut jobs,
                );
            }
            Context::Expression { tables } | Context::Other { tables } => {
                for t in tables {
                    columns(t.db.as_deref().unwrap_or(&default_db), &t.table, &mut jobs);
                }
            }
            _ => {}
        }
    }
    for j in jobs {
        crate::features::schema::load::queue(s, target, j);
    }
}

/// Loads `tab`'s target's version-level parts once (again when the server's version changed).
fn ensure_base(s: &mut AppState, tab: TabId) {
    let Some(id) = target_of(s, tab).0 else {
        return;
    };
    let Some(target) = s.inventory.store.get(&id).cloned() else {
        return;
    };
    let stale = match s.completion.bases.get(&id) {
        None => true,
        Some(Base::Ready(p)) => target.version.as_deref().is_some_and(|v| {
            !p.version.is_empty() && !p.version.starts_with(v) && !v.starts_with(&p.version)
        }),
        Some(Base::Loading | Base::Failed) => false,
    };
    if !stale
        || !matches!(
            crate::features::query::run::readiness_of(&target),
            Readiness::Ready { .. }
        )
    {
        return;
    }
    let Some(handle) = crate::features::schema::load::handle(s) else {
        return;
    };
    s.completion.bases.insert(id.clone(), Base::Loading);
    let resolver = s.query.resolver.clone();
    let tx = s.completion.tx.clone();
    let waker = s.services.waker();
    handle.spawn(async move {
        let result = match resolver(&target) {
            Ok(r) => IndexLoader::new(r.transport.as_ref())
                .load_parts()
                .await
                .map_err(|e| crate::features::schema::load::message(&e)),
            Err(e) => Err(e.to_string()),
        };
        let _ = tx.send((id, result));
        if let Some(w) = waker {
            w();
        }
    });
}

/// Lands loaded parts; true when an open popup asked again.
fn land_bases(s: &mut AppState) -> bool {
    let mut again = false;
    while let Ok((id, r)) = s.completion.rx.try_recv() {
        let base = match r {
            Ok(p) => Base::Ready(Arc::new(p)),
            Err(e) => {
                log::warn!("completion index for {}: {e}", id.key());
                Base::Failed
            }
        };
        s.completion.bases.insert(id.clone(), base);
        if let Some(tab) = s.completion.tab.filter(|_| s.completion.open)
            && target_of(s, tab).0.as_ref() == Some(&id)
        {
            request(s, tab);
            again = true;
        }
    }
    again
}

/// Lands the newest items; true when the popup changed.
fn land_results(s: &mut AppState) -> bool {
    let Some((g, items)) = s.completion.results.take() else {
        return false;
    };
    let loading = loading(s);
    let c = &mut s.completion;
    if g != c.generation || !c.open {
        return false;
    }
    if items.is_empty() && !c.manual && !loading {
        c.close();
        return true;
    }
    c.items = items;
    c.active = c.active.filter(|&i| i < c.items.len());
    true
}

fn poll(s: &mut AppState, _now: f64, tx: &mut Tx) -> bool {
    if !s.completion.waker_set
        && let Some(w) = s.services.waker()
    {
        s.completion.results.set_waker(w);
        s.completion.waker_set = true;
    }
    let mut changed = land_bases(s);
    changed |= land_results(s);
    if s.completion.enabled {
        changed |= follow(s);
    }
    if s.services.waker().is_none()
        && (s.completion.results.is_pending()
            || s.completion
                .bases
                .values()
                .any(|b| matches!(b, Base::Loading)))
    {
        // No waker (tests): look again next frame while work is in flight.
        tx.wake_after(Duration::from_millis(16));
    }
    changed
}

/// Follows the active editor: opens after typing, re-asks as the fragment changes, closes when
/// the caret leaves the word or the editor. True when the popup closed or opened.
fn follow(s: &mut AppState) -> bool {
    let Some(tab) = crate::features::query::active(s) else {
        s.completion.seen = None;
        let was = s.completion.open;
        s.completion.close();
        return was;
    };
    let t = &s.query.tabs[&tab];
    let (a, b) = t.edit.range();
    let now = Seen {
        tab,
        hash: text_hash(&t.edit.text),
        len: t.edit.text.len(),
        caret: t.edit.focus,
    };
    let focused = t.edit.focused && a == b;
    let frag = fragment(&t.edit.text, now.caret);
    let prev = s.completion.seen.replace(now);
    let same_tab = prev.is_some_and(|p| p.tab == tab);
    let edited = same_tab && prev.is_some_and(|p| p.hash != now.hash);
    let moved = !same_tab || prev.is_some_and(|p| p.caret != now.caret);
    if edited {
        ensure_base(s, tab);
    }
    let c = &s.completion;
    if c.open {
        let left = c.tab != Some(tab)
            || !focused
            || frag.as_ref().is_none_or(|f| f.range.start != c.anchor);
        if left {
            s.completion.close();
            return true;
        }
        let target = target_of(s, tab).0;
        if edited || moved || s.completion.requested_sig != Some(sig_of(s, target.as_ref())) {
            request(s, tab);
        }
        return false;
    }
    let typed = edited && prev.is_some_and(|p| now.len > p.len && now.caret > p.caret);
    if !typed || !focused || !auto(s) || s.completion.suppress == Some(now.hash) {
        return false;
    }
    let text = &s.query.tabs[&tab].edit.text;
    let after_dot = after_name_dot(&text[..now.caret]);
    let word = frag
        .as_ref()
        .is_some_and(|f| !f.backtick && f.text.chars().count() >= 2 && f.range.start < now.caret);
    if frag.is_some() && (after_dot || word || frag.as_ref().is_some_and(|f| f.backtick)) {
        open(s, tab, false);
        return true;
    }
    false
}

/// `name.` or `` `quoted`. `` ends `before`: a qualifier, not a number's decimal point.
fn after_name_dot(before: &str) -> bool {
    let Some(head) = before.strip_suffix('.') else {
        return false;
    };
    if head.ends_with('`') || head.ends_with('"') {
        return true;
    }
    let word: String = head
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    word.chars().last().is_some_and(|c| !c.is_ascii_digit())
}

/// The editor's key hook (called first from WB-025's `editor::key`): true when completion took
/// the key.
pub fn on_editor_key(s: &mut AppState, tab: TabId, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if crate::action::find(TRIGGER.id)
        .and_then(Action::chord)
        .is_some_and(|c| c.matches(ev, tx))
    {
        open(s, tab, true);
        return true;
    }
    if !s.completion.enabled || !s.completion.open_on(tab) {
        return false;
    }
    let m = ev.mods;
    let plain = !m.cmd && !m.ctrl && !m.alt && !m.shift;
    let n = s.completion.items.len();
    let ctrl_letter =
        |c: &str| m.ctrl && !m.cmd && matches!(&ev.key, Key::Text(t) if t.eq_ignore_ascii_case(c));
    let c = &mut s.completion;
    match &ev.key {
        Key::Down if plain => {
            c.active = step(c.active, n, true);
            true
        }
        _ if ctrl_letter("n") => {
            c.active = step(c.active, n, true);
            true
        }
        Key::Up if plain => {
            c.active = step(c.active, n, false);
            true
        }
        _ if ctrl_letter("p") => {
            c.active = step(c.active, n, false);
            true
        }
        Key::Enter if plain => match c.active {
            Some(i) => {
                accept(s, tab, i);
                true
            }
            None => {
                c.close();
                false
            }
        },
        Key::Tab if plain && n > 0 => {
            let i = c.active.unwrap_or(0);
            accept(s, tab, i);
            true
        }
        Key::Escape => {
            c.close();
            true
        }
        Key::Left | Key::Right | Key::Tab => {
            c.close();
            false
        }
        _ => false,
    }
}

/// The next (or previous) row, wrapping; from none, the first (or last).
fn step(active: Option<usize>, n: usize, down: bool) -> Option<usize> {
    if n == 0 {
        return None;
    }
    Some(match (active, down) {
        (None, true) => 0,
        (None, false) => n - 1,
        (Some(i), true) => (i + 1) % n,
        (Some(i), false) => (i + n - 1) % n,
    })
}

/// Accepts item `i` on `tab`: replaces the fragment and the rest of its word in one undo step
/// and puts the caret where the item says.
pub fn accept(s: &mut AppState, tab: TabId, i: usize) {
    let Some(item) = s.completion.items.get(i).cloned() else {
        return;
    };
    let e = &mut s.query.tab_mut(tab).edit;
    let r = accept_range(&e.text, e.focus);
    e.undo_group(|e| {
        e.set_selection(r.start, r.end);
        e.insert(&item.insert);
    });
    e.set_caret(r.start + item.caret_offset);
    e.break_history_group();
    e.focused = true;
    let hash = text_hash(&e.text);
    s.completion.close();
    // A database's `db.` goes on to its tables; anything else stays closed until more typing.
    s.completion.suppress = (!item.insert.ends_with('.')).then_some(hash);
    crate::features::query::run::shift_ranges(s, tab);
    s.shell.generation += 1;
}
