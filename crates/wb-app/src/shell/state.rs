//! The shell's state: panes, dock, tabs and selection, its change counter, and the snapshot
//! WB-007 saves and restores.

use rune_kit::shell::PaneState;
use serde::{Deserialize, Serialize};

use crate::feature::{Selection, tab_spec};
use crate::state::AppState;

/// The sidebar's default width and range (points).
pub const SIDEBAR: (f32, f32, f32) = (260.0, 180.0, 480.0);
/// The right-edge detail overlay's default width and range (points).
pub const INSPECTOR: (f32, f32, f32) = (320.0, 240.0, 560.0);
/// The dock's default height, and its least (points). Its most is 70 % of the window.
pub const DOCK_HEIGHT: f32 = 240.0;
pub const DOCK_MIN: f32 = 120.0;
pub const DOCK_MAX_FRACTION: f32 = 0.7;

/// A main-pane tab's id: unique for the app's run, never reused. Not stable across restarts
/// (restore hands out fresh ones).
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, serde::Serialize, serde::Deserialize,
)]
pub struct TabId(pub u64);

impl TabId {
    /// The element-key part: the number.
    pub fn key(self) -> String {
        self.0.to_string()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tab {
    pub id: TabId,
    pub kind: &'static str,
}

/// The main pane's tabs in strip order, the active one and the most-recently-used order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tabs {
    tabs: Vec<Tab>,
    active: Option<TabId>,
    /// Least recent first; the active tab is last.
    mru: Vec<TabId>,
    next_id: u64,
}

impl Tabs {
    /// Opens a tab of `kind` at the end of the strip and activates it. A singleton kind that is
    /// already open is re-activated instead.
    pub fn open(&mut self, kind: &'static str) -> TabId {
        let singleton = tab_spec(kind).is_some_and(|t| t.singleton);
        self.open_as(kind, singleton)
    }

    /// [`Tabs::open`] with the singleton rule given rather than looked up.
    pub fn open_as(&mut self, kind: &'static str, singleton: bool) -> TabId {
        if singleton && let Some(t) = self.tabs.iter().find(|t| t.kind == kind) {
            let id = t.id;
            self.activate(id);
            return id;
        }
        let id = self.alloc();
        self.tabs.push(Tab { id, kind });
        self.activate(id);
        id
    }

    fn alloc(&mut self) -> TabId {
        self.next_id += 1;
        TabId(self.next_id)
    }

    /// Makes `id` active (and most recent). Unknown ids are ignored.
    pub fn activate(&mut self, id: TabId) {
        if !self.contains(id) {
            return;
        }
        self.active = Some(id);
        self.mru.retain(|&m| m != id);
        self.mru.push(id);
    }

    /// Removes `id`. Closing the active tab activates the most recently used one left.
    /// Returns the active tab afterwards.
    pub fn close(&mut self, id: TabId) -> Option<TabId> {
        let Some(i) = self.index_of(id) else {
            return self.active;
        };
        self.tabs.remove(i);
        self.mru.retain(|&m| m != id);
        if self.active == Some(id) {
            self.active = self.mru.last().copied();
        }
        self.active
    }

    /// Moves the tab at strip index `from` to `to` (clamped).
    pub fn move_tab(&mut self, from: usize, to: usize) {
        if from >= self.tabs.len() {
            return;
        }
        let t = self.tabs.remove(from);
        let to = to.min(self.tabs.len());
        self.tabs.insert(to, t);
    }

    pub fn active(&self) -> Option<TabId> {
        self.active
    }

    pub fn iter(&self) -> impl Iterator<Item = &Tab> {
        self.tabs.iter()
    }

    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    #[allow(dead_code, reason = "for features; the tests use it")]
    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    pub fn contains(&self, id: TabId) -> bool {
        self.index_of(id).is_some()
    }

    pub fn get(&self, id: TabId) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }

    /// The tab at strip index `i`.
    pub fn nth(&self, i: usize) -> Option<TabId> {
        self.tabs.get(i).map(|t| t.id)
    }

    pub fn last(&self) -> Option<TabId> {
        self.tabs.last().map(|t| t.id)
    }

    pub fn index_of(&self, id: TabId) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    /// The tab `step` places from the active one along the strip, wrapping (⌃Tab, ⌃⇧Tab).
    pub fn step(&self, step: isize) -> Option<TabId> {
        let n = self.tabs.len() as isize;
        if n == 0 {
            return None;
        }
        let at = self.active.and_then(|a| self.index_of(a)).unwrap_or(0) as isize;
        self.nth((at + step).rem_euclid(n) as usize)
    }

    /// Appends a tab with a fresh id without activating it (restore).
    #[allow(
        dead_code,
        reason = "the persistence API: WB-007 wires it, the tests cover it"
    )]
    fn push(&mut self, kind: &'static str) -> TabId {
        let id = self.alloc();
        self.tabs.push(Tab { id, kind });
        id
    }
}

/// The bottom dock: whether it is open, its height (tab row included) and the active item.
#[derive(Clone, Debug, PartialEq)]
pub struct DockState {
    pub open: bool,
    pub height: f32,
    pub active: Option<String>,
}

impl Default for DockState {
    fn default() -> Self {
        DockState {
            open: false,
            height: DOCK_HEIGHT,
            active: None,
        }
    }
}

impl DockState {
    /// Sets the height, clamped to [`DOCK_MIN`] and `max` (70 % of the window).
    pub fn set_height(&mut self, height: f32, max: f32) {
        if height.is_finite() {
            self.height = height.round().clamp(DOCK_MIN, max.max(DOCK_MIN));
        }
    }
}

/// A close waiting on the person (`shell/close-confirm`).
#[derive(Clone, Debug, PartialEq)]
pub struct CloseConfirm {
    pub tab: TabId,
    pub message: String,
}

/// The shell's whole state, `AppState::shell`.
#[derive(Clone, Debug, PartialEq)]
pub struct ShellState {
    pub sidebar: PaneState,
    pub inspector: PaneState,
    pub dock: DockState,
    pub tabs: Tabs,
    pub selection: Selection,
    /// Moves whenever panes, dock, tabs or tab order change; WB-007 saves when it moves.
    pub generation: u64,
    pub confirm: Option<CloseConfirm>,
    /// The tab being dragged along the strip and how far (points), while it moves.
    pub tab_drag: Option<(TabId, f32)>,
    seen: Option<Fingerprint>,
    seen_selection: Selection,
}

/// What `generation` follows.
#[derive(Clone, Debug, PartialEq)]
struct Fingerprint {
    panes: [(u32, bool); 2],
    dock: (bool, u32, Option<String>),
    tabs: Vec<TabId>,
    active: Option<TabId>,
}

fn pane(spec: (f32, f32, f32)) -> PaneState {
    PaneState::new(spec.0).range(spec.1, spec.2)
}

impl Default for ShellState {
    fn default() -> Self {
        ShellState {
            sidebar: pane(SIDEBAR),
            // UX v2: the detail panel is closed by default so the workspace gets 100 % width.
            inspector: pane(INSPECTOR).collapsed(),
            dock: DockState::default(),
            tabs: Tabs::default(),
            selection: Selection::None,
            generation: 0,
            confirm: None,
            tab_drag: None,
            seen: None,
            seen_selection: Selection::None,
        }
    }
}

impl ShellState {
    /// UX v2: selecting a new item opens the right-edge detail overlay on demand; closing the
    /// overlay keeps it closed until a different item is selected or the user reopens it.
    pub fn sync_selection(&mut self) -> bool {
        if self.selection == self.seen_selection {
            return false;
        }
        let has_item = self.selection != Selection::None;
        let on_own_page = match (
            &self.selection,
            self.tabs.active().and_then(|id| self.tabs.get(id)),
        ) {
            (Selection::Item { feature, .. }, Some(tab)) => {
                (*feature == "cloud_services" || *feature == "cloud_postgres")
                    && tab.kind == "service"
            }
            _ => false,
        };
        self.seen_selection = self.selection.clone();
        if has_item && !on_own_page && !self.inspector.is_open() {
            self.inspector.set_open(true);
            return true;
        }
        false
    }
    fn fingerprint(&self) -> Fingerprint {
        let p = |p: &PaneState| (p.width().to_bits(), p.is_open());
        Fingerprint {
            panes: [p(&self.sidebar), p(&self.inspector)],
            dock: (
                self.dock.open,
                self.dock.height.to_bits(),
                self.dock.active.clone(),
            ),
            tabs: self.tabs.iter().map(|t| t.id).collect(),
            active: self.tabs.active(),
        }
    }

    /// Moves `generation` if panes, dock or tabs changed since the last call. The shell calls
    /// it after its own handlers and in every `poll`, which also catches the pane grips that
    /// `SplitView` drives. The first call only records.
    pub fn sync(&mut self) -> bool {
        let now = self.fingerprint();
        let changed = self.seen.as_ref().is_some_and(|seen| *seen != now);
        if changed {
            self.generation += 1;
        }
        self.seen = Some(now);
        changed
    }

    /// The panes, dock and every tab whose feature saves it.
    #[allow(
        dead_code,
        reason = "the persistence API: WB-007 wires it, the tests cover it"
    )]
    pub fn snapshot(s: &AppState) -> ShellSnapshot {
        let sh = &s.shell;
        let mut tabs = Vec::new();
        let mut active = None;
        for t in sh.tabs.iter() {
            let Some(state) = tab_spec(t.kind).and_then(|spec| (spec.save)(s, t.id)) else {
                continue;
            };
            if sh.tabs.active() == Some(t.id) {
                active = Some(tabs.len());
            }
            tabs.push(TabSnap {
                kind: t.kind.to_owned(),
                state,
            });
        }
        let snap = |p: &PaneState| PaneSnap {
            width: p.width(),
            open: p.is_open(),
        };
        ShellSnapshot {
            sidebar: snap(&sh.sidebar),
            inspector: snap(&sh.inspector),
            dock: DockSnap {
                height: sh.dock.height,
                open: sh.dock.open,
                active: sh.dock.active.clone(),
            },
            tabs,
            active,
        }
    }

    /// Replaces panes, dock and tabs with `snap`'s: widths clamp into range, tabs of unknown
    /// kinds or whose feature's `restore` returns false are dropped, and each tab gets a fresh
    /// id. Restoring is not a change: `generation` stays.
    #[allow(
        dead_code,
        reason = "the persistence API: WB-007 wires it, the tests cover it"
    )]
    pub fn restore(s: &mut AppState, snap: ShellSnapshot) {
        let rebuild = |spec, p: PaneSnap| {
            let pane = pane(spec).with_width(p.width);
            if p.open { pane } else { pane.collapsed() }
        };
        s.shell.sidebar = rebuild(SIDEBAR, snap.sidebar);
        s.shell.inspector = rebuild(INSPECTOR, snap.inspector);
        let mut dock = DockState {
            open: snap.dock.open,
            active: snap.dock.active,
            ..DockState::default()
        };
        dock.set_height(snap.dock.height, f32::MAX);
        s.shell.dock = dock;
        s.shell.confirm = None;
        // Keep counting ids from where this run is, so a restored tab never reuses one.
        let mut tabs = Tabs {
            next_id: s.shell.tabs.next_id,
            ..Tabs::default()
        };
        let mut active = None;
        for (i, t) in snap.tabs.iter().enumerate() {
            let Some(spec) = tab_spec(&t.kind) else {
                continue;
            };
            let id = tabs.push(spec.kind);
            if !(spec.restore)(s, id, &t.state) {
                tabs.tabs.pop();
                continue;
            }
            tabs.mru.push(id);
            if snap.active == Some(i) {
                active = Some(id);
            }
        }
        match active.or_else(|| tabs.last()) {
            Some(id) => tabs.activate(id),
            None => tabs.active = None,
        }
        s.shell.tabs = tabs;
        s.shell.seen_selection = s.shell.selection.clone();
        s.shell.seen = Some(s.shell.fingerprint());
    }
}

/// The shell as WB-007 stores it (opaque to WB-007).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[allow(
    dead_code,
    reason = "the persistence API: WB-007 wires it, the tests cover it"
)]
pub struct ShellSnapshot {
    pub sidebar: PaneSnap,
    pub inspector: PaneSnap,
    pub dock: DockSnap,
    pub tabs: Vec<TabSnap>,
    /// Index into `tabs`.
    pub active: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[allow(
    dead_code,
    reason = "the persistence API: WB-007 wires it, the tests cover it"
)]
pub struct PaneSnap {
    pub width: f32,
    pub open: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[allow(
    dead_code,
    reason = "the persistence API: WB-007 wires it, the tests cover it"
)]
pub struct DockSnap {
    pub height: f32,
    pub open: bool,
    pub active: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[allow(
    dead_code,
    reason = "the persistence API: WB-007 wires it, the tests cover it"
)]
pub struct TabSnap {
    pub kind: String,
    pub state: serde_json::Value,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::demo;

    fn ids(t: &Tabs) -> Vec<u64> {
        t.iter().map(|t| t.id.0).collect()
    }

    #[test]
    fn open_appends_and_activates() {
        let mut t = Tabs::default();
        let a = t.open("demo");
        let b = t.open("demo");
        assert_ne!(a, b);
        assert_eq!(ids(&t), [a.0, b.0]);
        assert_eq!(t.active(), Some(b));
    }

    #[test]
    fn a_singleton_kind_reactivates_instead_of_opening_twice() {
        let mut t = Tabs::default();
        let fleet = t.open_as("fleet", true);
        let other = t.open("demo");
        assert_eq!(t.active(), Some(other));
        assert_eq!(t.open_as("fleet", true), fleet);
        assert_eq!((t.len(), t.active()), (2, Some(fleet)));
        // Not a singleton: a second one opens.
        assert_ne!(t.open_as("demo", false), other);
        assert_eq!(t.len(), 3);
    }

    #[test]
    fn closing_the_active_tab_activates_the_most_recent_one() {
        let mut t = Tabs::default();
        let [a, b, c] = [t.open("demo"), t.open("demo"), t.open("demo")];
        t.activate(a);
        t.activate(c);
        // MRU: b, a, c. Closing c goes back to a, not to its neighbour b.
        assert_eq!(t.close(c), Some(a));
        assert_eq!(t.close(a), Some(b));
        // Closing an inactive tab keeps the active one.
        let d = t.open("demo");
        assert_eq!(t.close(b), Some(d));
        assert_eq!(t.close(d), None);
        assert!(t.is_empty());
    }

    #[test]
    fn move_reorders_and_index_shortcuts_follow_the_strip() {
        let mut t = Tabs::default();
        let [a, b, c] = [t.open("demo"), t.open("demo"), t.open("demo")];
        t.move_tab(0, 2);
        assert_eq!(ids(&t), [b.0, c.0, a.0]);
        t.move_tab(2, 0);
        assert_eq!(ids(&t), [a.0, b.0, c.0]);
        t.move_tab(1, 99);
        assert_eq!(ids(&t), [a.0, c.0, b.0]);
        // ⌘9 is the last tab, whatever the count.
        assert_eq!(t.last(), Some(b));
        assert_eq!(t.nth(0), Some(a));
        assert_eq!(t.nth(7), None);
        t.activate(a);
        assert_eq!((t.step(1), t.step(-1)), (Some(c), Some(b)));
    }

    #[test]
    fn generation_moves_only_on_shell_changes() {
        let mut sh = ShellState::default();
        assert!(!sh.sync(), "the first sync only records");
        assert!(!sh.sync());
        sh.sidebar.toggle();
        assert!(sh.sync());
        sh.selection = Selection::Item {
            feature: "demo",
            id: "x".into(),
        };
        assert!(!sh.sync(), "selection isn't saved");
        sh.tabs.open("demo");
        sh.dock.set_height(300.0, 560.0);
        assert!(sh.sync());
        assert_eq!(sh.generation, 2);
    }

    #[test]
    fn snapshot_round_trips_through_json() {
        let mut s = AppState::default();
        s.demo.on = true;
        demo::open(&mut s, "Fleet", false, None);
        let dirty = demo::open(&mut s, "orders.sql", true, None);
        demo::open(&mut s, "events", false, None);
        s.shell.tabs.activate(dirty);
        s.shell.sidebar.set_width(320.0);
        s.shell.inspector.set_open(false);
        s.shell.dock = DockState {
            open: true,
            height: 333.0,
            active: Some("demo".into()),
        };
        let snap = ShellState::snapshot(&s);
        let json = serde_json::to_string(&snap).unwrap_or_else(|e| panic!("encode: {e}"));
        let back: ShellSnapshot =
            serde_json::from_str(&json).unwrap_or_else(|e| panic!("decode: {e}"));
        assert_eq!(back, snap);

        let mut fresh = AppState::default();
        fresh.demo.on = true;
        ShellState::restore(&mut fresh, back);
        let sh = &fresh.shell;
        assert_eq!((sh.sidebar.width(), sh.sidebar.is_open()), (320.0, true));
        assert!(!sh.inspector.is_open());
        assert_eq!(sh.dock, s.shell.dock);
        let titles: Vec<String> = sh
            .tabs
            .iter()
            .map(|t| demo::title_of(&fresh, t.id))
            .collect();
        assert_eq!(titles, ["Fleet", "orders.sql", "events"]);
        let active = sh.tabs.active().unwrap_or_else(|| panic!("no active tab"));
        assert_eq!(demo::title_of(&fresh, active), "orders.sql");
        assert!(fresh.demo.tabs[&active].dirty);
        assert_eq!(ShellState::snapshot(&fresh), snap);
    }

    #[test]
    fn restore_drops_unknown_kinds_and_clamps_widths() {
        let mut s = AppState::default();
        let snap = ShellSnapshot {
            sidebar: PaneSnap {
                width: 9000.0,
                open: true,
            },
            inspector: PaneSnap {
                width: 10.0,
                open: true,
            },
            dock: DockSnap {
                height: 5.0,
                open: true,
                active: None,
            },
            tabs: vec![
                TabSnap {
                    kind: "no-such-kind".into(),
                    state: serde_json::Value::Null,
                },
                TabSnap {
                    kind: "demo".into(),
                    state: serde_json::json!({ "title": "kept" }),
                },
                TabSnap {
                    kind: "demo".into(),
                    state: serde_json::json!("not an object"),
                },
            ],
            active: Some(0),
        };
        ShellState::restore(&mut s, snap);
        assert_eq!(s.shell.sidebar.width(), SIDEBAR.2);
        assert_eq!(s.shell.inspector.width(), INSPECTOR.1);
        assert_eq!(s.shell.dock.height, DOCK_MIN);
        assert_eq!(
            s.shell.tabs.len(),
            1,
            "unknown kind and failed restore dropped"
        );
        let only = s.shell.tabs.nth(0);
        assert_eq!(
            s.shell.tabs.active(),
            only,
            "the active tab was dropped: last wins"
        );
        assert_eq!(s.shell.generation, 0);
        assert!(!s.shell.sync(), "restore isn't a change");
    }
}
