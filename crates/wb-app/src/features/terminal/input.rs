//! Rune input → the terminal: keys (logical and physical), the pointer (selection or mouse
//! reporting), the wheel (history or reporting), the clipboard and the context menu.
//!
//! Key routing (02-ux "Navigation and keys"): while the view is focused it takes every key
//! except the chords the app reserves (⌘K, ⌘T, ⌘W, ⌘1…⌘9, ⇧⌘B, ⌥⌘I, ⌃\`, and every other ⌘
//! chord but ⌘C, ⌘V and ⌘A, which are the terminal's): those return false and go on to the
//! shell's `on_key`. Keys Rune's focus routing would otherwise take (Tab, Shift-Tab, Escape,
//! Return, arrows, Page Up/Down, Home/End, the keypad in application mode) are claimed in
//! `on_physical_input`, ahead of focus navigation and modals; the same keys arriving as
//! logical keys (scripts, `Runtime::key`) are encoded by `on_key`.

use rune::{Drag, Key, KeyEvent, Mods, Phase, PhysicalInput, PhysicalKeyCode, PointerEvent, Tx};
use wb_term::input::{
    self as enc, Key as TKey, KeyInput, KeyKind, KeyMods, KeypadKey, MouseButton, MouseInput,
    MouseKind, WheelDir,
};
use wb_term::{BufPoint, MouseMode, SelKind, Selection, TermSize};

use super::grid_view::{self, PAD};
use super::metrics::{self, Metrics};
use super::{Gesture, TermView};
use crate::state::AppState;

fn mods(m: Mods) -> KeyMods {
    KeyMods {
        shift: m.shift,
        ctrl: m.ctrl,
        alt: m.alt,
        cmd: m.cmd,
    }
}

/// The chords that belong to the app even while the terminal is focused.
pub fn reserved(ev: &KeyEvent) -> bool {
    if ev.mods.cmd {
        let own = ['c', 'v', 'a']
            .iter()
            .any(|&c| ev.is_command(c) && !ev.mods.shift && !ev.mods.alt);
        return !own;
    }
    // ⌃` toggles the dock.
    ev.mods.ctrl && matches!(&ev.key, Key::Text(t) if t == "`")
}

/// A Rune logical key as the encoder's key; `None` for keys a terminal doesn't send.
pub fn convert(ev: &KeyEvent, base: Option<char>, option_as_meta: bool) -> Option<KeyInput> {
    let key = match &ev.key {
        // A layout that reports a Ctrl-letter as the C0 control itself is encoded as is.
        Key::Text(t) => TKey::Text(t.clone()),
        Key::Enter => TKey::Enter,
        Key::Tab => TKey::Tab,
        Key::Backspace => TKey::Backspace,
        Key::Escape => TKey::Escape,
        Key::Up => TKey::Up,
        Key::Down => TKey::Down,
        Key::Left => TKey::Left,
        Key::Right => TKey::Right,
        Key::Home => TKey::Home,
        Key::End => TKey::End,
        Key::PageUp => TKey::PageUp,
        Key::PageDown => TKey::PageDown,
        Key::Insert => TKey::Insert,
        Key::Delete => TKey::Delete,
        Key::Function(n) if (1..=12).contains(n) => TKey::F(*n),
        _ => return None,
    };
    let mut k = KeyInput::new(key, mods(ev.mods));
    if let Some(b) = base {
        k.base = Some(b);
    }
    k.option_as_meta = option_as_meta;
    Some(k)
}

/// The physical keys the view claims ahead of focus navigation, as the encoder's keys.
fn physical_key(code: PhysicalKeyCode, app_keypad: bool) -> Option<TKey> {
    use PhysicalKeyCode as C;
    Some(match code {
        C::Tab => TKey::Tab,
        C::Escape => TKey::Escape,
        C::Enter => TKey::Enter,
        C::ArrowUp => TKey::Up,
        C::ArrowDown => TKey::Down,
        C::ArrowLeft => TKey::Left,
        C::ArrowRight => TKey::Right,
        C::PageUp => TKey::PageUp,
        C::PageDown => TKey::PageDown,
        C::Home => TKey::Home,
        C::End => TKey::End,
        _ if !app_keypad => return None,
        C::NumpadEnter => TKey::Keypad(KeypadKey::Enter),
        C::NumpadDecimal => TKey::Keypad(KeypadKey::Decimal),
        C::NumpadDivide => TKey::Keypad(KeypadKey::Divide),
        C::NumpadMultiply => TKey::Keypad(KeypadKey::Multiply),
        C::NumpadSubtract => TKey::Keypad(KeypadKey::Subtract),
        C::NumpadAdd => TKey::Keypad(KeypadKey::Add),
        C::NumpadEqual => TKey::Keypad(KeypadKey::Equal),
        C::Numpad0 => TKey::Keypad(KeypadKey::Digit(0)),
        C::Numpad1 => TKey::Keypad(KeypadKey::Digit(1)),
        C::Numpad2 => TKey::Keypad(KeypadKey::Digit(2)),
        C::Numpad3 => TKey::Keypad(KeypadKey::Digit(3)),
        C::Numpad4 => TKey::Keypad(KeypadKey::Digit(4)),
        C::Numpad5 => TKey::Keypad(KeypadKey::Digit(5)),
        C::Numpad6 => TKey::Keypad(KeypadKey::Digit(6)),
        C::Numpad7 => TKey::Keypad(KeypadKey::Digit(7)),
        C::Numpad8 => TKey::Keypad(KeypadKey::Digit(8)),
        C::Numpad9 => TKey::Keypad(KeypadKey::Digit(9)),
        _ => return None,
    })
}

/// Writes focus in/out reports (mode 1004) when focus changes.
fn set_focus(v: &mut TermView, focused: bool) {
    if v.focused != focused {
        v.focused = focused;
        if let Some(b) = enc::focus(focused, &v.snap.modes) {
            v.write(b);
        }
    }
}

/// The view's `on_key`.
pub fn on_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let meta = s.terminal.option_as_meta;
    let Some(v) = s.terminal.view_mut() else {
        return false;
    };
    set_focus(v, true);
    if let Some(taken) = super::dock::terminal_chord(s, ev, tx) {
        return taken;
    }
    if reserved(ev) {
        return false;
    }
    if ev.mods.cmd {
        if ev.is_command('c') {
            copy(s, tx);
        } else if ev.is_command('v') {
            paste(tx);
        } else if ev.is_command('a') {
            select_all(s);
        }
        return true;
    }
    let Some(k) = convert(ev, tx.key_base(), meta) else {
        return false;
    };
    crate::features::agents::keystroke(s);
    let Some(v) = s.terminal.view_mut() else {
        return false;
    };
    let k = KeyInput {
        kind: if tx.key_repeat() {
            KeyKind::Repeat
        } else {
            KeyKind::Press
        },
        ..k
    };
    match enc::key(&k, &v.snap.modes) {
        Some(bytes) => {
            v.write(bytes);
            true
        }
        None => false,
    }
}

/// The view's `on_physical_input`: the navigation keys, before Rune's focus routing.
pub fn on_physical(s: &mut AppState, ev: &PhysicalInput, _tx: &mut Tx) -> bool {
    let Some(v) = s.terminal.view_mut() else {
        return false;
    };
    match *ev {
        PhysicalInput::FocusLost => {
            set_focus(v, false);
            v.gesture = None;
            super::links::clear_hover(s);
            false
        }
        PhysicalInput::Modifiers(m) => {
            // ⌘ released: the hover goes (the links poll commits it).
            if !m.cmd {
                super::links::clear_hover(s);
            }
            false
        }
        PhysicalInput::Key {
            key,
            mods: m,
            pressed: true,
            repeat,
            ..
        } => {
            if m.cmd {
                return false;
            }
            // Return and Escape finish an open IME composition, not the terminal's line.
            if v.preedit.is_some()
                && matches!(key, PhysicalKeyCode::Enter | PhysicalKeyCode::Escape)
            {
                return false;
            }
            let Some(tk) = physical_key(key, v.snap.modes.app_keypad) else {
                return false;
            };
            let k = KeyInput {
                kind: if repeat {
                    KeyKind::Repeat
                } else {
                    KeyKind::Press
                },
                ..KeyInput::new(tk, mods(m))
            };
            set_focus(v, true);
            match enc::key(&k, &v.snap.modes) {
                Some(bytes) => {
                    v.write(bytes);
                    true
                }
                None => false,
            }
        }
        _ => false,
    }
}

/// The grid cell under a point in the view's own coordinates.
fn cell(v: &TermView, m: Metrics, x: f32, y: f32) -> (u16, u16) {
    m.cell_at(x - PAD, y - PAD, v.snap.size.cols, v.snap.size.rows)
}

fn reporting(v: &TermView, shift: bool) -> bool {
    v.snap.modes.mouse != MouseMode::None && !shift
}

fn report(v: &mut TermView, kind: MouseKind, at: (u16, u16), m: Mods) {
    let e = MouseInput {
        kind,
        col: at.0,
        row: at.1,
        mods: mods(m),
    };
    if let Some(b) = enc::mouse(&e, &v.snap.modes) {
        v.write(b);
    }
}

/// The view's `on_drag`: selection (cells, words on a double click, lines on a triple, a block
/// with ⌥, extend with ⇧), or mouse reports when the application asked for them (⇧ bypasses).
pub fn on_drag(s: &mut AppState, d: &mut Drag, tx: &mut Tx) {
    let Some(v) = s.terminal.view_mut() else {
        return;
    };
    let m = metrics::current();
    let mods = tx.mods();
    let at = cell(v, m, d.x, d.y);
    let point = BufPoint::from_viewport(at.1, at.0, v.snap.display_offset);
    match d.phase {
        Phase::Down => {
            set_focus(v, true);
            // ⌘-click opens a link; a plain click never does (it may be the app's mouse).
            if mods.cmd
                && let Some(span) = super::links::link_at(s, at.1, at.0)
            {
                if let Some(v) = s.terminal.view_mut() {
                    v.gesture = None;
                }
                super::links::open(s, &span, tx);
                return;
            }
            let Some(v) = s.terminal.view_mut() else {
                return;
            };
            if reporting(v, mods.shift) {
                report(v, MouseKind::Press(MouseButton::Left), at, mods);
                v.gesture = Some(Gesture::Report { last: at });
                return;
            }
            let kind = if mods.alt {
                SelKind::Block
            } else {
                match d.clicks {
                    0 | 1 => SelKind::Cells,
                    2 => SelKind::Words,
                    _ => SelKind::Lines,
                }
            };
            // ⇧-click extends the selection from its anchor.
            let existing = v.snap.selection.filter(|_| mods.shift);
            let anchor = match (existing, v.gesture) {
                (Some(r), _) => {
                    if point < r.start {
                        r.end
                    } else {
                        r.start
                    }
                }
                _ => point,
            };
            v.gesture = Some(Gesture::Select {
                anchor,
                kind,
                moved: existing.is_some() || kind != SelKind::Cells,
            });
            if existing.is_some() || kind != SelKind::Cells {
                v.set_selection(Some(Selection::new(kind, anchor, point)));
            } else {
                v.set_selection(None);
            }
        }
        Phase::Move => match v.gesture {
            Some(Gesture::Report { last }) if last != at => {
                if v.snap.modes.mouse != MouseMode::Click {
                    report(v, MouseKind::Move(Some(MouseButton::Left)), at, mods);
                }
                v.gesture = Some(Gesture::Report { last: at });
            }
            Some(Gesture::Select { anchor, kind, .. })
                if anchor != point || kind != SelKind::Cells =>
            {
                v.gesture = Some(Gesture::Select {
                    anchor,
                    kind,
                    moved: true,
                });
                v.set_selection(Some(Selection::new(kind, anchor, point)));
            }
            _ => {}
        },
        Phase::Up => {
            if let Some(Gesture::Report { .. }) = v.gesture {
                report(v, MouseKind::Release(MouseButton::Left), at, mods);
            }
            v.gesture = None;
        }
    }
}

/// Motion with no button held: mode 1003 reports, and with ⌘ held the link under the pointer
/// is underlined (`terminal/link-hover`). Commits only when the hovered link changes.
pub fn on_pointer_move(s: &mut AppState, p: PointerEvent, tx: &mut Tx) {
    let Some(v) = s.terminal.view_mut() else {
        return;
    };
    let at = cell(v, metrics::current(), p.x, p.y);
    if v.snap.modes.mouse == MouseMode::Motion && v.gesture.is_none() {
        report(v, MouseKind::Move(None), at, tx.mods());
    }
    let cmd = tx.mods().cmd;
    // With ⌘ held a press may open a link in this same frame: never downgrade its commit.
    if !super::links::hover(s, at.1, at.0, cmd) && !cmd {
        tx.live_only();
    }
}

/// Right-click: reported to an application that asked for the mouse, else the context menu.
pub fn on_secondary(s: &mut AppState, p: PointerEvent, tx: &mut Tx) {
    let Some(v) = s.terminal.view_mut() else {
        return;
    };
    let mods = tx.mods();
    if reporting(v, mods.shift) {
        let at = cell(v, metrics::current(), p.x, p.y);
        report(v, MouseKind::Press(MouseButton::Right), at, mods);
        report(v, MouseKind::Release(MouseButton::Right), at, mods);
        return;
    }
    let menu = grid_view::context_menu(v.snap.selection.is_some());
    tx.popup_menu(menu, p.window(), |s: &mut AppState, picked, tx| {
        grid_view::pick(s, picked, tx)
    });
}

/// The wheel: whole lines (fractions accumulate). Reported to an application that asked for
/// the mouse, arrows in an alt screen with 1007, else the viewport scrolls the history.
pub fn on_wheel(s: &mut AppState, e: rune::WheelEvent, _tx: &mut Tx) -> bool {
    let Some(v) = s.terminal.view_mut() else {
        return false;
    };
    let m = metrics::current();
    v.wheel_acc += e.dy / m.cell_h;
    let lines = v.wheel_acc.trunc();
    v.wheel_acc -= lines;
    let n = lines as i32;
    if n == 0 {
        return true;
    }
    let at = cell(v, m, e.x, e.y);
    let input = MouseInput {
        kind: MouseKind::Wheel {
            dir: if n > 0 { WheelDir::Up } else { WheelDir::Down },
            lines: n.unsigned_abs().min(u16::MAX as u32) as u16,
        },
        col: at.0,
        row: at.1,
        mods: mods(e.mods),
    };
    if !(e.mods.shift && v.snap.modes.mouse != MouseMode::None)
        && let Some(bytes) = enc::mouse(&input, &v.snap.modes)
    {
        v.write(bytes);
        return true;
    }
    v.session.with_backend(|b| b.scroll_viewport(n));
    true
}

/// The view's laid-out size decides the grid's columns and rows (a replay keeps its own).
pub fn on_layout(s: &mut AppState, r: [f32; 4], _tx: &mut Tx) {
    let Some(v) = s.terminal.view_mut() else {
        return;
    };
    let m = metrics::current();
    // The grid sits inside the padding; the exit line takes a row of its own.
    let reserve = if v.exit.is_some() { 24.0 } else { 0.0 };
    let (cols, rows) = m.fit(r[2] - 2.0 * PAD, r[3] - 2.0 * PAD - reserve);
    let size = TermSize {
        cols,
        rows,
        cell_w_px: m.cell_w.round() as u16,
        cell_h_px: m.cell_h.round() as u16,
    };
    if (size.cols, size.rows) != (v.size.cols, v.size.rows) {
        v.resize(size);
    }
}

/// ⌘C: the selection's text (trailing spaces trimmed, wrapped lines joined).
pub fn copy(s: &mut AppState, tx: &mut Tx) {
    if let Some(text) = s
        .terminal
        .view()
        .and_then(|v| v.session.with_backend(|b| b.selection_text()))
        .filter(|t| !t.is_empty())
    {
        tx.copy(text);
    }
}

/// ⌘V: the clipboard's text, bracketed when the application set mode 2004.
pub fn paste(tx: &mut Tx) {
    tx.read_clipboard(|s: &mut AppState, content, _| {
        if let Some(v) = s.terminal.view_mut()
            && !content.text().is_empty()
        {
            let bytes = enc::paste(content.text(), &v.snap.modes);
            v.write(bytes);
        }
    });
}

/// ⌘A: the whole buffer, history included.
pub fn select_all(s: &mut AppState) {
    if let Some(v) = s.terminal.view_mut() {
        let (cols, rows) = (v.snap.size.cols, v.snap.size.rows);
        let sel = Selection::new(
            SelKind::Lines,
            BufPoint::new(-(v.snap.history_len as i64), 0),
            BufPoint::new(rows as i64 - 1, cols.saturating_sub(1)),
        );
        v.set_selection(Some(sel));
    }
}

/// Clear: the screen (and the shell asked to redraw its prompt); with `scrollback`, only
/// the history.
pub fn clear(s: &mut AppState, scrollback: bool) {
    let Some(v) = s.terminal.view_mut() else {
        return;
    };
    v.session.with_backend(|b| {
        b.clear_scrollback();
        if !scrollback {
            b.feed(b"\x1b[H\x1b[2J");
        }
    });
    if !scrollback && v.is_live() {
        // Ctrl-L: shells redraw the prompt on the cleared screen.
        v.write(vec![0x0c]);
    }
}
