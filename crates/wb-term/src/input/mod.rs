//! Encoding keys, mouse, paste and focus into the bytes a terminal application expects.
//!
//! Pure functions of the input and the terminal's [`Modes`]. alacritty_terminal does no
//! encoding, so this follows xterm (legacy) and kitty's keyboard protocol, as Zed's
//! `terminal/mappings` and Ghostty do.

mod keys;
mod mouse;
mod paste;

pub use keys::key;
pub use mouse::mouse;
pub use paste::{encode_draft_paste, paste};

use crate::snapshot::Modes;

/// Modifier keys. ⌘ chords belong to the app and never encode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct KeyMods {
    pub shift: bool,
    pub ctrl: bool,
    /// Option on macOS.
    pub alt: bool,
    pub cmd: bool,
}

impl KeyMods {
    pub const NONE: KeyMods = KeyMods {
        shift: false,
        ctrl: false,
        alt: false,
        cmd: false,
    };
    pub const SHIFT: KeyMods = KeyMods {
        shift: true,
        ..KeyMods::NONE
    };
    pub const CTRL: KeyMods = KeyMods {
        ctrl: true,
        ..KeyMods::NONE
    };
    pub const ALT: KeyMods = KeyMods {
        alt: true,
        ..KeyMods::NONE
    };

    /// xterm's modifier parameter: 1 + shift + 2·alt + 4·ctrl (also kitty's, without super).
    pub(crate) fn param(self) -> u8 {
        1 + self.shift as u8 + 2 * self.alt as u8 + 4 * self.ctrl as u8
    }

    pub(crate) fn any(self) -> bool {
        self.shift || self.ctrl || self.alt
    }
}

/// Keypad keys (from the physical key code; Rune's logical keys don't distinguish them).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeypadKey {
    Digit(u8),
    Decimal,
    Divide,
    Multiply,
    Subtract,
    Add,
    Enter,
    Equal,
}

/// A logical key, mirroring `rune::Key` without depending on Rune.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    /// Typed text (with Shift applied; composed by Option when Option is not Meta).
    Text(String),
    Enter,
    Tab,
    Backspace,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    /// F1..F12 (others don't encode).
    F(u8),
    Keypad(KeypadKey),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum KeyKind {
    #[default]
    Press,
    Repeat,
    Release,
}

/// One key event as `wb-app` converts it from Rune's `KeyEvent` / `PhysicalInput`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct KeyInput {
    pub key: Key,
    /// The key's character with no modifiers under the current layout (`Tx::key_base`).
    pub base: Option<char>,
    pub mods: KeyMods,
    pub kind: KeyKind,
    /// The "Option as Meta" setting (default on): Option sends `ESC` + the base character.
    pub option_as_meta: bool,
}

impl KeyInput {
    /// A press with Option as Meta on.
    pub fn new(key: Key, mods: KeyMods) -> KeyInput {
        let base = match &key {
            Key::Text(t) => {
                let mut c = t.chars();
                c.next()
                    .filter(|_| c.next().is_none())
                    .map(|c| c.to_lowercase().next().unwrap_or(c))
            }
            _ => None,
        };
        KeyInput {
            key,
            base,
            mods,
            kind: KeyKind::Press,
            option_as_meta: true,
        }
    }

    /// A typed character.
    pub fn text(s: &str, mods: KeyMods) -> KeyInput {
        KeyInput::new(Key::Text(s.to_owned()), mods)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WheelDir {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MouseKind {
    Press(MouseButton),
    Release(MouseButton),
    /// Motion to a new cell, with the button held if any.
    Move(Option<MouseButton>),
    /// Whole wheel lines (the view accumulates fractional deltas).
    Wheel {
        dir: WheelDir,
        lines: u16,
    },
}

/// A mouse event at a viewport cell (0-based).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MouseInput {
    pub kind: MouseKind,
    pub col: u16,
    pub row: u16,
    pub mods: KeyMods,
}

/// Focus in / out (`CSI I` / `CSI O`) when the application enabled mode 1004.
pub fn focus(focused: bool, m: &Modes) -> Option<Vec<u8>> {
    m.focus_events.then(|| {
        if focused {
            b"\x1b[I".to_vec()
        } else {
            b"\x1b[O".to_vec()
        }
    })
}

#[cfg(test)]
mod tests;
