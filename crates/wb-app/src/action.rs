//! The action registry's types (WB-009): an [`Action`] is one thing the app can do, with a
//! title, an optional shortcut and clickhousectl command, and an `enabled` predicate. Features
//! define `static` actions and register them with one line each in `actions.rs`. The ⌘K palette
//! lists them and every shortcut dispatches through [`dispatch_shortcut`], so the palette always
//! shows the truth (02-ux "Navigation and keys").
//!
//! ```ignore
//! pub static TOGGLE_DOCK: Action = Action {
//!     id: "shell.toggle-dock",
//!     title: "Toggle dock",
//!     section: "View",
//!     shortcut: Some("ctrl+`"),
//!     run: |s, _| s.shell.dock.open ^= true,
//!     ..Action::BASE
//! };
//! ```
//!
//! Shortcuts are strings such as `"cmd+k"`, `"shift+cmd+b"` and `"ctrl+`"`: modifiers (`ctrl`,
//! `alt`, `shift`, `cmd`) then one key, a character or a name (`tab`, `enter`, …). Shortcuts
//! that text editing owns (⌘A, ⌘C, ⌘V, ⌘X, ⌘Z) are never registered.

use std::sync::OnceLock;

use rune::{Key, KeyEvent, PhysicalKeyCode, Tx};

use crate::actions::ACTIONS;
use crate::state::AppState;

/// One action. Literals end with `..Action::BASE`, so a field added here never breaks one.
pub struct Action {
    /// `<feature>.<verb>[-<object>]`, unique and sorted in `ACTIONS`.
    pub id: &'static str,
    pub title: &'static str,
    /// The palette groups actions by it when the query is empty ("View", "Tabs").
    pub section: &'static str,
    /// Other words the palette matches after the title.
    pub keywords: &'static [&'static str],
    pub shortcut: Option<&'static str>,
    /// The clickhousectl command the action would run, redacted (`Invocation::display`).
    pub command_preview: Option<fn(&AppState) -> Option<String>>,
    /// `Err(reason)`: shown disabled with the reason, and its shortcut passes the key on.
    pub enabled: fn(&AppState) -> Result<(), &'static str>,
    /// Its run must go through WB-049's confirmation on prod targets.
    #[allow(
        dead_code,
        reason = "read by WB-049's confirmation; no destructive action yet"
    )]
    pub destructive: bool,
    pub run: fn(&mut AppState, &mut Tx),
}

impl Action {
    /// Always enabled: `BASE`'s predicate.
    pub fn always(_: &AppState) -> Result<(), &'static str> {
        Ok(())
    }

    /// The base of every `Action` literal: no id, no shortcut, always enabled, a no-op run.
    pub const BASE: Action = Action {
        id: "",
        title: "",
        section: "",
        keywords: &[],
        shortcut: None,
        command_preview: None,
        enabled: Action::always,
        destructive: false,
        run: |_, _| {},
    };

    /// The parsed shortcut, `None` without one (or with one that doesn't parse, which the
    /// registry test refuses).
    pub fn chord(&self) -> Option<Chord> {
        self.shortcut.and_then(|s| Chord::parse(s).ok())
    }
}

/// The registered action with this id.
pub fn find(id: &str) -> Option<&'static Action> {
    ACTIONS.iter().copied().find(|a| a.id == id)
}

/// A parsed shortcut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chord {
    pub key: ChordKey,
    pub cmd: bool,
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChordKey {
    /// A character key, lowercased.
    Char(char),
    /// A named key: `tab`, `enter`, `escape`, `space`, `backspace`, `delete`, `up`, `down`,
    /// `left`, `right`, `home`, `end`, `pageup`, `pagedown`, `f1`…`f12`.
    Named(&'static str),
}

const NAMES: &[&str] = &[
    "tab",
    "enter",
    "escape",
    "space",
    "backspace",
    "delete",
    "up",
    "down",
    "left",
    "right",
    "home",
    "end",
    "pageup",
    "pagedown",
    "f1",
    "f2",
    "f3",
    "f4",
    "f5",
    "f6",
    "f7",
    "f8",
    "f9",
    "f10",
    "f11",
    "f12",
];

impl Chord {
    pub fn parse(s: &str) -> Result<Chord, String> {
        let parts: Vec<&str> = s.split('+').collect();
        let Some((&key, mods)) = parts.split_last() else {
            return Err(format!("empty shortcut {s:?}"));
        };
        let mut c = Chord {
            key: ChordKey::Char(' '),
            cmd: false,
            shift: false,
            alt: false,
            ctrl: false,
        };
        for m in mods {
            let flag = match *m {
                "cmd" => &mut c.cmd,
                "shift" => &mut c.shift,
                "alt" => &mut c.alt,
                "ctrl" => &mut c.ctrl,
                other => return Err(format!("unknown modifier {other:?} in {s:?}")),
            };
            if *flag {
                return Err(format!("modifier {m:?} twice in {s:?}"));
            }
            *flag = true;
        }
        let mut chars = key.chars();
        c.key = match (chars.next(), chars.next()) {
            (Some(ch), None) if !ch.is_whitespace() => ChordKey::Char(ch.to_ascii_lowercase()),
            _ => match NAMES.iter().find(|n| **n == key) {
                Some(n) => ChordKey::Named(n),
                None => return Err(format!("unknown key {key:?} in {s:?}")),
            },
        };
        if !(c.cmd || c.ctrl || c.alt) && !matches!(c.key, ChordKey::Named(n) if n.starts_with('f'))
        {
            return Err(format!(
                "{s:?} needs cmd, ctrl or alt: it would take a typed key"
            ));
        }
        Ok(c)
    }

    /// Whether `ev` is this chord. Shifted (and Option) chords also match on the physical key,
    /// since Rune delivers the character Shift makes (`⌘⇧7` arrives as `Command('&')`).
    pub fn matches(&self, ev: &KeyEvent, tx: &Tx) -> bool {
        self.matches_key(ev, tx.physical_key())
    }

    /// [`Chord::matches`] given the physical key directly.
    pub fn matches_key(&self, ev: &KeyEvent, physical: Option<PhysicalKeyCode>) -> bool {
        let m = ev.mods;
        let cmd = m.cmd || matches!(ev.key, Key::Command(_));
        let mods_ok = m.shift == self.shift
            && m.alt == self.alt
            && if cfg!(target_os = "macos") {
                cmd == self.cmd && m.ctrl == self.ctrl
            } else {
                // Off macOS, Control is also `cmd`.
                (cmd || m.ctrl) == (self.cmd || self.ctrl)
            };
        if !mods_ok {
            return false;
        }
        match self.key {
            ChordKey::Named(n) => named_key(n).is_some_and(|k| k == ev.key),
            ChordKey::Char(c) => {
                let logical = match &ev.key {
                    Key::Command(x) => x.to_ascii_lowercase() == c,
                    Key::Text(t) => {
                        let mut it = t.chars();
                        it.next().map(|x| x.to_ascii_lowercase()) == Some(c) && it.next().is_none()
                    }
                    _ => false,
                };
                logical
                    || ((self.shift || self.alt)
                        && physical.is_some()
                        && physical == physical_for(c))
            }
        }
    }

    /// The keycaps for `rune_kit::Keybind`, in macOS order: `["⇧", "⌘", "B"]`.
    pub fn keycaps(&self) -> Vec<String> {
        let mut caps = Vec::new();
        for (on, cap) in [
            (self.ctrl, "⌃"),
            (self.alt, "⌥"),
            (self.shift, "⇧"),
            (self.cmd, "⌘"),
        ] {
            if on {
                caps.push(cap.to_owned());
            }
        }
        caps.push(match self.key {
            ChordKey::Char(c) => c.to_ascii_uppercase().to_string(),
            ChordKey::Named(n) => match n {
                "tab" => "⇥".to_owned(),
                "enter" => "↩".to_owned(),
                "escape" => "⎋".to_owned(),
                "space" => "Space".to_owned(),
                "backspace" => "⌫".to_owned(),
                "delete" => "⌦".to_owned(),
                "up" => "↑".to_owned(),
                "down" => "↓".to_owned(),
                "left" => "←".to_owned(),
                "right" => "→".to_owned(),
                other => other.to_uppercase(),
            },
        });
        caps
    }
}

fn named_key(n: &str) -> Option<Key> {
    Some(match n {
        "tab" => Key::Tab,
        "enter" => Key::Enter,
        "escape" => Key::Escape,
        "space" => Key::Text(" ".into()),
        "backspace" => Key::Backspace,
        "delete" => Key::Delete,
        "up" => Key::Up,
        "down" => Key::Down,
        "left" => Key::Left,
        "right" => Key::Right,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        f => Key::Function(f.strip_prefix('f')?.parse().ok()?),
    })
}

/// The physical key that types `c` without Shift on a US layout.
fn physical_for(c: char) -> Option<PhysicalKeyCode> {
    use PhysicalKeyCode::*;
    const LETTERS: [PhysicalKeyCode; 26] = [
        KeyA, KeyB, KeyC, KeyD, KeyE, KeyF, KeyG, KeyH, KeyI, KeyJ, KeyK, KeyL, KeyM, KeyN, KeyO,
        KeyP, KeyQ, KeyR, KeyS, KeyT, KeyU, KeyV, KeyW, KeyX, KeyY, KeyZ,
    ];
    const DIGITS: [PhysicalKeyCode; 10] = [
        Digit0, Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9,
    ];
    Some(match c {
        'a'..='z' => LETTERS[c as usize - 'a' as usize],
        '0'..='9' => DIGITS[c as usize - '0' as usize],
        '`' => Backquote,
        '-' => Minus,
        '=' => Equal,
        ',' => Comma,
        '.' => Period,
        '/' => Slash,
        ';' => Semicolon,
        '\'' => Quote,
        '[' => BracketLeft,
        ']' => BracketRight,
        '\\' => Backslash,
        _ => return None,
    })
}

/// Every registered action's chord, parsed once, in `ACTIONS` order.
fn chords() -> &'static [Option<Chord>] {
    static CHORDS: OnceLock<Vec<Option<Chord>>> = OnceLock::new();
    CHORDS.get_or_init(|| ACTIONS.iter().map(|a| a.chord()).collect())
}

/// Runs the enabled action whose shortcut `ev` is; false (the key passes on) when none is, or
/// when its action is disabled.
pub fn dispatch_shortcut(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let physical = tx.physical_key();
    let hit = ACTIONS
        .iter()
        .zip(chords())
        .find(|(_, c)| c.is_some_and(|c| c.matches_key(ev, physical)));
    let Some((action, _)) = hit else {
        return false;
    };
    if (action.enabled)(s).is_err() {
        return false;
    }
    (action.run)(s, tx);
    true
}

#[cfg(test)]
mod tests {
    use rune::Mods;

    use super::*;

    fn ev(key: Key, f: impl FnOnce(&mut Mods)) -> KeyEvent {
        let mut mods = Mods::default();
        f(&mut mods);
        KeyEvent { key, mods }
    }

    fn chord(s: &str) -> Chord {
        Chord::parse(s).unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn every_action_is_unique_sorted_and_parses_without_shared_chords() {
        let ids: Vec<&str> = ACTIONS.iter().map(|a| a.id).collect();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(
            ids, sorted,
            "ACTIONS must be sorted by id with no duplicates"
        );
        let mut seen: Vec<(Chord, &str)> = Vec::new();
        for a in ACTIONS {
            assert!(
                !a.id.is_empty() && !a.title.is_empty(),
                "{} has no title",
                a.id
            );
            assert!(!a.section.is_empty(), "{} has no section", a.id);
            let (feature, verb) =
                a.id.split_once('.')
                    .unwrap_or_else(|| panic!("{} is not <feature>.<verb>", a.id));
            assert!(!feature.is_empty() && !verb.is_empty() && !a.id.contains('/'));
            let Some(sc) = a.shortcut else { continue };
            let c = Chord::parse(sc).unwrap_or_else(|e| panic!("{}: {e}", a.id));
            if let Some((_, other)) = seen.iter().find(|(o, _)| *o == c) {
                panic!("{} and {other} share {sc}", a.id);
            }
            for owned in ["cmd+a", "cmd+c", "cmd+v", "cmd+x", "cmd+z"] {
                assert_ne!(c, chord(owned), "{} takes a text-editing key", a.id);
            }
            seen.push((c, a.id));
        }
        assert_eq!(chords().len(), ACTIONS.len());
    }

    #[test]
    fn parse_reads_modifiers_and_keys_and_refuses_the_rest() {
        assert_eq!(
            chord("shift+cmd+b"),
            Chord {
                key: ChordKey::Char('b'),
                cmd: true,
                shift: true,
                alt: false,
                ctrl: false
            }
        );
        assert_eq!(chord("ctrl+tab").key, ChordKey::Named("tab"));
        assert_eq!(chord("cmd+K"), chord("cmd+k"));
        assert_eq!(chord("shift+cmd+b"), chord("cmd+shift+b"));
        for bad in [
            "",
            "cmd+",
            "hyper+k",
            "cmd+cmd+k",
            "cmd+nope",
            "k",
            "shift+k",
        ] {
            assert!(Chord::parse(bad).is_err(), "{bad:?} parsed");
        }
        assert!(Chord::parse("f5").is_ok());
    }

    #[test]
    fn cmd_k_matches_only_itself() {
        let k = chord("cmd+k");
        assert!(k.matches_key(&ev(Key::Command('k'), |m| m.cmd = true), None));
        assert!(!k.matches_key(
            &ev(Key::Command('k'), |m| (m.cmd, m.shift) = (true, true)),
            None
        ));
        assert!(!k.matches_key(&ev(Key::Text("k".into()), |_| {}), None));
        assert!(!k.matches_key(&ev(Key::Command('j'), |m| m.cmd = true), None));
    }

    #[test]
    fn shift_cmd_b_matches_by_physical_key_whatever_shift_types() {
        let b = chord("shift+cmd+b");
        let shifted = |key| ev(key, |m| (m.cmd, m.shift) = (true, true));
        // The logical form a US layout gives.
        assert!(b.matches_key(&shifted(Key::Command('b')), None));
        // A layout where Shift makes the key type something else: the physical key decides.
        assert!(b.matches_key(&shifted(Key::Command('∫')), Some(PhysicalKeyCode::KeyB)));
        assert!(!b.matches_key(&shifted(Key::Command('∫')), Some(PhysicalKeyCode::KeyN)));
        assert!(!b.matches_key(&shifted(Key::Command('∫')), None));
        // Without Shift it's another chord.
        assert!(!b.matches_key(
            &ev(Key::Command('b'), |m| m.cmd = true),
            Some(PhysicalKeyCode::KeyB)
        ));
    }

    #[test]
    fn ctrl_grave_matches_the_text_rune_delivers() {
        let g = chord("ctrl+`");
        assert!(g.matches_key(&ev(Key::Text("`".into()), |m| m.ctrl = true), None));
        assert!(!g.matches_key(&ev(Key::Text("`".into()), |_| {}), None));
        assert!(!g.matches_key(
            &ev(Key::Text("`".into()), |m| (m.ctrl, m.shift) = (true, true)),
            None
        ));
        if cfg!(target_os = "macos") {
            assert!(!g.matches_key(&ev(Key::Command('`'), |m| m.cmd = true), None));
        }
    }

    #[test]
    fn named_keys_and_keycaps() {
        let t = chord("shift+ctrl+tab");
        assert!(t.matches_key(&ev(Key::Tab, |m| (m.ctrl, m.shift) = (true, true)), None));
        assert!(!t.matches_key(&ev(Key::Tab, |m| m.ctrl = true), None));
        assert_eq!(chord("shift+cmd+b").keycaps(), ["⇧", "⌘", "B"]);
        assert_eq!(chord("alt+cmd+i").keycaps(), ["⌥", "⌘", "I"]);
        assert_eq!(chord("ctrl+`").keycaps(), ["⌃", "`"]);
        assert_eq!(chord("shift+ctrl+tab").keycaps(), ["⌃", "⇧", "⇥"]);
    }
}
