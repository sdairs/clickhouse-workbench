//! The VT emulator behind a trait (D-05): `alacritty_terminal` now, libghostty-vt as WB-043's
//! feature-gated spike.
use std::time::Instant;

use crate::TermSize;
use crate::selection::{Match, SearchQuery, Selection};
use crate::snapshot::{Damage, GridSnapshot, Modes, Rgb, TermEvent};

mod alacritty;
mod osc;

/// A VT emulator: bytes in, a grid snapshot and events out. `Send` so a session can feed it
/// from the PTY reader thread while the UI snapshots it under the same mutex.
pub trait VtBackend: Send {
    /// Parse PTY output.
    fn feed(&mut self, bytes: &[u8]);
    /// Resize the grid (reflowing soft-wrapped lines). The PTY is resized separately.
    fn resize(&mut self, size: TermSize);
    /// Copy the viewport rows that changed since the last call into `into` and clear the damage.
    fn snapshot(&mut self, into: &mut GridSnapshot) -> Damage;
    fn modes(&self) -> Modes;
    /// Whether the terminal application has enabled bracketed paste mode (DEC private mode 2004).
    fn bracketed_paste_mode(&self) -> bool {
        self.modes().bracketed_paste
    }
    /// Scroll the viewport by whole lines: positive goes up into the history.
    fn scroll_viewport(&mut self, lines: i32);
    fn scroll_to_bottom(&mut self);
    /// The text a selection covers: trailing spaces trimmed, soft-wrapped lines joined.
    fn text(&self, range: &Selection) -> String;
    /// Up to `limit` matches over scrollback and screen, top to bottom (WB-042).
    fn find(&self, q: &SearchQuery, limit: usize) -> Vec<Match>;
    /// Move pending events into `out`.
    fn drain_events(&mut self, out: &mut Vec<TermEvent>);

    /// Hand the selection to the backend, which keeps it in step with scrolling and drops it
    /// when the selected lines are overwritten; [`GridSnapshot::selection`] reports it.
    fn set_selection(&mut self, sel: Option<Selection>) {
        let _ = sel;
    }
    /// The text of the backend-held selection (⌘C).
    fn selection_text(&self) -> Option<String> {
        None
    }
    /// When a pending synchronized update (mode 2026) must be flushed if no end arrives.
    fn sync_deadline(&self) -> Option<Instant> {
        None
    }
    /// Apply a synchronized update whose deadline passed (the session's sync ticker calls this).
    fn flush_sync(&mut self) {}
    /// Drop the scrollback (context menu "Clear Scrollback").
    fn clear_scrollback(&mut self) {}
}

/// The 16 ANSI colours plus defaults. Indexed 16..=255 are the standard xterm cube and ramp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub fg: Rgb,
    pub bg: Rgb,
    pub cursor: Rgb,
    pub ansi: [Rgb; 16],
}

impl Default for Palette {
    /// Dark, on the brand page background `#131312` (D-16); WB-002's theme passes its own.
    fn default() -> Self {
        Palette {
            fg: Rgb::hex(0xe5e5e4),
            bg: Rgb::hex(0x131312),
            cursor: Rgb::hex(0xfaff69),
            ansi: [
                Rgb::hex(0x1f1f1c),
                Rgb::hex(0xf0605d),
                Rgb::hex(0x6bd968),
                Rgb::hex(0xfaff69),
                Rgb::hex(0x5c9eff),
                Rgb::hex(0xc678dd),
                Rgb::hex(0x56c8d8),
                Rgb::hex(0xd4d4d2),
                Rgb::hex(0x6b6b66),
                Rgb::hex(0xff7b78),
                Rgb::hex(0x8ff08c),
                Rgb::hex(0xfdff9e),
                Rgb::hex(0x85b8ff),
                Rgb::hex(0xdb9cf0),
                Rgb::hex(0x7fe0ec),
                Rgb::hex(0xffffff),
            ],
        }
    }
}

impl Palette {
    /// Indexed colour 0..=255.
    pub fn indexed(&self, i: u8) -> Rgb {
        match i {
            0..=15 => self.ansi[i as usize],
            16..=231 => {
                let i = i - 16;
                let v = |c: u8| if c == 0 { 0 } else { 55 + c * 40 };
                Rgb::new(v(i / 36), v((i / 6) % 6), v(i % 6))
            }
            _ => {
                let g = 8 + (i - 232) * 10;
                Rgb::new(g, g, g)
            }
        }
    }
}

/// Backend settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackendConfig {
    /// History lines; clamped to 100 000.
    pub scrollback: usize,
    pub palette: Palette,
    /// Word boundaries for double-click selection.
    pub semantic_escape_chars: String,
    /// Honour the kitty keyboard protocol's flag pushes.
    pub kitty_keyboard: bool,
}

impl BackendConfig {
    pub const DEFAULT_SCROLLBACK: usize = 10_000;
    pub const MAX_SCROLLBACK: usize = 100_000;
    /// Rough memory per cell of history, for the setting's estimate.
    pub const BYTES_PER_CELL: usize = 24;

    /// The scrollback setting's memory estimate in bytes for `cols` columns.
    pub fn scrollback_bytes(&self, cols: u16) -> usize {
        self.scrollback.min(Self::MAX_SCROLLBACK) * cols as usize * Self::BYTES_PER_CELL
    }
}

impl Default for BackendConfig {
    fn default() -> Self {
        BackendConfig {
            scrollback: Self::DEFAULT_SCROLLBACK,
            palette: Palette::default(),
            semantic_escape_chars: ",│`|:\"' ()[]{}<>\t".to_owned(),
            kitty_keyboard: true,
        }
    }
}

/// The `alacritty_terminal` backend.
pub fn alacritty(size: TermSize, cfg: BackendConfig) -> Box<dyn VtBackend> {
    Box::new(alacritty::AlacrittyBackend::new(size, cfg))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xterm_cube_and_ramp() {
        let p = Palette::default();
        assert_eq!(p.indexed(16), Rgb::new(0, 0, 0));
        assert_eq!(p.indexed(196), Rgb::new(255, 0, 0));
        assert_eq!(p.indexed(231), Rgb::new(255, 255, 255));
        assert_eq!(p.indexed(232), Rgb::new(8, 8, 8));
        assert_eq!(p.indexed(255), Rgb::new(238, 238, 238));
        assert_eq!(BackendConfig::default().scrollback_bytes(200), 48_000_000);
    }
}
