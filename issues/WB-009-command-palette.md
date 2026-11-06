# WB-009 — Command palette (⌘K) and action registry

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M0 | wb-app | M | WB-003 | — |

## Summary

Add the action registry (id, title, shortcut, optional chctl command preview, enabled predicate, run) and the ⌘K
palette that searches actions and result providers — targets, open tabs, tables, recent queries — with fuzzy
ranking. Shortcuts for every action dispatch through the same registry, so the palette always shows the truth.

## Why

[02-ux.md](../design/02-ux.md#navigation-and-keys): "Every action in the palette shows its shortcut and, where
there is one, its clickhousectl command." One registry gives keyboard users and agents' humans one place to find
everything, and it teaches the CLI (principle 2).

## User stories

- As a builder, ⌘K, "sta def", Return starts my `default` server, and the row showed the command first.
- As an operator, ⌘K, "prod-eu" opens the service; disabled actions say why.

## Behaviour

- **Actions** are `static Action`s defined by the feature that owns them and registered with one line each in
  `actions.rs` (`pub static ACTIONS: &[&Action]`, sorted by id). Ids are `<feature>.<verb>[-<object>]`, e.g.
  `shell.toggle-sidebar`, `commandlog.copy-script`. A unit test enforces unique ids, parseable shortcuts and no
  two actions sharing a chord (an action that only applies in one tab kind checks that in `enabled`).
- **Shortcuts**: strings `"cmd+k"`, `"shift+cmd+b"`, `"ctrl+`"`, parsed once into `Chord`. Matching uses
  `KeyEvent.key` / `mods`, and `tx.physical_key()` for chords with Shift (Rune delivers the shifted character).
  Root `on_key` order: open modal (palette, dialogs) → shell/action shortcuts (enabled only) → features'
  `on_key`. This issue moves WB-003's shell keys into actions (`shell.toggle-sidebar`, `shell.toggle-inspector`,
  `shell.toggle-dock`, `shell.close-tab`, `shell.next-tab`, `shell.prev-tab`, `shell.tab-1` … `shell.tab-9`) with
  identical behaviour.
- **Palette** opens on ⌘K (`palette.open`) as a modal overlay (`.modal(true, close)`), top-centre, 640 pt wide,
  over a scrim; Escape or clicking outside closes and restores focus (Rune restores the opener). A `TextInput`
  (`palette/input`) and a result list (`palette/list`) of the palette's own rows, styled as `rune_kit::PopupList`'s.
- **Query syntax**: empty query shows recent picks (MRU, max 8) then all enabled actions by section. A prefix
  narrows providers: `>` actions only, `@` targets, `#` tables, `:` open tabs, `?` recent queries.
- **Ranking** (`palette::fuzzy::score`): case-insensitive subsequence match over `title` then `keywords`;
  +bonus for match at word starts (after space, `-`, `_`, `.`, `/`, camel humps), consecutive runs, and a prefix
  match; −penalty per skipped char and for later first-match position; no match → excluded. Ties: MRU recency,
  then provider order (actions, tabs, targets, tables, queries), then title. Results capped at 50.
- **Providers**: `static PaletteProvider`s registered in `actions.rs` (`pub static PROVIDERS: &[&PaletteProvider]`).
  Sync providers (actions, open tabs, targets from the inventory) run in the keystroke's handler: they must stay
  under 1 ms for 1 000 items. Async providers (tables from the schema cache, recent queries from history files)
  run through a `rune::Latest<Vec<PaletteItem>>` per provider with a 60 ms debounce; their rows land when ready
  (`instant_changes`, no flicker) and a spinner row `palette/pending` shows while any is pending. This issue
  ships actions, tabs and targets; tables (WB-029) and recent queries (WB-028) register their own providers.
- **Rows**: icon, title, subtitle (target location, table database), a muted mono command preview when the
  action has one, and `rune_kit::Keybind` for its shortcut. Disabled actions are shown greyed with their
  `disabled_reason` and can't be chosen. Up/Down/Ctrl-N/P move, Return chooses, ⌘Return chooses without closing
  (for repeated actions).
- **Choosing** an action runs it with `&mut AppState, &mut Tx`, closes the palette, and records MRU (in memory;
  persisted via WB-007's `workspace.json` `extra.palette_mru` when available). Choosing a provider item calls the
  provider's `choose`.

## Data and commands

No chctl directly; `command_preview` returns the string an action would run (redacted `Invocation::display`).

```rust
// wb-app/src/action.rs
pub struct Action {
    pub id: &'static str, pub title: &'static str, pub section: &'static str, pub keywords: &'static [&'static str],
    pub shortcut: Option<&'static str>,
    pub command_preview: Option<fn(&AppState) -> Option<String>>,
    pub enabled: fn(&AppState) -> Result<(), &'static str>,   // Err(reason) → shown disabled
    pub destructive: bool,                                    // run must go through WB-049's confirm on prod
    pub run: fn(&mut AppState, &mut rune::Tx),
}
impl Action {
    pub fn always(_: &AppState) -> Result<(), &'static str>;
    pub const BASE: Action; // literals end with `..Action::BASE` (empty id, no shortcut, always enabled, no-op run)
}
pub struct Chord { pub key: ChordKey, pub cmd: bool, pub shift: bool, pub alt: bool, pub ctrl: bool }
pub enum ChordKey { Char(char), Named(&'static str) }
impl Chord { pub fn parse(s: &str) -> Result<Chord, String>; pub fn matches(&self, ev: &rune::KeyEvent, tx: &rune::Tx) -> bool;
             pub fn keycaps(&self) -> Vec<String>; /* ["⇧", "⌘", "B"] for Keybind */ }
pub fn dispatch_shortcut(s: &mut AppState, ev: &rune::KeyEvent, tx: &mut rune::Tx) -> bool;

// wb-app/src/features/palette/
pub struct PaletteItem { pub id: String, pub title: String, pub subtitle: Option<String>, pub command: Option<String>,
                         pub shortcut: Option<&'static str>, pub disabled: Option<&'static str>, pub score: i32,
                         pub provider: &'static str }
pub struct PaletteProvider {
    pub id: &'static str, pub prefix: Option<char>, pub title: &'static str,
    pub query: ProviderQuery,
    pub choose: fn(&mut AppState, &str /* item id */, &mut rune::Tx),
}
pub enum ProviderQuery {
    Sync(fn(&AppState, &str) -> Vec<PaletteItem>),
    // Build a Send job from state on the UI thread; it runs on a Latest worker.
    Async(fn(&AppState, &str) -> Option<Box<dyn FnOnce() -> Vec<PaletteItem> + Send>>),
}
pub mod fuzzy { pub fn score(query: &str, text: &str) -> Option<i32>; pub fn positions(query: &str, text: &str) -> Vec<usize>; }
pub struct PaletteState { pub open: bool, pub edit: rune::TextEdit, pub active: Option<usize>,
                          pub results: Vec<PaletteItem>, pub pending: BTreeMap<&'static str, rune::Latest<Vec<PaletteItem>>>,
                          pub mru: Vec<String> }
```

## UI

```
┌──────────────────────────────────────────────── ⌘K ─┐
│ > sta def▏                                           │
│ ▸ Start server default        local · ~/acme        │
│   clickhousectl local clickhouse start default --json│
│ ▸ Stop server test (disabled: already stopped)       │
│ @ default · 25.10 · running                          │
└──────────────────────────────────────────────────────┘
```

Keys: `palette/root`, `palette/input`, `palette/list`, `palette/item/<provider>/<id>`, `palette/pending`,
`palette/empty`. Toolbar centre field `palette/field` (a button that looks like a search field and opens the
palette). Scenes: `palette-open-empty`, `palette-actions` (query "tog"), `palette-targets` (`@` on `m0-demo`),
`palette-no-results`.

## Acceptance criteria

- [ ] Unit tests for `fuzzy::score`: ordering cases ("sd" ranks "Start default" above "Settings: dock"; word-start
      beats mid-word; exact prefix wins; no subsequence → `None`), and 1 000 items scored in < 1 ms (release).
- [ ] Unit test over `ACTIONS`: unique ids, sorted, shortcuts parse, no duplicate chords.
- [ ] Unit test: `Chord::matches` for ⌘K, ⇧⌘B via physical key, ⌃\`.
- [ ] `rune::Runtime` test: ⌘K opens (`palette/input` focused), typing "tog dock" puts `shell.toggle-dock` first,
      Return toggles the dock and closes the palette; Escape closes and restores focus.
- [ ] `rune::Runtime` test: a disabled action shows its reason and Return does nothing.
- [ ] `rune::Runtime` test: an async provider's results land in a later `poll` and `palette/pending` disappears;
      a superseded request's answer never shows (`Latest` semantics).
- [ ] `--tree` assertion on `palette-targets`: rows for the three `m0-demo` services.
- [ ] `--snap` reviewed: the four scenes.
- [ ] WB-003's shell keys still pass their tests after moving into actions.

## Out of scope

Table and recent-query providers (WB-029, WB-028 register them), global (system-wide) shortcuts, user-editable
key bindings, the active-target picker ⌘P (WB-012/WB-017).

## Files

`wb-app/src/action.rs`, `wb-app/src/features/palette/{mod,view,fuzzy,providers}.rs`, scene files.
Registration points: `actions.rs` (creates `ACTIONS` and `PROVIDERS` and adds the shell actions), `features/mod.rs`
(+2), `scenes.rs` (+4), `state.rs` (+1).

## Notes

- `rune_kit::Combobox` has its own private fuzzy scorer and owns its trigger, so it doesn't fit. `PopupList`
  doesn't either at the pinned rev: it anchors into the overlay layer outside the modal (which makes it inert),
  its rows are one 28 pt line (no room for the command preview) and its row keys are `<key>-option-<id>`. The
  palette draws its own rows inside the modal panel, with `instant_changes()` so a keystroke's rows land at once.
- The sidebar action binds ⇧⌘B only; rune-kit's alternative ⌃⌘S (`is_sidebar_toggle`) is not bound.
- Shortcuts that conflict with text editing (⌘A, ⌘C) are never registered as actions.

## Log


- 2026-11-06 — merged. Landed: the action registry (`action.rs`: `Action` with `..Action::BASE`, `Chord` parsing and
  physical-key matching, `dispatch_shortcut`), `actions.rs` `ACTIONS`/`PROVIDERS`, WB-003's shell keys moved into
  `shell.*` actions, and the palette (toolbar ⌘K field, modal panel, `>` `@` `:` prefixes, MRU, fuzzy ranking capped at
  50, async providers on `rune::Latest` with a 60 ms debounce), four scenes, six Runtime tests and two `--script` runs.
  Reworked after WB-006: `@` reads `s.inventory.store`, scenes prime m0-demo through `services::prime`. Doc fix: rows
  are drawn in the modal (PopupList anchors outside it at this rev); only ⇧⌘B toggles the sidebar. Left: async poll
  uses `wake_after(16 ms)` because WB-006's waker is private (FU-02 exposes it); MRU in memory until WB-007 wiring.
