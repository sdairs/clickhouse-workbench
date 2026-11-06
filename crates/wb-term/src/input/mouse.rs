//! Mouse reporting: modes 1000/1002/1003, SGR (1006) or X10 bytes, and alternate scroll (1007).
use super::{MouseButton, MouseInput, MouseKind, WheelDir};
use crate::snapshot::{Modes, MouseMode};

/// The bytes a mouse event sends, or `None` when the view should handle it itself (selection,
/// scrolling the history, or Shift held to bypass reporting).
pub fn mouse(e: &MouseInput, m: &Modes) -> Option<Vec<u8>> {
    if m.mouse == MouseMode::None {
        return alternate_scroll(e, m);
    }
    if e.mods.shift {
        return None;
    }
    let button = |b: MouseButton| match b {
        MouseButton::Left => 0u16,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
    };
    let (code, release, repeat) = match e.kind {
        MouseKind::Press(b) => (button(b), false, 1),
        MouseKind::Release(b) => (button(b), true, 1),
        MouseKind::Move(held) => {
            let allowed = match m.mouse {
                MouseMode::Motion => true,
                MouseMode::Drag => held.is_some(),
                _ => false,
            };
            if !allowed {
                return None;
            }
            (32 + held.map(button).unwrap_or(3), false, 1)
        }
        MouseKind::Wheel { dir, lines } => {
            let c = match dir {
                WheelDir::Up => 64,
                WheelDir::Down => 65,
                WheelDir::Left => 66,
                WheelDir::Right => 67,
            };
            (c, false, lines.max(1))
        }
    };
    let code = code + 4 * e.mods.shift as u16 + 8 * e.mods.alt as u16 + 16 * e.mods.ctrl as u16;
    let one = if m.sgr_mouse {
        let fin = if release { 'm' } else { 'M' };
        format!("\x1b[<{code};{};{}{fin}", e.col + 1, e.row + 1).into_bytes()
    } else {
        // X10/normal: one byte per coordinate, so columns and rows past 222 can't be sent.
        if e.col + 1 > 222 || e.row + 1 > 222 {
            return None;
        }
        let code = if release { 3 + (code & !3) } else { code };
        vec![
            0x1b,
            b'[',
            b'M',
            32 + code as u8,
            32 + (e.col + 1) as u8,
            32 + (e.row + 1) as u8,
        ]
    };
    Some(one.repeat(repeat as usize))
}

/// In the alt screen with 1007 on and no reporting, the wheel sends arrow keys.
fn alternate_scroll(e: &MouseInput, m: &Modes) -> Option<Vec<u8>> {
    let MouseKind::Wheel { dir, lines } = e.kind else {
        return None;
    };
    if !(m.alt_screen && m.alternate_scroll) {
        return None;
    }
    let fin = match dir {
        WheelDir::Up => b'A',
        WheelDir::Down => b'B',
        _ => return None,
    };
    let one = [0x1b, if m.app_cursor { b'O' } else { b'[' }, fin];
    Some(one.repeat(lines.max(1) as usize))
}
