//! What the renderer reads: a copy of the viewport, updated row by row from the backend's damage.
use std::path::PathBuf;
use std::sync::Arc;

use bitflags::bitflags;

use crate::TermSize;
use crate::selection::SelRange;

/// Combining marks attached to a cell. Rare, so a plain `String` is fine.
pub type SmallString = String;

/// A resolved 24-bit colour (palette lookups, OSC 4 overrides, dim and inverse already applied).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Rgb {
        Rgb { r, g, b }
    }

    /// `0xRRGGBB`.
    pub const fn hex(v: u32) -> Rgb {
        Rgb {
            r: (v >> 16) as u8,
            g: (v >> 8) as u8,
            b: v as u8,
        }
    }

    /// `#rrggbb`.
    pub fn to_hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }

    /// Each channel scaled by `num / den` (dim colours).
    pub fn scaled(self, num: u16, den: u16) -> Rgb {
        let s = |c: u8| ((c as u16 * num) / den).min(255) as u8;
        Rgb {
            r: s(self.r),
            g: s(self.g),
            b: s(self.b),
        }
    }
}

bitflags! {
    /// Cell attributes. INVERSE is already applied to `fg`/`bg`.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct Attrs: u16 {
        const BOLD = 1;
        const DIM = 1 << 1;
        const ITALIC = 1 << 2;
        /// Single, dotted and dashed underlines (all drawn straight in v1).
        const UNDERLINE = 1 << 3;
        const DOUBLE_UNDERLINE = 1 << 4;
        const CURLY_UNDERLINE = 1 << 5;
        const STRIKE = 1 << 6;
        const HIDDEN = 1 << 7;
        const BLINK = 1 << 8;
    }
}

impl Attrs {
    /// Names of the set flags, for snapshots and debugging.
    pub fn names(self) -> Vec<&'static str> {
        self.iter_names().map(|(n, _)| n).collect()
    }
}

/// One grid cell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cell {
    pub ch: char,
    pub fg: Rgb,
    pub bg: Rgb,
    pub attrs: Attrs,
    /// 0 for the spacer after a wide char, 1, or 2 for a wide char.
    pub width: u8,
    /// Index + 1 into [`GridSnapshot::links`]; 0 for none.
    pub link: u16,
}

impl Cell {
    pub fn blank(fg: Rgb, bg: Rgb) -> Cell {
        Cell {
            ch: ' ',
            fg,
            bg,
            attrs: Attrs::empty(),
            width: 1,
            link: 0,
        }
    }
}

/// One viewport row.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RowSnapshot {
    /// Changes whenever the row's content changes (memo key for the renderer).
    pub version: u64,
    pub cells: Vec<Cell>,
    /// The row continues on the next one (soft wrap).
    pub wrapped: bool,
    /// Combining marks by column.
    pub combining: Vec<(u16, SmallString)>,
}

impl RowSnapshot {
    /// The row as text: spacers skipped, combining marks appended, trailing spaces trimmed.
    pub fn text(&self) -> String {
        let mut out = String::with_capacity(self.cells.len());
        let mut marks = self.combining.iter().peekable();
        for (col, cell) in self.cells.iter().enumerate() {
            if cell.width == 0 {
                continue;
            }
            out.push(cell.ch);
            while let Some((c, s)) = marks.peek() {
                if *c as usize == col {
                    out.push_str(s);
                    marks.next();
                } else if (*c as usize) < col {
                    marks.next();
                } else {
                    break;
                }
            }
        }
        out.truncate(out.trim_end_matches(' ').len());
        out
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CursorShape {
    #[default]
    Block,
    Underline,
    Beam,
    HollowBlock,
}

/// The text cursor, in viewport coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cursor {
    pub col: u16,
    pub row: u16,
    pub shape: CursorShape,
    /// False when hidden (DECTCEM) or scrolled out of the viewport.
    pub visible: bool,
    pub blinking: bool,
}

/// Which mouse events the application asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MouseMode {
    #[default]
    None,
    /// 1000: press and release.
    Click,
    /// 1002: plus motion while a button is held.
    Drag,
    /// 1003: all motion.
    Motion,
}

/// The terminal modes the input encoders and the view need.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Modes {
    pub alt_screen: bool,
    /// DECCKM.
    pub app_cursor: bool,
    /// DECKPAM.
    pub app_keypad: bool,
    pub bracketed_paste: bool,
    pub mouse: MouseMode,
    pub sgr_mouse: bool,
    pub focus_events: bool,
    /// 1007: wheel sends arrows in the alt screen when no mouse mode is on.
    pub alternate_scroll: bool,
    /// Kitty keyboard flags: 1 disambiguate, 2 report events, 4 alternates, 8 all keys,
    /// 16 associated text.
    pub kitty_flags: u8,
}

/// Rows the last [`crate::VtBackend::snapshot`] changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Damage {
    None,
    Rows(Vec<u16>),
    /// Everything (first snapshot, resize).
    Full,
}

/// Events the terminal raises for the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TermEvent {
    /// Bytes to write back to the PTY (device reports, colour query answers). A
    /// [`crate::TermSession`] writes these itself and never passes them on.
    PtyWrite(Vec<u8>),
    /// OSC 0/2.
    Title(String),
    ResetTitle,
    /// OSC 7.
    Cwd(PathBuf),
    Bell,
    /// OSC 52 store (reads are refused).
    ClipboardStore(String),
    /// OSC 9 / OSC 777;notify.
    Notification {
        title: String,
        body: String,
    },
}

/// A copy of the viewport for the renderer.
#[derive(Clone, Debug, Default)]
pub struct GridSnapshot {
    pub size: TermSize,
    pub rows: Vec<RowSnapshot>,
    pub cursor: Cursor,
    pub modes: Modes,
    /// Lines the viewport is scrolled up into the history (0 = at the bottom).
    pub display_offset: usize,
    pub history_len: usize,
    /// OSC 8 link targets, indexed by `Cell::link - 1`.
    pub links: Vec<Arc<str>>,
    pub default_fg: Rgb,
    pub default_bg: Rgb,
    /// The backend-held selection, resolved (word/line expansion applied, rotated with scrolling).
    pub selection: Option<SelRange>,
    /// Bumped whenever anything in the snapshot changed.
    pub seq: u64,
}

impl GridSnapshot {
    /// Viewport rows as text, one per line.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for row in &self.rows {
            out.push_str(&row.text());
            out.push('\n');
        }
        out
    }

    /// The link a cell points at.
    pub fn link(&self, cell: &Cell) -> Option<&Arc<str>> {
        cell.link
            .checked_sub(1)
            .and_then(|i| self.links.get(i as usize))
    }
}
