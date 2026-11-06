//! The terminal's scenes: recorded and hand-authored VT fixtures (`fixtures/vt/`, WB-041-A)
//! replayed at their recorded sizes into the dock's Terminal item.
//!
//! `terminal-empty`, `terminal-shell-prompt`, `terminal-colors`, `terminal-tui-altscreen`,
//! `terminal-claude`, `terminal-wide-chars`, `terminal-box-drawing`, `terminal-selection`,
//! `terminal-exited`.

use wb_term::{BackendConfig, BufPoint, ExitStatus, SelKind, Selection, TermSize};

use super::metrics::LINE_HEIGHT;
use super::{TermView, open_dock};
use crate::state::AppState;

macro_rules! vt {
    ($name:literal) => {
        include_bytes!(concat!("../../../../../fixtures/vt/", $name, ".bin")).as_slice()
    };
}

pub const SHELL_PROMPT: (&[u8], u16, u16) = (vt!("shell-prompt"), 70, 4);
pub const VIM: (&[u8], u16, u16) = (vt!("vim-session"), 80, 24);
pub const CLAUDE: (&[u8], u16, u16) = (vt!("claude-startup"), 100, 30);
pub const WIDE: (&[u8], u16, u16) = (vt!("wide-chars"), 40, 6);

/// 16, 256 and truecolor SGR plus every attribute, one after another.
pub fn colors_bytes() -> Vec<u8> {
    [
        vt!("sgr-16"),
        vt!("sgr-attrs"),
        vt!("sgr-truecolor"),
        vt!("sgr-256"),
    ]
    .concat()
}
pub const COLORS_SIZE: (u16, u16) = (80, 28);

/// Box drawing and block elements stacked over several rows: vertical strokes must join.
pub fn box_bytes() -> Vec<u8> {
    let lines = [
        "┌──────────┬──────────┐  ╔════════╗  ╭──────╮  █▀▀█ ▄▄",
        "│ name     │ engine   │  ║ prod   ║  │ ok   │  █  █ ██",
        "├──────────┼──────────┤  ╠════════╣  ╰──────╯  █▄▄█ ██",
        "│ events   │ MergeTree│  ║ eu-1   ║  ┃ heavy┃  ░▒▓█ ██",
        "│ users    │ Replacing│  ╚════════╝  ┃ line ┃  ░▒▓█ ██",
        "└──────────┴──────────┘              ┗━━━━━━┛  ▀▀▀▀ ▀▀",
        "",
        "\x1b[32m│\x1b[0m stacked │ bars │ in │ \x1b[33mcolour\x1b[0m │",
        "\x1b[32m│\x1b[0m stacked │ bars │ in │ \x1b[33mcolour\x1b[0m │",
        "\x1b[32m│\x1b[0m stacked │ bars │ in │ \x1b[33mcolour\x1b[0m │",
    ];
    lines.join("\r\n").into_bytes()
}
pub const BOX_SIZE: (u16, u16) = (60, 11);

fn show(s: &mut AppState, v: TermView) {
    // Rows, the card's padding, the dock's tab row and gutter, and room for the exit line.
    let rows = v.snap.size.rows as f32;
    s.shell.dock.height = (rows * LINE_HEIGHT + 12.0 + 40.0 + 28.0).max(240.0);
    s.terminal.view = Some(v);
    open_dock(s);
}

fn replay((bytes, cols, rows): (&[u8], u16, u16)) -> TermView {
    let mut v = TermView::replay(bytes, TermSize::cells(cols, rows), BackendConfig::default());
    v.focused = true;
    v
}

/// The dock on Terminal with no session: the empty state and "Start shell".
pub fn empty(s: &mut AppState) {
    open_dock(s);
}

pub fn shell_prompt(s: &mut AppState) {
    show(s, replay(SHELL_PROMPT));
}

pub fn colors(s: &mut AppState) {
    let (c, r) = COLORS_SIZE;
    show(s, replay((&colors_bytes(), c, r)));
}

pub fn tui_altscreen(s: &mut AppState) {
    show(s, replay(VIM));
}

pub fn claude(s: &mut AppState) {
    show(s, replay(CLAUDE));
}

pub fn wide_chars(s: &mut AppState) {
    show(s, replay(WIDE));
}

pub fn box_drawing(s: &mut AppState) {
    let (c, r) = BOX_SIZE;
    show(s, replay((&box_bytes(), c, r)));
}

/// The shell prompt with "crates  docs  Cargo.toml" selected.
pub fn selection(s: &mut AppState) {
    let mut v = replay(SHELL_PROMPT);
    v.set_selection(Some(Selection::new(
        SelKind::Cells,
        BufPoint::new(1, 0),
        BufPoint::new(1, 23),
    )));
    v.refresh(None);
    show(s, v);
}

/// The shell prompt after the process exited with code 1: the grid stays readable.
pub fn exited(s: &mut AppState) {
    let mut v = replay(SHELL_PROMPT);
    v.mark_exited(ExitStatus::with_exit_code(1));
    v.focused = false;
    v.exit = v.session.exit_status();
    show(s, v);
}
