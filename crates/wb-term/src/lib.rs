//! `wb-term`: the embedded terminal core (design/01-architecture.md, "Crates"; WB-041-A).
//!
//! Owns the PTY ([`Pty`]), the VT backend trait ([`VtBackend`]) and its `alacritty_terminal`
//! implementation ([`alacritty`]), scrollback, the selection model, grid snapshots for the
//! renderer, and the xterm/kitty input encoders ([`input`]). No UI and no Rune dependency:
//! `wb-app` converts Rune events into [`input::KeyInput`] / [`input::MouseInput`] and draws
//! [`GridSnapshot`]s.
//!
//! The usual wiring is [`spawn_session`]: a [`Pty`] whose reader thread feeds a [`TermSession`],
//! which owns the backend behind a mutex and wakes the UI at most once per frame. WB-016 drives
//! a bare [`Pty`] with its own [`OutputSink`] instead.

mod backend;
pub mod input;
pub mod links;
mod pty;
mod replay;
mod selection;
mod session;
pub mod shell_env;
mod snapshot;

pub use backend::{BackendConfig, Palette, VtBackend, alacritty};
pub use input::encode_draft_paste;
pub use pty::{ExitStatus, OutputSink, Pty, PtyWriter, SpawnSpec, child_env};
pub use replay::Replay;
pub use selection::{BufPoint, Match, SearchQuery, SelKind, SelRange, Selection};
pub use session::{TermSession, spawn_session};
pub use snapshot::{
    Attrs, Cell, Cursor, CursorShape, Damage, GridSnapshot, Modes, MouseMode, Rgb, RowSnapshot,
    SmallString, TermEvent,
};

/// The terminal's size in cells, plus the cell size in pixels (reported to the child through
/// `TIOCSWINSZ` and `CSI 14/16/18 t`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TermSize {
    pub cols: u16,
    pub rows: u16,
    pub cell_w_px: u16,
    pub cell_h_px: u16,
}

impl TermSize {
    /// A size with no pixel metrics (headless replays and tests).
    pub const fn cells(cols: u16, rows: u16) -> TermSize {
        TermSize {
            cols,
            rows,
            cell_w_px: 0,
            cell_h_px: 0,
        }
    }

    /// The size with at least 2 columns and 1 row, as the emulator requires.
    pub fn clamped(self) -> TermSize {
        TermSize {
            cols: self.cols.max(2),
            rows: self.rows.max(1),
            ..self
        }
    }
}

impl Default for TermSize {
    fn default() -> Self {
        TermSize::cells(80, 24)
    }
}
