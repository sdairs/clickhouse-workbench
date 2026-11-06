# WB-041 — Terminal core: PTY, VT backend, cell-grid renderer

| Part | Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- | --- |
| WB-041-A — terminal core crate | M4 | wb-term | M | WB-001 | WB-016, WB-041-B, WB-043, WB-051 |
| WB-041-B — terminal view | M4 | wb-app | M | WB-003, WB-041-A | WB-042, WB-051, WB-052 |

## Summary

A real terminal: a PTY, a VT emulator behind a `VtBackend` trait (implemented with `alacritty_terminal`), and a
monospace cell-grid view drawn with Rune text runs. Built in two parts, one branch each, matching the README rows:
**WB-041-A** is the `wb-term` crate (no UI, wave 1; WB-016 drives its `Pty`); **WB-041-B** is the `terminal`
feature's grid view in `wb-app` (wave 4). WB-042 adds the dock tabs around it.

## Why

Agent supervisors run Claude Code, ClickCode and Codex — full-screen TUIs with alt screen, mouse, truecolor and
synchronized output — next to the inventory ([00-vision.md](../design/00-vision.md) item 9). Rune has no terminal
widget (D-01 risks), and D-05 picks `alacritty_terminal` behind a trait so WB-043 can swap in libghostty-vt.

## User stories

- As an agent supervisor, I run `claude` in the dock and it looks and behaves as it does in Ghostty or iTerm.
- As a builder, I `cat` a 50 MB log by mistake and the window keeps responding; Ctrl-C stops it at once.
- As anyone, I select text with the mouse, copy it with ⌘C, paste with ⌘V, and scroll back 10 000 lines.

## Behaviour

**Process and threads.** `Pty::spawn` opens a PTY with `portable-pty` (`native_pty_system()`, `openpty(PtySize)`,
`slave.spawn_command(CommandBuilder)`), then starts a *reader thread* (blocking `try_clone_reader()` reads into a
64 KiB buffer) and a *writer thread* (drains a channel into `take_writer()`, so a child that stops reading
never blocks the UI). The reader locks the backend, feeds at most 64 KiB per lock hold, unlocks, and wakes the UI
only if no wake is already pending (`AtomicBool` swap, then the Rune `Waker` from `AppSpec::setup`). The UI's
`poll` takes the lock once per frame while the terminal is visible, copies only damaged rows into its
`GridSnapshot`, drains events, and returns `true` only if something changed. Hidden terminals keep parsing but
never wake the UI.

**Emulation (alacritty impl).** `Term<EventProxy>` fed by `vte::ansi::Processor`; damage from `term.damage()`
(`TermDamage::Full` / `Partial` of `LineDamageBounds`) then `term.reset_damage()`. Supported and tested: alt
screen (1049/47/1047), DECSTBM scroll regions, insert/delete line and char, DEC special graphics, wide chars
and combining marks, 16/256/truecolor SGR, all underline styles (rendered as straight underline in v1), OSC 0/2
title, OSC 7 cwd, OSC 8 hyperlinks, OSC 52 (store only; reads refused, `Osc52::OnlyCopy`), BEL, DEC mode 2026
synchronized output (honour the processor's sync timeout: the reader flushes a stalled sync after its timeout —
check the `Processor` sync API at the pinned version), focus reporting (1004), kitty keyboard flags push/pop.

**Environment.** `TERM=xterm-256color`, `COLORTERM=truecolor`, `TERM_PROGRAM=ClickHouseWorkbench`,
`TERM_PROGRAM_VERSION=<app version>`; `LANG=en_US.UTF-8` when the inherited env has no UTF-8 locale (GUI apps
launched from Finder have none). Remove `CLICKHOUSECTL_ACTOR` from the inherited env (WB-045 sets it per session).

**Input encoding** (`wb_term::input`, pure functions of the key and `Modes`):
- Legacy xterm: printable text as UTF-8; Ctrl+letter → C0 (`Key::Text("c")` + `mods.ctrl` → `0x03`); Option as
  Meta (setting, default on) → `ESC` + the key's base character from `tx.key_base()`; arrows/Home/End honour
  DECCKM (`ESC O A` vs `ESC [ A`); modifiers as `CSI 1;<m> X`; F1–F12; keypad application mode.
- Kitty keyboard protocol when the app pushed flags (disambiguate, report events, alternates, all keys):
  `CSI <code>[:alt];<mods>[:event] u`.
- Mouse: modes 1000/1002/1003 with SGR (1006) encoding, X10 fallback for columns < 223; wheel → buttons 64/65;
  in alt screen with mode 1007 and no reporting, wheel → arrow keys; Shift bypasses reporting for selection.
- Paste: bracketed (`ESC[200~ … ESC[201~`) when mode 2004 is set, with any embedded `ESC[201~` removed; newline
  normalised to `\r`; pastes over 1 MiB are written in 64 KiB chunks by the writer thread.
- IME: the cursor element carries `.ime_cursor()` while focused; `Ime::Commit` text is written to the PTY;
  `Ime::Preedit` is drawn over the cursor and never sent.

**Selection and copy.** Drag selects cells (`Drag::clicks` 2 = word using `semantic_escape_chars`, 3 = line);
⌥-drag selects a block; Shift-click extends. The selection is in buffer coordinates, survives scrolling, and is
cleared when the selected lines are overwritten. ⌘C copies with `tx.copy(text)` (trailing spaces trimmed,
wrapped lines joined); ⌘V reads with `tx.read_clipboard` and pastes. ⌘A selects the whole buffer.

**Scrollback and resize.** Default 10 000 lines, setting up to 100 000 (≈ 24 B/cell: 200 cols × 10 000 ≈ 48 MB, so
the setting shows the estimate). Wheel and trackpad scroll the viewport by whole lines (fractional deltas
accumulate); new output does not move a scrolled-up viewport; typing snaps to the bottom. Resize recomputes
cols × rows from the element's laid-out size and cell metrics, reflows (alacritty reflows wrapped lines), and
calls `MasterPty::resize` at most every 50 ms during a live window drag plus once at the final size.

**Child exit.** `Event::ChildExit` / `wait()` marks the session exited with its code; the grid stays readable.

### Rendering in Rune (recommendation)

Draw only the viewport (≤ `rows` rows, never the scrollback) as one element per row, each row wrapped in
`rune::memo(row_key, (row.version, theme_epoch, metrics))`, so a frame with two damaged rows builds two rows.
A row is: background runs as absolutely positioned `el()` rects (only runs whose bg differs from the default),
then text *segments* as `rich(text, spans)` with `Span::color`, `.bold()`, `.italic()`, `.underline(color)`,
placed with `.absolute(col * cell_w, 0)` in the mono slot (Inconsolata, D-16; `Family::SystemMono` would make
snapshots machine-dependent), line height = cell height = 17 pt at 13 pt, the most at which Inconsolata's
box-drawing glyphs (−0.4…1.0 em) still join vertically. A new segment starts
at any wide char, at any char outside a known single-advance set (ASCII, Latin-1, U+2500–U+259F), and after it,
so a fallback glyph with a different advance can't drift the rest of the row. Strikethrough is the text's own
`.strike()`; the cursor is a rect. The cursor is one element bound to a `Live<[f32; 4]>` rect (`.live_rect`) so moves don't rebuild rows;
blink is `.looping(LoopSpec::opacity(..))`, off under Reduce Motion. Selection and search highlights are translucent rects
in one memoized layer over the rows (keeping one memo per row), rebuilt only when they change. Cell metrics come
from a hidden 100-`M` probe text the grid lays out (`Cx::layout_size`), keyed on `rune::text::font_epoch()`:
`rune::text::measure` runs on its own text system, whose mono slot is not the window's in headless runs. Rune's shaped-layout cache keys on text and spans, so a row that scrolls up a line re-hits the cache;
only new rows shape.

Rejected: `Pixels` (CPU rasterising our own glyphs and uploading ~26 MB per full 200×60 frame at 2×); Rune
selectable text (terminal selection must span scrollback and blocks). Escape hatch if the budget below is missed:
a `Compositor` effect slot (`El::effect(mark)`, `rune::run_with`) drawing an instanced glyph atlas — this needs our
own glyph rasteriser and an app-wide compositor, so it is a follow-up issue, not this one.

## Data and commands

No chctl commands. Public surface of `wb-term`:

```rust
pub struct TermSize { pub cols: u16, pub rows: u16, pub cell_w_px: u16, pub cell_h_px: u16 }
pub struct SpawnSpec { pub program: PathBuf, pub args: Vec<String>, pub cwd: PathBuf,
                       pub env: Vec<(String, String)>, pub env_remove: Vec<String> }
pub struct Pty { /* master, child, writer tx, reader join handle */ }
impl Pty {
    pub fn spawn(spec: SpawnSpec, size: TermSize, sink: Arc<dyn OutputSink>) -> io::Result<Pty>;
    pub fn write(&self, bytes: Vec<u8>);                       // to the writer thread, never blocks
    pub fn resize(&self, size: TermSize) -> io::Result<()>;
    pub fn pid(&self) -> Option<u32>;
    pub fn foreground_process_group(&self) -> Option<i32>;      // portable-pty process_group_leader (check)
    pub fn try_wait(&self) -> Option<ExitStatus>;
    pub fn hangup(&self);                                       // SIGHUP to the group, SIGKILL after 2 s
}
pub trait OutputSink: Send + Sync { fn bytes(&self, data: &[u8]); fn exited(&self, status: ExitStatus); }

pub trait VtBackend: Send {
    fn feed(&mut self, bytes: &[u8]);
    fn resize(&mut self, size: TermSize);
    fn snapshot(&mut self, into: &mut GridSnapshot) -> Damage;  // copies damaged viewport rows, clears damage
    fn modes(&self) -> Modes;
    fn scroll_viewport(&mut self, lines: i32);                  // + up into history; 0 = bottom via scroll_to_bottom
    fn scroll_to_bottom(&mut self);
    fn text(&self, range: &Selection) -> String;
    fn find(&self, q: &SearchQuery, limit: usize) -> Vec<Match>;   // used by WB-042
    fn drain_events(&mut self, out: &mut Vec<TermEvent>);
    // Defaulted (as landed in WB-041-A): the backend holds the selection so it rotates with
    // scrolling and is dropped when its cells are overwritten; GridSnapshot::selection reports it.
    fn set_selection(&mut self, sel: Option<Selection>) {}
    fn selection_text(&self) -> Option<String> { None }
    fn sync_deadline(&self) -> Option<Instant> { None }   // mode 2026: the session's ticker
    fn flush_sync(&mut self) {}                           // flushes a stalled update here
    fn clear_scrollback(&mut self) {}
}
pub fn alacritty(size: TermSize, cfg: BackendConfig) -> Box<dyn VtBackend>;

pub struct GridSnapshot { pub size: TermSize, pub rows: Vec<RowSnapshot>, pub cursor: Cursor, pub modes: Modes,
                          pub display_offset: usize, pub history_len: usize, pub links: Vec<Arc<str>>,
                          pub default_fg: Rgb, pub default_bg: Rgb, pub selection: Option<SelRange>,
                          pub seq: u64 }
pub struct RowSnapshot { pub version: u64, pub cells: Vec<Cell>, pub wrapped: bool,
                         pub combining: Vec<(u16, SmallString)> }
#[derive(Clone, Copy, PartialEq)]
pub struct Cell { pub ch: char, pub fg: Rgb, pub bg: Rgb, pub attrs: Attrs, pub width: u8 /* 0 spacer, 1, 2 */,
                  pub link: u16 /* index+1 into links, 0 none */ }
bitflags! { pub struct Attrs: u16 { BOLD, DIM, ITALIC, UNDERLINE, DOUBLE_UNDERLINE, CURLY_UNDERLINE,
                                    STRIKE, HIDDEN, BLINK } }       // INVERSE is already applied to fg/bg
pub enum Damage { None, Rows(Vec<u16>), Full }
pub struct Cursor { pub col: u16, pub row: u16, pub shape: CursorShape, pub visible: bool, pub blinking: bool }
pub struct Modes { pub alt_screen: bool, pub app_cursor: bool, pub app_keypad: bool, pub bracketed_paste: bool,
                   pub mouse: MouseMode, pub sgr_mouse: bool, pub focus_events: bool, pub alternate_scroll: bool,
                   pub kitty_flags: u8 }
pub enum TermEvent { PtyWrite(Vec<u8>), Title(String), ResetTitle, Cwd(PathBuf), Bell,
                     ClipboardStore(String), Notification { title: String, body: String } /* OSC 9/777 */ }
pub struct Selection { pub kind: SelKind /* Cells|Words|Lines|Block */, pub anchor: BufPoint, pub head: BufPoint }
pub struct BufPoint { pub line: i64 /* negative = scrollback */, pub col: u16 }
pub mod input { pub fn key(k: &KeyInput, m: &Modes) -> Option<Vec<u8>>; pub fn mouse(e: &MouseInput, m: &Modes)
                -> Option<Vec<u8>>; pub fn paste(text: &str, m: &Modes) -> Vec<u8>; }
pub struct Replay;  // feeds a recorded byte file into a backend: headless scenes and fixture tests
// As landed in WB-041-A: the reader thread's sink for a terminal view.
pub struct TermSession;  // Mutex<Box<dyn VtBackend>> + wake-once flag; poll(), with_backend(),
                         // set_visible(); answers PtyWrite (DSR, DA, OSC 10/11) itself
pub fn spawn_session(spec, size, backend, waker: impl Fn()) -> io::Result<(Pty, Arc<TermSession>)>;
pub mod input { pub fn focus(focused: bool, m: &Modes) -> Option<Vec<u8>>; }  // mode 1004
```

`KeyInput { key, base: Option<char>, mods, kind: Press|Repeat|Release, option_as_meta }`: the Option-as-Meta
setting travels with the key. Kitty flag 16 (associated text) is not encoded. alacritty_terminal 0.26 ignores
modes 47/1047 and OSC 7/9/777, so `backend/osc.rs` scans for them beside the parser (47/1047 are applied as
1049's buffer swap at the exact byte); it tracks no SGR 5 blink (`Attrs::BLINK` stays clear) and reads SGR 21
as "bold off", not double underline.

`KeyInput` is a Rune-free struct (logical text, named key, physical code, mods, base char), so `wb-term` doesn't
depend on Rune; `wb-app` converts `KeyEvent`/`PhysicalInput` into it. `WB_TERM_RECORD=<path>` makes the reader
thread also append raw PTY output to a file, for capturing fixtures.

## UI

Element keys: `terminal/view` (focusable, `on_key`, `on_physical_input`, `on_drag`, `on_wheel`,
`on_pointer_move_local`, `on_secondary_press_local`), `terminal/row/<n>`, `terminal/cursor`,
`terminal/selection`, `terminal/preedit`. Keys Rune's routing would otherwise take — Tab, Shift-Tab, Escape,
Return, arrows, Page Up/Down, Home/End — are claimed in `on_physical_input` while the view is focused; text and
Ctrl/Option chords come through `on_key`. Shortcuts are scoped by focus ([02-ux.md](../design/02-ux.md#navigation-and-keys)):
a focused terminal receives every key except the chords the app reserves (⌘K, ⌘T, ⌘W, ⌘1…⌘9, ⇧⌘B, ⌥⌘I, ⌃\`),
which go on to the app; ⌘C, ⌘V and ⌘A are the terminal's (below). Context menu (`Menu` at the pointer): Copy,
Paste, Select All, Clear (⌘K's usual terminal meaning), Clear Scrollback. Scenes (from `Replay` fixtures):
`terminal-shell-prompt`, `terminal-colors` (16/256/truecolor and attributes), `terminal-tui-altscreen`,
`terminal-wide-chars`, `terminal-selection`, `terminal-exited`.

## Acceptance criteria

**WB-041-A** (`wb-term` crate):
- [ ] ≥ 25 recorded VT fixtures under `workbench/fixtures/vt/<name>.bin`, each with a `<name>.grid.txt` (rows as
      text) and `<name>.style.json` (style runs, cursor, modes) snapshot; a fixture test replays each and diffs
      the snapshot. Cover every sequence family in Behaviour plus a real Claude Code startup and a `vim` session
      recorded with `WB_TERM_RECORD` (secrets and home paths scrubbed). Check: unit tests.
- [ ] Resize of a wrapped-line fixture from 80 to 40 to 120 cols reflows to the expected snapshots. Check: unit test.
- [ ] `input::key` table test: ≥ 60 cases across legacy, DECCKM, modifiers, Option-as-Meta and kitty flags 1/3/15,
      compared to xterm and kitty reference outputs. `input::mouse` and `input::paste` likewise (incl. `ESC[201~`
      stripping). Check: unit tests.
- [ ] Throughput: feeding 50 MB of mixed plain/SGR text to the alacritty backend runs at ≥ 100 MB/s in release on
      Apple silicon, printed by `cargo bench -p wb-term --bench feed`. Check: bench output in the Log.
- [ ] A real `Pty` running `/bin/sh -c 'printf …; exit 3'` delivers output and exit status 3; a child that never
      reads stdin does not block `Pty::write`. Check: unit tests (unix).
**WB-041-B** (`wb-app` terminal view):
- [ ] Every scene renders and matches the fixture's grid text in `--tree`; `--snap` reviewed.
- [ ] `rune::Runtime` tests: typed text, Ctrl-C (`0x03`), Tab and Escape (not stolen by focus or modals), ⌥B with
      Option-as-Meta, arrows in DECCKM, paste in bracketed mode, drag-select + ⌘C copy text, wheel scrolls history;
      with the terminal focused ⌘K still opens the palette and writes nothing to the PTY.
- [ ] Damage: after a one-character echo, the next commit rebuilds exactly one row memo. Check: `rune::Runtime`
      test counting row builds.
- [ ] Flood: `cat` of a 50 MB file in a 200×60 terminal finishes in ≤ 3 s, no UI commit exceeds 8 ms p95 / 16 ms
      p99 (`RUNE_COMMIT_BUDGET_MS=8` log), and Ctrl-C stops output within 200 ms. Check: the `flood` test in
      `features/terminal/tests.rs` (`#[ignore]`, run by WB-052; wb-app is a bin crate, so in-process Runtime tests
      live in `src/`) plus a live check noted in the Log.

## Out of scope

Tabs, profiles, links, find, close confirmation (WB-042); agent launch and status (WB-045); libghostty (WB-043);
Kitty graphics and sixel; ligatures; procedural box drawing (follow-up if gaps between box rows look bad);
shell integration scripts injected into user shells.

## Files

- WB-041-A: `workbench/crates/wb-term/` — `src/lib.rs`, `pty.rs`, `session.rs` (reader/writer threads), `snapshot.rs`,
  `backend/mod.rs`, `backend/alacritty.rs` (+ `alacritty_tests.rs`), `backend/osc.rs`, `input/{mod,keys,mouse,paste,tests}.rs`,
  `selection.rs`, `replay.rs`, `benches/feed.rs`, `tests/fixtures.rs`, `tests/pty.rs`, `examples/record.rs` (fixture capture).
- WB-041-A: `workbench/fixtures/vt/` — new files only (`generate.py` writes the hand-authored ones).
- WB-041-B: `workbench/crates/wb-app/src/features/terminal/` — `mod.rs`, `grid_view.rs`, `metrics.rs`, `input.rs`,
  `scenes.rs`, `tests.rs`; `workbench/crates/wb-app/tests/terminal_tree.rs`.
- Registration points: `features/mod.rs` (one line), `scenes.rs` (scene lines), and the `App::on_ime` hook through
  WB-003's Feature API (if WB-003 has no IME hook, add one line there and say so in the Log).

## Notes

- Prior art: Zed's `crates/terminal` (alacritty_terminal, its own key mapping in `mappings/keys.rs`, mouse in
  `mappings/mouse.rs`). Zed uses alacritty's own `tty` + `EventLoop`; we use portable-pty per the crate table so
  WB-043 can share the PTY layer. alacritty_terminal does no key encoding; libghostty-vt does (WB-043 compares).
- Pin the newest `alacritty_terminal` and `portable-pty` with `cargo add` (in `workbench/`); re-check names above.
- Check Rune for: whether a focused non-field element receives `Key::Text` with `mods.ctrl` for Ctrl-letters on
  macOS (the AppKit control bindings are field-only per `KeyEvent::control_binding`), and the headless frame-step
  API used by the `flood` test (`Runtime::frame`).
- The commit budget is an estimate from research 31 (~0.3 µs/byte of shaping): a full new 200×60 frame shapes
  ~12 k chars ≈ 3–4 ms. If floods exceed it, sample the snapshot at 60 Hz while output is continuous.

## Log


- 2026-11-06 — WB-041-A merged. Landed: `wb-term` — `Pty` on portable-pty (non-blocking writer, throttled resize,
  hangup), `TermSession`/`spawn_session` (64 KiB chunks, one wake per frame, device replies, mode-2026 sync flush),
  the alacritty_terminal 0.26 `VtBackend` with damage-only snapshots, selection, find, reflow, input encoders (keys,
  kitty flags 1/3/15, mouse, paste, focus), replay and a recorder. 40 VT fixtures (two recorded: Claude Code startup with
  a scratch HOME, vim). Throughput: `feed/mixed 50.0 MB at 200x60: median 182 MB/s (min 172, max 183)` on arm64 (bar
  100). Additive drift: `VtBackend` gained default selection/sync/clear methods, `GridSnapshot.selection`, an OSC/alt-
  screen scanner for alacritty gaps (SGR 5 blink untracked, kitty flag 16 not encoded). Left: WB-041-B (view).

- 2026-11-06 — WB-041-B merged. Landed: the `terminal` feature — one "Terminal" dock item with a `TermView` (fixture
  replay or a live login shell), D-15 rendering (one `rune::memo` per row on the row version, background rects only
  where they differ, text split at non-simple characters, cursor bound to a `Live` rect, a memoized selection layer),
  selection modes, mouse reporting, wheel/history/alt-screen arrows, bracketed paste, ⌘C/⌘V/⌘A, context menu, IME,
  focus reports; ⌘ chords and ⌃\` pass to the app. Damage test: an echo rebuilds 1 row, a cursor move 0. Flood: 50 MB at
  200×60 in 1.59 s, p95 5.75 ms, p99 10.85 ms, max 21.9 ms; Ctrl-C stops output in 5 ms. Doc fixes: grid font is
  the mono slot (Inconsolata) on a 17 pt line so box drawing joins (18 pt leaves seams; U+23BF still falls back); cell
  metrics come from a laid-out probe. `main.rs` gained `.on_ime(...)` (no IME hook in the Feature API). Left (FU-03): a
  live session polls every 16 ms until it uses `Services::waker()`.
