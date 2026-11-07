# WB-003 — App shell: sidebar, toolbar, tabs, inspector, dock

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M0 | wb-app | M | WB-002 | WB-008, WB-009, WB-010, WB-012, WB-016, WB-025, WB-035, WB-041-B, WB-050 |

## Summary

Build the window frame from [02-ux.md](../design/02-ux.md#window) with `rune_kit::shell::SplitView`
(sidebar, toolbar, main, inspector) plus an app-built bottom dock and main tab strip. Define the **`Feature`
registration API** every later feature plugs into: tab kinds, dock tabs, sidebar sections, inspector content,
toolbar items, overlays, `poll` and keys. Expose pane and tab snapshots for persistence (WB-007).

## Why

Every screen lives in this frame, and every feature agent needs one fixed way to register without editing the
shell ([06-swarm-playbook.md](../design/06-swarm-playbook.md#ownership-rules)).

## User stories

- As any user, I resize and collapse the sidebar, inspector and dock, and they come back the same after restart.
- As a build agent, I add a feature with one `mod` line and one `FEATURES` line.

## Behaviour

- **Layout**: `col` of `SplitView::new(main).sidebar(..).inspector(..).toolbar(..).titlebar_inset(cx.titlebar_inset())`
  (grown) over the dock (full window width, as in the wireframe). Panes: sidebar
  `PaneState::new(260.0).range(180.0, 480.0)`, inspector `PaneState::new(300.0).range(240.0, 560.0)`, both
  moved by one `PaneMotion`; `.reduced_motion(cx.is_reduced_motion())`.
- **Sidebar**: `rune_kit::Sidebar` with the sections every feature's `SidebarSpec` returns, ordered by `order`
  (Local 100, Cloud 200, Remote 300, Agents 400). No sections → an empty state "Nothing here yet" keyed
  `shell/sidebar/empty`.
- **Toolbar**: `Toolbar` with leading, centre and trailing slots filled from `ToolbarSpec`s by `order`. The shell
  itself adds trailing: the inspector toggle (`shell/inspector-toggle`). No theme toggle: the app is
  dark-only (D-16). Centre is reserved for the palette field (WB-009).
- **Main tabs** (app-built; rune-kit has no tab strip): a horizontally scrolling row (`.scroll_x()`) of tabs keyed
  `shell/tab/<id>`, each with title, dirty dot, optional env badge (`theme::tag_badge`), busy spinner, and a close
  button `shell/tab/<id>/close` shown on hover and on the active tab. Click activates; middle-click closes;
  drag reorders (`rune_kit::shell::Reorder` if it fits, else own drag). No tabs → `shell/main/empty`
  holding the home view (WB-023's Fleet; it was "Open something from the sidebar or press ⌘K" until then).
- **Tab model**: tabs are `(TabId, kind)`; the tab's content state belongs to the feature that owns the kind,
  keyed by `TabId`. Singleton kinds (Fleet, Activity, Settings) re-activate instead of opening twice. Closing a
  tab asks its `TabSpec::close`; `CloseVerdict::Confirm(msg)` shows a `rune_kit::Dialog` (`shell/close-confirm`).
  Closing the active tab activates the previous MRU tab.
- **Inspector**: shows the first `Some` from features' `inspector` fns for the current `Selection`, rendered as
  title, body, then a "Commands" section listing `commands` in mono, each with a copy button
  (`shell/inspector/command/<i>`, uses `Tx::copy`). Nothing selected → `shell/inspector/empty`.
- **Dock**: a tab row (`shell/dock/tab/<id>`) from `DockSpec`s in `FEATURES` order, the active item's view below,
  and a 6 pt grip on its top edge (`shell/dock/grip`, `Cursor::ResizeRow`, `.on_drag`) clamped to
  120 pt … 70 % of the window height; double-click resets to 240 pt. Collapse/expand on `k.motion` springs; closed,
  only the tab row shows (its body is 0 pt) and pressing a dock tab opens it. With no dock items the dock still shows its row with "No dock items".
- **Keys** (shell `on_key`, before features): ⇧⌘B sidebar (`shell::is_sidebar_toggle`), ⌥⌘I inspector,
  ⌃\` dock, ⌘1…⌘8 tab by index, ⌘9 last tab, ⌃Tab / ⌃⇧Tab next/previous, ⌘W closes the active tab and
  consumes the key (so `standard_menus` doesn't close the window); with no tabs ⌘W is not consumed.
  Then each feature's `on_key` in `FEATURES` order. WB-009 later re-expresses these as palette actions.
- **Persistence hooks**: `ShellState::snapshot` and `restore` (below). `ShellState::generation` increments on
  any change to panes, dock, tabs or tab order; WB-007 saves when it moves. `restore` drops tabs whose kind is
  unknown or whose `restore` returns false, and clamps pane sizes into range.
- `poll`: the root `poll` calls each feature's `poll` and ORs the results; it must return false when nothing
  changed (WB-052).

## Data and commands

```rust
// wb-app/src/feature.rs — the registration API
pub struct ViewCtx<'a> { pub th: &'a crate::theme::Theme, pub layer: &'a mut Vec<rune::El> }
pub type AppTime = f64; // seconds since start, from poll (virtual when headless); same as wb_core::AppTime

pub struct Feature {
    pub id: &'static str,                 // also the element-key prefix: "<id>/..."
    pub tabs: &'static [TabSpec],
    pub dock: Option<DockSpec>,
    pub sidebar: Option<SidebarSpec>,
    pub toolbar: &'static [ToolbarSpec],
    pub inspector: Option<fn(&AppState, &Selection, &mut ViewCtx) -> Option<Inspector>>,
    pub overlays: Option<fn(&AppState, &mut rune::Cx<AppState>, &mut ViewCtx)>,
    pub poll: Option<fn(&mut AppState, AppTime, &mut rune::Tx) -> bool>,
    pub on_key: Option<fn(&mut AppState, &rune::KeyEvent, &mut rune::Tx) -> bool>,
}
impl Feature { pub const NONE: Feature; } // every literal ends with `..Feature::NONE`

pub struct TabSpec {
    pub kind: &'static str, pub singleton: bool,
    pub title: fn(&AppState, TabId) -> TabTitle,
    pub view: fn(&AppState, TabId, &mut rune::Cx<AppState>, &mut ViewCtx) -> rune::El,
    pub save: fn(&AppState, TabId) -> Option<serde_json::Value>,
    pub restore: fn(&mut AppState, TabId, &serde_json::Value) -> bool,
    pub close: fn(&mut AppState, TabId) -> CloseVerdict,
}
pub struct TabTitle { pub text: String, pub dirty: bool, pub tag: Option<(TagHue, String)>, pub busy: bool }
pub enum CloseVerdict { Close, Confirm(String) }
pub struct DockSpec {
    pub items: fn(&AppState) -> Vec<DockItem>,   // dynamic: one per terminal session, etc.
    pub view: fn(&AppState, &str, &mut rune::Cx<AppState>, &mut ViewCtx) -> rune::El,
}
pub struct DockItem { pub id: String, pub title: String, pub badge: Option<String> }
pub struct SidebarSpec { pub order: u16, pub sections: fn(&AppState, &mut ViewCtx) -> Vec<rune_kit::SidebarSection> }
pub enum ToolbarSlot { Leading, Center, Trailing }
pub struct ToolbarSpec { pub slot: ToolbarSlot, pub order: u16, pub build: fn(&AppState, &mut ViewCtx) -> Option<rune::El> }
pub enum Selection { None, Item { feature: &'static str, id: String } }
pub struct Inspector { pub title: String, pub body: rune::El, pub commands: Vec<String> }

// wb-app/src/shell/state.rs
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, serde::Serialize, serde::Deserialize)]
pub struct TabId(pub u64);
pub struct Tab { pub id: TabId, pub kind: &'static str }
pub struct Tabs { /* tabs, active, mru, next_id */ }
impl Tabs {
    pub fn open(&mut self, kind: &'static str) -> TabId;          // singleton-aware via FEATURES
    pub fn activate(&mut self, id: TabId); pub fn close(&mut self, id: TabId) -> Option<TabId>;
    pub fn move_tab(&mut self, from: usize, to: usize); pub fn active(&self) -> Option<TabId>;
    pub fn iter(&self) -> impl Iterator<Item = &Tab>;
}
pub struct DockState { pub open: bool, pub height: f32, pub active: Option<String> }
pub struct ShellState { pub sidebar: PaneState, pub inspector: PaneState, pub dock: DockState,
                        pub tabs: Tabs, pub selection: Selection, pub generation: u64 }
#[derive(serde::Serialize, serde::Deserialize)]
pub struct ShellSnapshot { pub sidebar: PaneSnap, pub inspector: PaneSnap, pub dock: DockSnap,
                           pub tabs: Vec<TabSnap>, pub active: Option<usize> }
pub struct PaneSnap { pub width: f32, pub open: bool }
pub struct DockSnap { pub height: f32, pub open: bool, pub active: Option<String> }
pub struct TabSnap { pub kind: String, pub state: serde_json::Value }
impl ShellState { pub fn snapshot(s: &AppState) -> ShellSnapshot; pub fn restore(s: &mut AppState, snap: ShellSnapshot); }
```

`features/mod.rs` holds `mod <name>;` lines and `pub static FEATURES: &[&Feature] = &[&<name>::FEATURE, ...];`,
one per line, sorted. `AppState` gains `pub shell: ShellState`.

## UI

Element keys: `shell/sidebar`, `shell/toolbar/{leading,center,trailing}` (rune-kit keys the band itself `toolbar`
inside `SplitView`'s `shell` root, so the shell keys its slots), `shell/tabs`, `shell/tab/<id>`, `shell/tab/<id>/close`,
`shell/main`, `shell/main/empty`, `shell/inspector`, `shell/inspector/empty`, `shell/inspector/command/<i>`,
`shell/dock`, `shell/dock/grip`, `shell/dock/tab/<id>`, `shell/inspector-toggle`.
A `demo` feature (`features/demo/`, tab kind `demo`, dock item `demo`, a sidebar section with three rows)
exists only for scenes and tests. Scenes: `shell-empty`, `shell-tabs` (three demo tabs, second active, one dirty),
`shell-collapsed` (sidebar and inspector closed), `shell-dock` (dock open at 320 pt), `shell-inspector`
(a selected demo row with two commands).

## Acceptance criteria

- [ ] Unit tests on `Tabs`: open, singleton re-activation, close activates MRU, move, ⌘9 → last.
- [ ] Unit test: `snapshot` → JSON → `restore` round-trips panes, dock and demo tabs; an unknown kind is dropped;
      a width outside the range is clamped.
- [ ] `rune::Runtime` test: ⇧⌘B, ⌥⌘I and ⌃\` toggle the three panes (`presented` width/height reaches 0 and
      back); `generation` increments each time.
- [ ] `rune::Runtime` test: dragging `shell/dock/grip` up 100 pt grows the dock by 100 pt; below 120 pt clamps.
- [ ] `rune::Runtime` test: ⌘W with a dirty demo tab opens `shell/close-confirm`; with no tabs it is not consumed.
- [ ] `--tree` assertion on `shell-tabs`: three `shell/tab/*` keys, the second with a selected state.
- [ ] `--snap` reviewed: the five scenes match the wireframe's proportions.
- [ ] A feature with `..Feature::NONE` and no fields compiles and changes nothing (unit test).

## Out of scope

Palette (WB-009), command log and jobs tabs (WB-008, WB-010), terminal (WB-041/042), active-target picker
(WB-012/WB-017 add it as a `ToolbarSpec`), saving to disk (WB-007), window frame memory (WB-050).

## Files

`wb-app/src/feature.rs`, `wb-app/src/shell/{mod,state,tabs,dock,inspector,toolbar,keys}.rs`,
`wb-app/src/features/demo/`, scene files under `wb-app/src/scenes/shell*.rs`.
Registration points: `features/mod.rs` (`FEATURES` static and `demo`), `scenes.rs` (+5), `state.rs` (+2: `shell`
and `demo`). Also wired: `main.rs` (`mod feature; mod shell;`, `poll` and `on_key` in `AppSpec`), `view.rs` (the
placeholder replaced by the shell) and `serde`/`serde_json` in `wb-app/Cargo.toml`.

## Notes

- `PaneState` is width-only and not serde; snapshots store `width()` and `is_open()` and rebuild with
  `PaneState::new(..).range(..).with_width(w)` plus `.collapsed()`.
- If the full-width dock looks wrong against `SplitView`'s `frame_inset` panels, try the dock inside `main`
  and record the choice in [02-ux.md](../design/02-ux.md) via the orchestrator.
- Dock and tab-strip motion must keep row keys stable so Rune moves rather than replaces them.
- Rune's `Runtime::find` and script `key` targets treat a key containing `/` as a path suffix (`path` is the
  ancestors' keys joined by `/`), while `presented` compares the literal key. The `<feature>/…` keys still
  resolve, but a dynamic segment must never contain `/` itself: use `TargetId::key()` (WB-006 encodes `/`) or ids.

## Log


- 2026-11-06 — merged. Landed: the app shell (sidebar, toolbar, app-built tab strip and dock, inspector) on WB-002's
  theme, the `Feature` API with `..Feature::NONE` literals and the registration points, shell keys, scenes and Runtime
  tests. Verifier round 1 caught that a second ⌘W while the close-confirm was open fell through to Rune's window close
  and lost the dirty tab; fixed (⌘W is consumed while the dialog is open) with a regression test. Left: features
  register themselves from wave 3 on.
