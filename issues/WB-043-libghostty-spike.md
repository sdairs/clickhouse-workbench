# WB-043 — Spike: libghostty-vt behind `VtBackend`

> **Ghostty half dropped (2026-11-07, user decision).** `alacritty_terminal` is the only backend (D-05). Only the
> backend-generic suite, compat fixtures and benches landed; do not build any libghostty part of this issue.

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M4 | wb-term | M | WB-041-A | WB-051 |

## Summary

Implement `VtBackend` over Ghostty's embeddable VT library (libghostty-vt, Zig with a C API) behind an off-by-default
`ghostty` cargo feature, run WB-041's fixtures and benches against both backends, and write a recommendation that
either keeps `alacritty_terminal` (D-05's default) or switches. Nothing user-visible ships unless the decision is
to switch.

## Why

D-05 is open: alacritty_terminal is pure Rust and mature; Ghostty's VT core is widely regarded as the most correct
and has the protocols agent TUIs are moving to (kitty keyboard, OSC 9/777 notifications, OSC 133 prompts, mode
2026), plus its own key and mouse encoders. The cost is a Zig toolchain and a pre-1.0 C API. A spike with numbers
settles it.

## User stories

- As the orchestrator, I read one page with correctness, throughput, memory and build-cost numbers for both
  backends and a clear switch / don't-switch recommendation.
- As a builder of WB-045, I learn whether OSC 9/777 and OSC 133 arrive as events I can use for session status.

## Behaviour

### What libghostty-vt is today (checked 2026-11-06; re-check at the start)

- Ghostty's README says libghostty-vt "is already available and usable today for Zig and C" on macOS, Linux,
  Windows and WebAssembly; the functionality is stable (it is the Ghostty app's core) but "the API signatures are
  still in flux". It is versioned separately with `vt-X.Y.Z` tags; before 1.0 any minor release may break the API
  (patch releases don't). C API docs: `libghostty.tip.ghostty.org` (Doxygen). Reference embedder: Ghostling.
- Build: `zig build` from a source tarball containing `LIB_VERSION`, plus a matching `-deps` tarball for offline
  builds (`--system <deps dir>`). Zig's major.minor must match `minimum_zig_version` exactly (the packaging doc's
  example: libghostty-vt 0.1.0 needs Zig 0.17.x). Outputs: `libghostty-vt.a`, `.dylib`, headers
  `ghostty/vt.h` + `ghostty/vt/`, pkg-config files. SIMD (simdutf + Highway, on by default) matters for speed.
- Rust: `libghostty-vt-sys` (raw FFI) and `libghostty-vt` (safe `Terminal`, `RenderState`, `KeyEncoder`,
  `MouseEncoder`) from `github.com/Uzaaft/libghostty-rs`, third-party, pre-1.0. The `-sys` build needs the Zig
  its pinned Ghostty commit asks for on `PATH` (or `ZIG=`), and by default *downloads Ghostty source at a commit
  pinned in its `build.rs`*; `GHOSTTY_SOURCE_DIR` and `GHOSTTY_ZIG_SYSTEM_DIR` make it offline. Static linking
  is the default. Published `-sys` versions seen: 0.1.0, 0.1.1, 0.2.2 (rust-version 1.90). Re-checked
  2026-11-07: 0.2.2 pins Ghostty `a887df42` (Zig 0.15.2), which predates the `DESKTOP_NOTIFICATION`,
  `SEMANTIC_PROMPT`, `RENDER_HOLD` and search APIs in the table below; only the unreleased libghostty-rs master
  (pinning Ghostty `0b8b9984`, Zig 0.17.0, on the `vt-1.0.0` line) has them.

### Spike steps

1. **Toolchain.** Install the Zig version the chosen libghostty-vt pins (record exact version and install method).
   Vendor nothing into the repo; record the source tarball/commit and checksum in the Log.
2. **Bindings.** Prefer the `libghostty-vt` safe crate pinned with `=`; if it lacks something the trait needs,
   call `libghostty-vt-sys` directly in `backend/ghostty.rs`. Build offline with `GHOSTTY_SOURCE_DIR` +
   `GHOSTTY_ZIG_SYSTEM_DIR` and prove it by building with the network off.
3. **Backend.** `wb_term::ghostty(size, cfg) -> Box<dyn VtBackend>` behind `--features ghostty`:

| `VtBackend` | libghostty-vt C API |
| --- | --- |
| `feed` | `ghostty_terminal_vt_write` |
| `resize` | `ghostty_terminal_resize(term, cols, rows, cell_w_px, cell_h_px)` |
| `snapshot` | `ghostty_render_state_begin_update` (under the lock) → `end_update` (after unlock); dirty rows via `ghostty_render_state_row_iterator_next_dirty`; cells via `ghostty_render_state_row_cells_get` (`_GRAPHEMES_UTF8`, `_FG_COLOR`, `_BG_COLOR`, `_STYLE`); then `ghostty_render_state_clean`. Row `_DATA_ID` gives stable row identity — record it in `RowSnapshot` as an optional field if useful to the renderer |
| `modes` | `ghostty_terminal_get(.., GHOSTTY_TERMINAL_DATA_MODE, ..)` (check how modes are keyed) |
| `scroll_viewport` / `scroll_to_bottom` | `ghostty_terminal_scroll_viewport` |
| `text` | `ghostty_terminal_select_*` / selection API + `ghostty_formatter_*` (plain text) |
| `find` | `ghostty_search_new` / `ghostty_search_*` |
| `drain_events` | callbacks set with `ghostty_terminal_set`: `OPT_WRITE_PTY`, `OPT_BELL`, `OPT_TITLE_CHANGED`, `OPT_PWD_CHANGED`, `OPT_CLIPBOARD_WRITE` (reads: `OPT_CLIPBOARD_READ` answers nothing), `OPT_DESKTOP_NOTIFICATION` (OSC 9/777), `OPT_SEMANTIC_PROMPT` (OSC 133), `OPT_RENDER_HOLD` (mode 2026), `OPT_DEVICE_ATTRIBUTES`, `OPT_XTVERSION`, `OPT_SIZE` |

   Callbacks run synchronously inside `vt_write` and must not re-enter the terminal: they push into a
   `Vec<TermEvent>` owned by the backend. Confirm the handle can be `Send` (moved to the reader thread, used under
   the session mutex); if not, keep it on the reader thread and send snapshots out.
4. **Encoders.** Run WB-041's `input::key` / `input::mouse` / `input::paste` tables through
   `ghostty_key_encoder_*`, `ghostty_mouse_encoder_*` and `ghostty_paste_*`; record every difference and say
   which side matches kitty/xterm.
5. **Correctness.** Make WB-041's fixture test generic (`fn suite(make: fn(TermSize) -> Box<dyn VtBackend>)`) and
   run it for both. Add a vttest-style set: record `vttest` screens 1–8 (cursor movement, screen features,
   character sets, double-size, keyboard, terminal reports, VT52, insert/delete) and `esctest2`-style single
   sequences (DECSTBM + DECOM, DECSC/DECRC, REP, ECH, DECSCUSR, XTWINOPS, OSC 4/10/11 queries, DA1/DA2, CPR,
   DECRQM) under `fixtures/vt/compat/`. For each fixture where the backends' snapshots differ, decide which is
   right against Ghostty.app and xterm and label it in `compat/VERDICTS.md`.
6. **Performance.** Same benches for both: feed MB/s for plain ASCII, SGR-heavy, CJK/emoji, and DECSTBM scrolling
   (50 MB each); `snapshot` µs for a full-damage 200×60 grid and for a 2-row change; resident memory after 10 000
   and 100 000 lines of scrollback at 200 cols (ghostty pages and its compression API vs alacritty's
   ~24 B/cell); clean and incremental build time added; release binary size added.

### Decision rule (recommend switching only if all hold)

1. Correctness: libghostty-vt is right on every fixture alacritty is right on in the core set (Claude Code,
   Codex, vim, htop, the WB-041 sequence families), and right on more of the compat set.
2. Throughput within 10 % of alacritty or better on every feed bench; snapshot no slower.
3. Builds offline from pinned source with one documented Zig install; clean build adds ≤ 3 min on Apple
   silicon; the default workspace build (no `ghostty` feature) still needs no Zig.
4. Our FFI surface stays inside `backend/ghostty.rs` (≤ ~700 lines) with every `unsafe` block commented.
5. A version pin story exists: exact crate version + Ghostty commit/tag, and an API break costs edits to one file.

Otherwise keep alacritty. Either way, list what libghostty-vt would buy later (e.g. OSC 133 / OSC 9 events for
WB-045, kitty graphics) and what alacritty lacks today.

## Data and commands

No chctl commands, no UI. Types: `pub fn ghostty(size: TermSize, cfg: BackendConfig) -> Box<dyn VtBackend>`
(feature `ghostty`); `pub fn backend_suite(...)` test helper in `wb-term/tests/support/`.

## UI

None. A `WB_TERM_BACKEND=ghostty` env switch in the terminal feature is allowed for a person to try the backend
live when the app is built with the feature; no scenes.

## Acceptance criteria

- [ ] `cargo build -p wb-term --features ghostty` succeeds with the network disabled, after the documented
      toolchain setup. Check: command transcript in the Log.
- [ ] `cargo test -p wb-term --features ghostty` runs the generic fixture suite against both backends; failures are
      listed per backend, not hidden. Check: test output in the Log.
- [ ] `cargo build -p wb-term` (default features) does not invoke Zig. Check: build on a machine without Zig.
- [ ] Encoder comparison table (≥ 60 key, 20 mouse, 5 paste cases) with differences labelled. Check: Log table.
- [ ] Bench table: feed MB/s ×4 workloads, snapshot µs ×2, memory ×2, build time, binary size — both backends.
      Check: `cargo bench -p wb-term --features ghostty` output pasted in the Log.
- [ ] `fixtures/vt/compat/` has ≥ 30 fixtures and `VERDICTS.md` labels every differing one. Check: files exist.
- [ ] A recommendation section in the Log applying the decision rule point by point, and proposed replacement text
      for D-05 (the orchestrator edits `04-decisions.md`). Check: reviewer reads it.

## Out of scope

Making libghostty-vt the default; Ghostty's renderer, fonts or GPU code (only the VT library); kitty graphics;
WebAssembly; Linux/Windows builds; adding Zig to any CI.

## Files

- `workbench/crates/wb-term/src/backend/ghostty.rs` (feature `ghostty`), `wb-term/Cargo.toml` (optional dependency
  + feature), `wb-term/tests/support/suite.rs`, `wb-term/benches/` (extend), `workbench/fixtures/vt/compat/`.
- No `wb-app` changes beyond the one-line `WB_TERM_BACKEND` switch in `features/terminal/mod.rs`.

## Notes

- Sources: Ghostty README and `PACKAGING-LIBGHOSTTY.md` (github.com/ghostty-org/ghostty), the C API docs at
  libghostty.tip.ghostty.org (Terminal and Render State groups), libghostty-rs README, Mitchell Hashimoto's
  "libghostty is coming" (Sept 2025, which then called the C API not ready — it has moved since).
- Risks: the `-sys` crate tracks a pinned Ghostty commit, and its bindings are "not guaranteed to work with
  arbitrary installed C API revisions"; a Zig minor bump is a hard requirement change; SIMD deps are C++ (check
  whether the static archive pulls in libc++ when linked from Rust).
- Timeboxed at one agent-day: stop and report at the box. If the timebox ends before step 6, report what exists;
  an unfinished spike is a valid outcome.

## Log


- 2026-11-07 — merged the alacritty-only half; **Ghostty half dropped** (user decision: no time on libghostty;
  alacritty_terminal is the backend per D-05). Landed: `wb-term/tests/support/suite.rs` (WB-041's fixture suite made
  backend-generic), `fixtures/vt/compat/` (45 fixtures, `tests/compat.rs`, VERDICTS.md: alacritty vs xterm 37 ok,
  1 gap, 7 wrong — DECSTR SGR reset, LNM, UK charset, DECDWL, DECXCPR, VT52, XTVERSION), `benches/compare.rs`
  (alacritty 107–158 MB/s feed, 62.7 µs full snapshot, ~24 B/cell scrollback). No `ghostty` feature or dependency.
  Builder findings for the record: published libghostty-vt 0.2.2 lags the APIs the issue mapped, and its types are
  !Send while `VtBackend: Send`.
