//! `palette`: the ⌘K command palette (WB-009, 02-ux "Navigation and keys"). It searches the
//! registered actions (`actions::ACTIONS`) and every [`PaletteProvider`] (`actions::PROVIDERS`):
//! open tabs, targets, and later tables (WB-029) and recent queries (WB-028).
//!
//! Query syntax: empty shows recent picks then every enabled action by section; a leading `>`
//! narrows to actions, `@` targets, `#` tables, `:` open tabs, `?` recent queries. Rows rank by
//! [`fuzzy::score`], then recency, provider order and title, capped at [`MAX_RESULTS`].
//!
//! Element keys: `palette/field` (the toolbar's search field), `palette/root`, `palette/input`,
//! `palette/list`, `palette/item/<provider>/<id>`, `palette/pending`, `palette/empty`.

pub mod fuzzy;
pub mod providers;
mod view;

use std::collections::BTreeMap;
use std::time::Duration;

use rune::{Key, KeyEvent, Latest, TextEdit, Tx};

use crate::action::Action;
use crate::feature::{AppTime, Feature, ToolbarSlot, ToolbarSpec};
use crate::state::AppState;

pub static FEATURE: Feature = Feature {
    id: "palette",
    toolbar: &[ToolbarSpec {
        slot: ToolbarSlot::Center,
        order: 0,
        build: view::field,
    }],
    overlays: Some(view::overlay),
    poll: Some(poll),
    ..Feature::NONE
};

/// `palette.open`, ⌘K.
pub static OPEN: Action = Action {
    id: "palette.open",
    title: "Command palette",
    section: "General",
    keywords: &["search", "find", "actions", "commands"],
    shortcut: Some("cmd+k"),
    run: |s, _| open(s),
    ..Action::BASE
};

/// Results shown at most.
pub const MAX_RESULTS: usize = 50;
/// Recent picks kept (and shown first for an empty query).
pub const MAX_RECENT: usize = 8;
/// How long an async provider waits for typing to pause.
pub const DEBOUNCE: Duration = Duration::from_millis(60);

/// One result row.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PaletteItem {
    /// Unique within its provider; never contains `/` (it is part of an element key).
    pub id: String,
    pub title: String,
    /// A target's location, a table's database, an action's section.
    pub subtitle: Option<String>,
    /// The clickhousectl command it would run, shown muted and mono.
    pub command: Option<String>,
    pub shortcut: Option<&'static str>,
    /// Shown greyed with this reason; it can't be chosen.
    pub disabled: Option<&'static str>,
    /// From [`fuzzy::score`]; higher first.
    pub score: i32,
    /// The [`PaletteProvider::id`] it came from.
    pub provider: &'static str,
    /// A status dot before the title (targets).
    pub status: Option<crate::theme::StatusHue>,
}

/// A source of rows. Registered in `actions::PROVIDERS`, one line each.
pub struct PaletteProvider {
    pub id: &'static str,
    /// The query prefix that narrows the palette to it.
    pub prefix: Option<char>,
    pub title: &'static str,
    pub query: ProviderQuery,
    pub choose: fn(&mut AppState, &str, &mut Tx),
}

pub enum ProviderQuery {
    /// Runs in the keystroke's handler: under 1 ms for 1 000 items.
    Sync(fn(&AppState, &str) -> Vec<PaletteItem>),
    /// Builds a `Send` job from state on the UI thread; it runs on a `rune::Latest` worker
    /// after [`DEBOUNCE`], and only the newest query's answer lands. `None`: nothing to ask.
    #[allow(
        dead_code,
        reason = "WB-028 and WB-029 register the first async providers"
    )]
    Async(fn(&AppState, &str) -> Option<AsyncJob>),
}

/// An async provider's work.
pub type AsyncJob = Box<dyn FnOnce() -> Vec<PaletteItem> + Send>;

/// `AppState::palette`.
pub struct PaletteState {
    pub open: bool,
    pub edit: TextEdit,
    /// Index into `results` of the highlighted row (never a disabled one).
    pub active: Option<usize>,
    pub results: Vec<PaletteItem>,
    /// One `Latest` per async provider asked for the current query.
    pub pending: BTreeMap<&'static str, Latest<Vec<PaletteItem>>>,
    /// Recent picks, newest first, as `<provider>:<id>`. Saved in `workspace.json`
    /// (`palette_mru`) by `persist`, and restored at start.
    pub mru: Vec<String>,
    /// The providers it asks: `actions::PROVIDERS` (tests swap in their own).
    pub providers: &'static [&'static PaletteProvider],
    /// Rows the sync providers gave for the current query.
    sync_items: Vec<PaletteItem>,
    /// Rows each async provider gave for the current query.
    async_items: BTreeMap<&'static str, Vec<PaletteItem>>,
}

impl Default for PaletteState {
    fn default() -> Self {
        PaletteState {
            open: false,
            edit: TextEdit::default(),
            active: None,
            results: Vec::new(),
            pending: BTreeMap::new(),
            mru: Vec::new(),
            providers: crate::actions::PROVIDERS,
            sync_items: Vec::new(),
            async_items: BTreeMap::new(),
        }
    }
}

impl PaletteState {
    /// Whether any async provider is still working on the current query.
    pub fn is_pending(&self) -> bool {
        self.pending.values().any(Latest::is_pending)
    }
}

/// Opens the palette with an empty query, focused.
pub fn open(s: &mut AppState) {
    let p = &mut s.palette;
    p.open = true;
    p.edit = TextEdit::default();
    p.edit.focused = true;
    refresh(s);
}

/// Closes it; Rune gives focus back to whatever had it before.
pub fn close(s: &mut AppState) {
    let p = &mut s.palette;
    p.open = false;
    p.edit = TextEdit::default();
    p.active = None;
    p.results.clear();
    p.sync_items.clear();
    p.async_items.clear();
    for l in p.pending.values() {
        l.cancel();
    }
    p.pending.clear();
}

/// Opens it with `query` typed: scenes and tests.
pub fn open_with(s: &mut AppState, query: &str) {
    open(s);
    s.palette.edit = TextEdit::new(query);
    s.palette.edit.focused = true;
    refresh(s);
}

/// The query's provider prefix (when it names one) and the rest, trimmed.
fn split_prefix<'q>(s: &AppState, q: &'q str) -> (Option<char>, &'q str) {
    let q = q.trim_start();
    if let Some(c) = q.chars().next()
        && s.palette.providers.iter().any(|p| p.prefix == Some(c))
    {
        return (Some(c), q[c.len_utf8()..].trim());
    }
    (None, q.trim())
}

/// Re-asks the providers for the current query: sync ones now, async ones on their workers.
pub fn refresh(s: &mut AppState) {
    let text = s.palette.edit.text.clone();
    let (prefix, query) = split_prefix(s, &text);
    let mut sync_items = Vec::new();
    let mut asked = Vec::new();
    for p in s.palette.providers {
        if prefix.is_some_and(|c| p.prefix != Some(c)) {
            continue;
        }
        match p.query {
            ProviderQuery::Sync(f) => sync_items.extend(f(s, query)),
            ProviderQuery::Async(f) => {
                if let Some(job) = f(s, query) {
                    asked.push((p.id, job));
                }
            }
        }
    }
    let waker = s.services.waker();
    let ps = &mut s.palette;
    ps.sync_items = sync_items;
    ps.async_items.clear();
    // Providers not asked this time drop their in-flight work; the rest supersede it.
    ps.pending.retain(|id, l| {
        let keep = asked.iter().any(|(a, _)| a == id);
        if !keep {
            l.cancel();
        }
        keep
    });
    for (id, job) in asked {
        ps.pending
            .entry(id)
            .or_insert_with(|| {
                let l = Latest::default().debounce(DEBOUNCE);
                if let Some(w) = waker.clone() {
                    l.set_waker(w);
                }
                l
            })
            .request((), move |()| job());
    }
    rank(s, prefix.is_none() && query.is_empty());
}

/// Orders sync and async rows into `results` and keeps `active` on an enabled row.
fn rank(s: &mut AppState, empty: bool) {
    let ps = &mut s.palette;
    let order = |id: &str| {
        ps.providers
            .iter()
            .position(|p| p.id == id)
            .unwrap_or(usize::MAX)
    };
    let recency = |it: &PaletteItem| {
        let key = format!("{}:{}", it.provider, it.id);
        ps.mru.iter().position(|m| *m == key)
    };
    let mut all: Vec<PaletteItem> = ps
        .sync_items
        .iter()
        .chain(ps.async_items.values().flatten())
        .cloned()
        .collect();
    let results = if empty {
        // Recent picks, then every enabled action by section.
        let mut recent: Vec<(usize, PaletteItem)> = all
            .iter()
            .filter_map(|it| recency(it).map(|r| (r, it.clone())))
            .filter(|(r, it)| *r < MAX_RECENT && it.disabled.is_none())
            .collect();
        recent.sort_by_key(|(r, _)| *r);
        let mut rest: Vec<PaletteItem> = all
            .into_iter()
            .filter(|it| {
                it.provider == providers::ACTIONS.id
                    && it.disabled.is_none()
                    && recency(it).is_none_or(|r| r >= MAX_RECENT)
            })
            .collect();
        rest.sort_by(|a, b| (&a.subtitle, &a.title).cmp(&(&b.subtitle, &b.title)));
        recent.into_iter().map(|(_, it)| it).chain(rest).collect()
    } else {
        all.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| {
                    let (ra, rb) = (recency(a), recency(b));
                    ra.unwrap_or(usize::MAX).cmp(&rb.unwrap_or(usize::MAX))
                })
                .then_with(|| order(a.provider).cmp(&order(b.provider)))
                .then_with(|| a.title.cmp(&b.title))
        });
        all.truncate(MAX_RESULTS);
        all
    };
    let first = results.iter().position(|it| it.disabled.is_none());
    // Keep the highlighted row when it's still there, else the first enabled one.
    let prev = ps
        .active
        .and_then(|i| ps.results.get(i))
        .map(|it| (it.provider, it.id.clone()));
    ps.active = prev
        .and_then(|(p, id)| {
            results
                .iter()
                .position(|it| it.provider == p && it.id == id && it.disabled.is_none())
        })
        .or(first);
    ps.results = results;
}

/// After every edit of the query.
fn edited(s: &mut AppState, _: &mut Tx) {
    s.palette.active = None;
    refresh(s);
}

/// Moves the highlight by `by` enabled rows, wrapping.
fn step(s: &mut AppState, by: isize, tx: &mut Tx) {
    let ps = &mut s.palette;
    let enabled: Vec<usize> = (0..ps.results.len())
        .filter(|&i| ps.results[i].disabled.is_none())
        .collect();
    if enabled.is_empty() {
        return;
    }
    let at = ps
        .active
        .and_then(|a| enabled.iter().position(|&i| i == a))
        .map_or(if by > 0 { -1 } else { 0 }, |p| p as isize);
    let next = enabled[(at + by).rem_euclid(enabled.len() as isize) as usize];
    ps.active = Some(next);
    tx.scroll_into_view(view::item_key(&ps.results[next]));
}

/// Chooses the highlighted row: runs it, records it as recent and, unless `keep_open`
/// (⌘Return), closes the palette first.
pub fn choose_active(s: &mut AppState, keep_open: bool, tx: &mut Tx) {
    let Some(item) = s
        .palette
        .active
        .and_then(|i| s.palette.results.get(i))
        .cloned()
    else {
        return;
    };
    choose(s, &item, keep_open, tx);
}

fn choose(s: &mut AppState, item: &PaletteItem, keep_open: bool, tx: &mut Tx) {
    if item.disabled.is_some() {
        return;
    }
    let Some(provider) = s.palette.providers.iter().find(|p| p.id == item.provider) else {
        return;
    };
    let key = format!("{}:{}", item.provider, item.id);
    let mru = &mut s.palette.mru;
    mru.retain(|m| *m != key);
    mru.insert(0, key);
    mru.truncate(MAX_RECENT);
    if !keep_open {
        close(s);
    }
    (provider.choose)(s, &item.id, tx);
    if keep_open && s.palette.open {
        refresh(s);
    }
    s.shell.sync();
}

/// The query field's keys: Up/Down and Ctrl-N/P move, Return chooses, ⌘Return chooses and
/// stays open, Escape and ⌘K close.
fn field_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.palette.edit.preedit().is_some() {
        return false;
    }
    let m = ev.mods;
    let control = m.ctrl && !m.shift && !m.alt;
    match &ev.key {
        Key::Escape => {
            if !tx.key_repeat() {
                close(s);
            }
            true
        }
        Key::Enter if !m.shift && !m.alt => {
            if !tx.key_repeat() {
                choose_active(s, m.cmd, tx);
            }
            true
        }
        Key::Down if !m.cmd => {
            step(s, 1, tx);
            true
        }
        Key::Up if !m.cmd => {
            step(s, -1, tx);
            true
        }
        Key::Text(c) if control && (c == "n" || c == "p") => {
            step(s, if c == "n" { 1 } else { -1 }, tx);
            true
        }
        Key::Command(c @ ('n' | 'p')) if control => {
            step(s, if *c == 'n' { 1 } else { -1 }, tx);
            true
        }
        _ if OPEN.chord().is_some_and(|c| c.matches(ev, tx)) => {
            close(s);
            true
        }
        _ => false,
    }
}

/// The root `on_key` while the palette is open: it's modal, so no other shortcut runs. ⌘K
/// closes it and ⌘W is consumed so the window stays.
pub fn on_key_open(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if OPEN.chord().is_some_and(|c| c.matches(ev, tx)) {
        close(s);
        return true;
    }
    ev.is_command('w') && !ev.mods.shift && !ev.mods.alt
}

/// Lands async answers. True only when one landed (WB-052).
fn poll(s: &mut AppState, _: AppTime, tx: &mut Tx) -> bool {
    let ps = &mut s.palette;
    if ps.pending.is_empty() {
        return false;
    }
    let mut landed = false;
    for (id, l) in &ps.pending {
        if let Some(items) = l.take() {
            ps.async_items.insert(id, items);
            landed = true;
        }
    }
    let still = ps.is_pending();
    if landed {
        let text = ps.edit.text.clone();
        let (prefix, query) = split_prefix(s, &text);
        rank(s, prefix.is_none() && query.is_empty());
    }
    // Each `Latest` carries the app's waker (`Services::waker`), so an answer runs `poll` by
    // itself and an idle frame asks for nothing. Without one (a runtime built without `setup`),
    // poll again while work is out.
    if still && s.services.waker().is_none() {
        tx.wake_after(Duration::from_millis(16));
    }
    landed
}

#[cfg(test)]
mod tests;
