//! The terminal's scenes: recorded and hand-authored VT fixtures (`fixtures/vt/`, WB-041-A)
//! replayed at their recorded sizes into the dock's Terminal item.
//!
//! `terminal-empty`, `terminal-shell-prompt`, `terminal-colors`, `terminal-tui-altscreen`,
//! `terminal-claude`, `terminal-wide-chars`, `terminal-box-drawing`, `terminal-selection`,
//! `terminal-exited`; and the dock's (WB-042): `dock-terminal-tabs`, `dock-new-menu`,
//! `dock-find`, `dock-link-hover`, `dock-close-confirm`, `dock-dormant-agent`,
//! `dock-spawn-failed`. Paths are under `/fixture/acme`; nothing spawns.

use std::path::PathBuf;

use wb_term::{BackendConfig, BufPoint, ExitStatus, SelKind, Selection, TermSize};

use super::close::{self, Confirm};
use super::metrics::LINE_HEIGHT;
use super::profiles::{ProfileId, ProfileKind, TerminalProfile};
use super::session::{SessionState, TerminalSession};
use super::tabs::STRIP_H;
use super::{TermView, find, links, open_dock};
use crate::state::AppState;

/// The fixture project every dock scene runs in.
pub const PROJECT: &str = "/fixture/acme";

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
    s.shell.dock.height = (rows * LINE_HEIGHT + 12.0 + 40.0 + 28.0 + STRIP_H).max(240.0);
    let id = s.terminal.show_view(v);
    if let Some(t) = s.terminal.session_mut(id) {
        t.cwd = PathBuf::from(PROJECT);
    }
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

/// Claude Code's splash under its own profile, so the tab says "Claude Code · acme" (FU-05).
pub fn claude(s: &mut AppState) {
    profiles(s);
    show(s, replay(CLAUDE));
    if let Some(id) = s.terminal.active
        && let Some(t) = s.terminal.session_mut(id)
    {
        t.profile = ProfileId::new("claude-code");
    }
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

/// The agent profile the dock scenes show (WB-045 registers the real ones; never launched).
pub fn claude_profile() -> TerminalProfile {
    TerminalProfile {
        id: ProfileId::new("claude-code"),
        name: "Claude Code".to_owned(),
        program: "claude".to_owned(),
        kind: ProfileKind::Agent,
        ..TerminalProfile::login()
    }
}

/// A login shell, zsh, bash and the agent: what a Mac with Claude Code would list.
fn profiles(s: &mut AppState) {
    let r = &mut s.terminal.profiles;
    r.register(TerminalProfile::shell(
        "zsh",
        std::path::Path::new("/bin/zsh"),
    ));
    r.register(TerminalProfile::shell(
        "bash",
        std::path::Path::new("/bin/bash"),
    ));
    r.register(claude_profile());
}

/// A replayed session under `profile` in the fixture project, not made active.
fn add(s: &mut AppState, profile: &str, bytes: &[u8], cols: u16, rows: u16) -> super::SessionId {
    let v = TermView::replay(bytes, TermSize::cells(cols, rows), BackendConfig::default());
    let mut t = TerminalSession::new(ProfileId::new(profile), PathBuf::from(PROJECT));
    t.state = SessionState::Running;
    t.view = Some(v);
    let id = t.id;
    s.terminal.sessions.push(t);
    id
}

fn dock_on(s: &mut AppState, active: super::SessionId, rows: u16, extra: f32) {
    s.terminal.active = Some(active);
    if let Some(v) = s.terminal.view_mut() {
        v.focused = true;
    }
    s.shell.dock.height =
        (rows as f32 * LINE_HEIGHT + 12.0 + 40.0 + 28.0 + STRIP_H + extra).max(260.0);
    open_dock(s);
}

/// Three tabs: Claude Code (active), zsh with output since it was last viewed, and a shell
/// whose process exited with 1.
pub fn dock_terminal_tabs(s: &mut AppState) {
    profiles(s);
    let (b, c, r) = CLAUDE;
    let claude = add(s, "claude-code", b, c, r);
    let (b, c, r) = SHELL_PROMPT;
    let zsh = add(s, "zsh", b, c, r);
    let exited = add(s, "login", b, c, r);
    if let Some(t) = s.terminal.session_mut(zsh) {
        t.activity = true;
    }
    if let Some(t) = s.terminal.session_mut(exited) {
        if let Some(v) = &mut t.view {
            v.mark_exited(ExitStatus::with_exit_code(1));
            v.exit = v.session.exit_status();
        }
        t.state = SessionState::Exited {
            code: Some(1),
            at: std::time::SystemTime::UNIX_EPOCH,
        };
    }
    dock_on(s, claude, r.max(30), 0.0);
}

/// The profile menu open over one shell tab.
pub fn dock_new_menu(s: &mut AppState) {
    profiles(s);
    let (b, c, r) = SHELL_PROMPT;
    let id = add(s, "zsh", b, c, r);
    dock_on(s, id, 8, 0.0);
    s.terminal.menu_open = true;
}

/// A build log with "error" found: three matches in view, the second current.
pub fn dock_find(s: &mut AppState) {
    let mut log = String::new();
    for (i, line) in [
        "$ cargo build",
        "   Compiling wb-term v0.0.1",
        "warning: unused variable `x`",
        "error[E0425]: cannot find value `rows` in this scope",
        "  --> src/grid.rs:12:9",
        "   Compiling wb-app v0.0.1",
        "error: could not compile `wb-app` (bin \"chwb\") due to 1 previous error",
        "$ ",
    ]
    .iter()
    .enumerate()
    {
        if i > 0 {
            log.push_str("\r\n");
        }
        log.push_str(line);
    }
    let id = add(s, "login", log.as_bytes(), 80, 10);
    dock_on(s, id, 10, 34.0);
    let f = &mut s.terminal.find;
    f.open = true;
    f.edit = rune::TextEdit::new("error");
    find::search_now(s);
    find::step(s, true);
    find::step(s, true);
}

/// ⌘ held over a URL: underlined, with its target as the tooltip.
pub fn dock_link_hover(s: &mut AppState) {
    let text = "$ clickhousectl cloud service list\r\n\
                Opening https://console.example.com/services in your browser.\r\n\
                Wrote migrations/001.sql:12 and ./schema.sql\r\n\
                $ ";
    let id = add(s, "login", text.as_bytes(), 80, 6);
    dock_on(s, id, 6, 0.0);
    links::hover(s, 1, 12, true);
}

/// Closing a tab where `claude` still runs.
pub fn dock_close_confirm(s: &mut AppState) {
    profiles(s);
    let (b, c, r) = CLAUDE;
    let claude = add(s, "claude-code", b, c, r);
    let (b, c2, r2) = SHELL_PROMPT;
    add(s, "zsh", b, c2, r2);
    if let Some(t) = s.terminal.session_mut(claude) {
        t.fake_job = Some("claude".to_owned());
        t.title.user = Some("Claude Code · acme".to_owned());
    }
    dock_on(s, claude, r, 0.0);
    if let Some(r) = close::running(s, claude) {
        s.terminal.confirm = Some(Confirm::Close(r));
    }
}

/// After a restart: the agent's tab is dormant (agents never start by themselves), next to a
/// restored shell tab.
pub fn dock_dormant_agent(s: &mut AppState) {
    profiles(s);
    let mut agent = TerminalSession::new(ProfileId::new("claude-code"), PathBuf::from(PROJECT));
    agent.title.user = Some("Claude Code · acme".to_owned());
    let id = agent.id;
    s.terminal.sessions.push(agent);
    s.terminal.sessions.push(TerminalSession::new(
        ProfileId::new("zsh"),
        PathBuf::from(PROJECT),
    ));
    s.terminal.active = Some(id);
    s.shell.dock.height = 300.0;
    open_dock(s);
}

/// A shell that couldn't start: its project folder is gone.
pub fn dock_spawn_failed(s: &mut AppState) {
    let mut t = TerminalSession::new(ProfileId::new("login"), PathBuf::from("/fixture/gone"));
    t.state = SessionState::SpawnFailed("/fixture/gone: folder not found".to_owned());
    let id = t.id;
    s.terminal.sessions.push(t);
    s.terminal.active = Some(id);
    s.shell.dock.height = 300.0;
    open_dock(s);
}
