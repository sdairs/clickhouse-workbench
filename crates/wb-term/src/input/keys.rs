//! Key encoding: legacy xterm, and kitty's progressive enhancement (CSI u).
use super::{Key, KeyInput, KeyKind, KeyMods, KeypadKey};
use crate::snapshot::Modes;

const DISAMBIGUATE: u8 = 1;
const REPORT_EVENTS: u8 = 2;
const ALTERNATES: u8 = 4;
const ALL_AS_ESC: u8 = 8;

/// The bytes a key sends, or `None` when it sends nothing (⌘ chords, releases outside kitty's
/// event reporting, keys with no encoding).
pub fn key(k: &KeyInput, m: &Modes) -> Option<Vec<u8>> {
    if k.mods.cmd {
        return None;
    }
    let flags = m.kitty_flags & 0x0f;
    if flags & (DISAMBIGUATE | ALL_AS_ESC) != 0 {
        return kitty(k, flags, m);
    }
    if k.kind == KeyKind::Release {
        return None;
    }
    legacy(k, m)
}

/// Ctrl + a character → its C0 control, as xterm maps it.
fn ctrl_byte(c: char) -> Option<u8> {
    Some(match c {
        'a'..='z' => c as u8 - b'a' + 1,
        'A'..='Z' => c as u8 - b'A' + 1,
        '@' | ' ' | '2' | '`' => 0,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' | '~' => 0x1e,
        '_' | '7' | '-' | '/' => 0x1f,
        '?' | '8' => 0x7f,
        _ => return None,
    })
}

fn csi(body: &str) -> Vec<u8> {
    format!("\x1b[{body}").into_bytes()
}

/// `final` keys (arrows, Home/End, F1–F4): `CSI X` / `SS3 X` unmodified, `CSI 1;m X` modified.
fn letter_key(fin: char, mods: KeyMods, ss3: bool) -> Vec<u8> {
    if mods.any() {
        csi(&format!("1;{}{fin}", mods.param()))
    } else if ss3 {
        format!("\x1bO{fin}").into_bytes()
    } else {
        csi(&fin.to_string())
    }
}

fn tilde_key(n: u8, mods: KeyMods) -> Vec<u8> {
    if mods.any() {
        csi(&format!("{n};{}~", mods.param()))
    } else {
        csi(&format!("{n}~"))
    }
}

fn f_tilde(n: u8) -> Option<u8> {
    Some(match n {
        5 => 15,
        6 => 17,
        7 => 18,
        8 => 19,
        9 => 20,
        10 => 21,
        11 => 23,
        12 => 24,
        _ => return None,
    })
}

fn with_meta(alt: bool, mut bytes: Vec<u8>) -> Vec<u8> {
    if alt {
        bytes.insert(0, 0x1b);
    }
    bytes
}

fn legacy(k: &KeyInput, m: &Modes) -> Option<Vec<u8>> {
    let mods = k.mods;
    let meta = mods.alt && k.option_as_meta;
    Some(match &k.key {
        Key::Text(t) => return legacy_text(t, k, meta),
        Key::Enter => with_meta(meta, vec![b'\r']),
        Key::Tab if mods.shift => with_meta(meta, csi("Z")),
        Key::Tab => with_meta(meta, vec![b'\t']),
        Key::Backspace if mods.ctrl => with_meta(meta, vec![0x08]),
        Key::Backspace => with_meta(meta, vec![0x7f]),
        Key::Escape => with_meta(meta, vec![0x1b]),
        Key::Up => letter_key('A', mods, m.app_cursor),
        Key::Down => letter_key('B', mods, m.app_cursor),
        Key::Right => letter_key('C', mods, m.app_cursor),
        Key::Left => letter_key('D', mods, m.app_cursor),
        Key::Home => letter_key('H', mods, m.app_cursor),
        Key::End => letter_key('F', mods, m.app_cursor),
        Key::Insert => tilde_key(2, mods),
        Key::Delete => tilde_key(3, mods),
        Key::PageUp => tilde_key(5, mods),
        Key::PageDown => tilde_key(6, mods),
        Key::F(n @ 1..=4) => letter_key((b'P' + n - 1) as char, mods, true),
        Key::F(n) => tilde_key(f_tilde(*n)?, mods),
        Key::Keypad(kp) => return legacy_keypad(*kp, k, m),
    })
}

fn legacy_text(t: &str, k: &KeyInput, meta: bool) -> Option<Vec<u8>> {
    let mods = k.mods;
    let single = {
        let mut c = t.chars();
        c.next().filter(|_| c.next().is_none())
    };
    // Already a control character (some layouts report Ctrl-letters that way).
    if let Some(c) = single
        && (c as u32) < 0x20
    {
        return Some(with_meta(meta, vec![c as u8]));
    }
    if mods.ctrl {
        let base = k.base.or(single)?;
        if let Some(b) = ctrl_byte(base) {
            return Some(with_meta(meta, vec![b]));
        }
    }
    if meta {
        let c = match k.base {
            Some(b) if mods.shift && b.is_alphabetic() => b.to_uppercase().next().unwrap_or(b),
            Some(b) if !mods.shift => b,
            _ => single.or(k.base)?,
        };
        let mut out = vec![0x1b];
        out.extend(c.to_string().into_bytes());
        return Some(out);
    }
    if t.is_empty() {
        return None;
    }
    Some(t.as_bytes().to_vec())
}

fn keypad_char(kp: KeypadKey) -> char {
    match kp {
        KeypadKey::Digit(d) => (b'0' + d.min(9)) as char,
        KeypadKey::Decimal => '.',
        KeypadKey::Divide => '/',
        KeypadKey::Multiply => '*',
        KeypadKey::Subtract => '-',
        KeypadKey::Add => '+',
        KeypadKey::Enter => '\r',
        KeypadKey::Equal => '=',
    }
}

fn legacy_keypad(kp: KeypadKey, k: &KeyInput, m: &Modes) -> Option<Vec<u8>> {
    if m.app_keypad && !k.mods.any() {
        let fin = match kp {
            KeypadKey::Digit(d) => (b'p' + d.min(9)) as char,
            KeypadKey::Decimal => 'n',
            KeypadKey::Divide => 'o',
            KeypadKey::Multiply => 'j',
            KeypadKey::Subtract => 'm',
            KeypadKey::Add => 'k',
            KeypadKey::Enter => 'M',
            KeypadKey::Equal => 'X',
        };
        return Some(format!("\x1bO{fin}").into_bytes());
    }
    let c = keypad_char(kp);
    let sub = KeyInput {
        key: Key::Text(c.to_string()),
        base: Some(c),
        ..k.clone()
    };
    if kp == KeypadKey::Enter {
        return legacy(
            &KeyInput {
                key: Key::Enter,
                ..sub
            },
            m,
        );
    }
    legacy(&sub, m)
}

/// Kitty's keypad code points (`KP_0` = 57399 …).
fn kitty_keypad(kp: KeypadKey) -> u32 {
    match kp {
        KeypadKey::Digit(d) => 57399 + d.min(9) as u32,
        KeypadKey::Decimal => 57409,
        KeypadKey::Divide => 57410,
        KeypadKey::Multiply => 57411,
        KeypadKey::Subtract => 57412,
        KeypadKey::Add => 57413,
        KeypadKey::Enter => 57414,
        KeypadKey::Equal => 57415,
    }
}

/// `;mods[:event]`, omitted when both are default.
fn kitty_mods(mods: KeyMods, event: u8) -> String {
    match (mods.param(), event) {
        (1, 1) => String::new(),
        (p, 1) => format!(";{p}"),
        (p, e) => format!(";{p}:{e}"),
    }
}

fn kitty(k: &KeyInput, flags: u8, m: &Modes) -> Option<Vec<u8>> {
    let report = flags & REPORT_EVENTS != 0;
    let all = flags & ALL_AS_ESC != 0;
    let event = match k.kind {
        KeyKind::Press => 1,
        KeyKind::Repeat if report => 2,
        KeyKind::Repeat => 1,
        KeyKind::Release if report => 3,
        KeyKind::Release => return None,
    };
    let mods = KeyMods {
        cmd: false,
        ..k.mods
    };
    let tail = kitty_mods(mods, event);
    let csi_u = |code: u32, alt: &str| csi(&format!("{code}{alt}{tail}u"));
    match &k.key {
        Key::Text(t) => {
            let mut chars = t.chars();
            let first = chars.next();
            let single = first.filter(|_| chars.next().is_none());
            let plain = !mods.ctrl && !mods.alt;
            if plain && !all {
                // Text keys type text; their releases are reported only with "all keys".
                return (event != 3 && !t.is_empty()).then(|| t.as_bytes().to_vec());
            }
            let base = k
                .base
                .or(single.map(|c| c.to_lowercase().next().unwrap_or(c)))?;
            let mut alt = String::new();
            if flags & ALTERNATES != 0
                && mods.shift
                && let Some(s) = single
                && s != base
            {
                alt = format!(":{}", s as u32);
            }
            Some(csi_u(base as u32, &alt))
        }
        Key::Enter | Key::Tab | Key::Backspace => {
            let code = match k.key {
                Key::Enter => 13,
                Key::Tab => 9,
                _ => 127,
            };
            if !all && !mods.any() {
                return (event != 3).then(|| legacy(k, m)).flatten();
            }
            Some(csi_u(code, ""))
        }
        Key::Escape => Some(csi_u(27, "")),
        Key::Up | Key::Down | Key::Right | Key::Left | Key::Home | Key::End => {
            let fin = match k.key {
                Key::Up => 'A',
                Key::Down => 'B',
                Key::Right => 'C',
                Key::Left => 'D',
                Key::Home => 'H',
                _ => 'F',
            };
            if tail.is_empty() {
                return Some(letter_key(fin, KeyMods::NONE, m.app_cursor));
            }
            Some(csi(&format!("1{tail}{fin}")))
        }
        Key::Insert | Key::Delete | Key::PageUp | Key::PageDown => {
            let n = match k.key {
                Key::Insert => 2,
                Key::Delete => 3,
                Key::PageUp => 5,
                _ => 6,
            };
            Some(csi(&format!("{n}{tail}~")))
        }
        Key::F(3) => Some(csi(&format!("13{tail}~"))),
        Key::F(n @ (1 | 2 | 4)) => {
            let fin = (b'P' + n - 1) as char;
            if tail.is_empty() {
                return Some(format!("\x1bO{fin}").into_bytes());
            }
            Some(csi(&format!("1{tail}{fin}")))
        }
        Key::F(n) => Some(csi(&format!("{}{tail}~", f_tilde(*n)?))),
        Key::Keypad(kp) => Some(csi_u(kitty_keypad(*kp), "")),
    }
}
