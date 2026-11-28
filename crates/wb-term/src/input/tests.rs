//! Reference tables: expected bytes are what xterm (legacy, `modifyOtherKeys` off) and kitty
//! (keyboard protocol, docs "Progressive enhancement") send for the same key.
use super::*;
use crate::snapshot::{Modes, MouseMode};

const N: KeyMods = KeyMods::NONE;
const S: KeyMods = KeyMods::SHIFT;
const C: KeyMods = KeyMods::CTRL;
const A: KeyMods = KeyMods::ALT;
const CS: KeyMods = KeyMods {
    ctrl: true,
    shift: true,
    ..KeyMods::NONE
};
const CA: KeyMods = KeyMods {
    ctrl: true,
    alt: true,
    ..KeyMods::NONE
};
const AS: KeyMods = KeyMods {
    alt: true,
    shift: true,
    ..KeyMods::NONE
};
const CMD: KeyMods = KeyMods {
    cmd: true,
    ..KeyMods::NONE
};

fn t(s: &str, m: KeyMods) -> KeyInput {
    KeyInput::text(s, m)
}
fn k(key: Key, m: KeyMods) -> KeyInput {
    KeyInput::new(key, m)
}
fn with_base(s: &str, base: char, m: KeyMods) -> KeyInput {
    KeyInput {
        base: Some(base),
        ..KeyInput::text(s, m)
    }
}
fn kind(mut i: KeyInput, kind: KeyKind) -> KeyInput {
    i.kind = kind;
    i
}
fn modes(f: impl FnOnce(&mut Modes)) -> Modes {
    let mut m = Modes {
        alternate_scroll: true,
        ..Modes::default()
    };
    f(&mut m);
    m
}

fn check(cases: &[(KeyInput, &str)], m: &Modes, label: &str) {
    for (i, (input, want)) in cases.iter().enumerate() {
        let got = key(input, m).map(|b| String::from_utf8_lossy(&b).into_owned());
        let want = if *want == NONE {
            None
        } else {
            Some(want.to_string())
        };
        assert_eq!(got, want, "{label} case {i}: {input:?}");
    }
}

const NONE: &str = "<none>";

#[test]
fn legacy_keys() {
    let m = modes(|_| {});
    let kp = |d| k(Key::Keypad(KeypadKey::Digit(d)), N);
    let cases = [
        (t("a", N), "a"),
        (t("A", S), "A"),
        (t("é", N), "é"),
        (t("日", N), "日"),
        (t(" ", N), " "),
        (t("c", C), "\x03"),
        (t("a", C), "\x01"),
        (t("z", C), "\x1a"),
        (with_base("C", 'c', CS), "\x03"),
        (t(" ", C), "\x00"),
        (t("[", C), "\x1b"),
        (t("\\", C), "\x1c"),
        (t("]", C), "\x1d"),
        (t("/", C), "\x1f"),
        (t("2", C), "\x00"),
        (t("6", C), "\x1e"),
        (t("8", C), "\x7f"),
        (with_base("∫", 'b', A), "\x1bb"),
        (with_base("ı", 'b', AS), "\x1bB"),
        (
            KeyInput {
                option_as_meta: false,
                ..with_base("∫", 'b', A)
            },
            "∫",
        ),
        (t("c", CA), "\x1b\x03"),
        (t("\u{3}", C), "\x03"),
        (k(Key::Enter, N), "\r"),
        (k(Key::Enter, A), "\x1b\r"),
        (k(Key::Tab, N), "\t"),
        (k(Key::Tab, S), "\x1b[Z"),
        (k(Key::Backspace, N), "\x7f"),
        (k(Key::Backspace, C), "\x08"),
        (k(Key::Backspace, A), "\x1b\x7f"),
        (k(Key::Escape, N), "\x1b"),
        (k(Key::Up, N), "\x1b[A"),
        (k(Key::Down, N), "\x1b[B"),
        (k(Key::Right, N), "\x1b[C"),
        (k(Key::Left, N), "\x1b[D"),
        (k(Key::Home, N), "\x1b[H"),
        (k(Key::End, N), "\x1b[F"),
        (k(Key::Up, S), "\x1b[1;2A"),
        (k(Key::Left, A), "\x1b[1;3D"),
        (k(Key::Right, C), "\x1b[1;5C"),
        (k(Key::Up, CS), "\x1b[1;6A"),
        (k(Key::Insert, N), "\x1b[2~"),
        (k(Key::Delete, N), "\x1b[3~"),
        (k(Key::PageUp, N), "\x1b[5~"),
        (k(Key::PageDown, N), "\x1b[6~"),
        (k(Key::PageUp, S), "\x1b[5;2~"),
        (k(Key::Delete, C), "\x1b[3;5~"),
        (k(Key::F(1), N), "\x1bOP"),
        (k(Key::F(4), N), "\x1bOS"),
        (k(Key::F(5), N), "\x1b[15~"),
        (k(Key::F(11), N), "\x1b[23~"),
        (k(Key::F(12), N), "\x1b[24~"),
        (k(Key::F(1), S), "\x1b[1;2P"),
        (k(Key::F(5), C), "\x1b[15;5~"),
        (k(Key::F(13), N), NONE),
        (t("c", CMD), NONE),
        (kind(t("a", N), KeyKind::Release), NONE),
        (kind(t("a", N), KeyKind::Repeat), "a"),
        (kp(1), "1"),
        (k(Key::Keypad(KeypadKey::Enter), N), "\r"),
        (k(Key::Keypad(KeypadKey::Add), N), "+"),
    ];
    assert!(cases.len() >= 60, "the legacy table alone covers 60 keys");
    check(&cases, &m, "legacy");
}

#[test]
fn decckm_and_keypad_application_modes() {
    let m = modes(|m| {
        m.app_cursor = true;
        m.app_keypad = true;
    });
    let cases = [
        (k(Key::Up, N), "\x1bOA"),
        (k(Key::Down, N), "\x1bOB"),
        (k(Key::Right, N), "\x1bOC"),
        (k(Key::Left, N), "\x1bOD"),
        (k(Key::Home, N), "\x1bOH"),
        (k(Key::End, N), "\x1bOF"),
        (k(Key::Up, C), "\x1b[1;5A"),
        (k(Key::Keypad(KeypadKey::Digit(0)), N), "\x1bOp"),
        (k(Key::Keypad(KeypadKey::Digit(9)), N), "\x1bOy"),
        (k(Key::Keypad(KeypadKey::Enter), N), "\x1bOM"),
        (k(Key::Keypad(KeypadKey::Add), N), "\x1bOk"),
        (k(Key::Keypad(KeypadKey::Decimal), N), "\x1bOn"),
        (k(Key::PageUp, N), "\x1b[5~"),
    ];
    check(&cases, &m, "decckm");
}

#[test]
fn kitty_flag_1_disambiguate() {
    let m = modes(|m| m.kitty_flags = 1);
    let cases = [
        (t("a", N), "a"),
        (t("A", S), "A"),
        (t("c", C), "\x1b[99;5u"),
        (with_base("∫", 'b', A), "\x1b[98;3u"),
        (with_base("A", 'a', CS), "\x1b[97;6u"),
        (k(Key::Escape, N), "\x1b[27u"),
        (k(Key::Enter, N), "\r"),
        (k(Key::Enter, S), "\x1b[13;2u"),
        (k(Key::Tab, N), "\t"),
        (k(Key::Tab, S), "\x1b[9;2u"),
        (k(Key::Backspace, N), "\x7f"),
        (k(Key::Backspace, C), "\x1b[127;5u"),
        (k(Key::Up, N), "\x1b[A"),
        (k(Key::Up, C), "\x1b[1;5A"),
        (k(Key::F(1), N), "\x1bOP"),
        (k(Key::F(3), N), "\x1b[13~"),
        (k(Key::F(5), A), "\x1b[15;3~"),
        (k(Key::Keypad(KeypadKey::Digit(1)), N), "\x1b[57400u"),
        (kind(t("a", N), KeyKind::Release), NONE),
        (kind(t("c", C), KeyKind::Release), NONE),
    ];
    check(&cases, &m, "kitty 1");
}

#[test]
fn kitty_flag_3_report_events() {
    let m = modes(|m| m.kitty_flags = 3);
    let cases = [
        (t("c", C), "\x1b[99;5u"),
        (kind(t("c", C), KeyKind::Repeat), "\x1b[99;5:2u"),
        (kind(t("c", C), KeyKind::Release), "\x1b[99;5:3u"),
        (kind(t("a", N), KeyKind::Release), NONE),
        (kind(k(Key::Escape, N), KeyKind::Release), "\x1b[27;1:3u"),
        (kind(k(Key::Up, N), KeyKind::Release), "\x1b[1;1:3A"),
        (kind(k(Key::Enter, N), KeyKind::Release), NONE),
        (kind(k(Key::Delete, N), KeyKind::Repeat), "\x1b[3;1:2~"),
    ];
    check(&cases, &m, "kitty 3");
}

#[test]
fn kitty_flag_15_all_keys() {
    let m = modes(|m| m.kitty_flags = 15);
    let cases = [
        (t("a", N), "\x1b[97u"),
        (t("A", S), "\x1b[97:65;2u"),
        (with_base("!", '1', S), "\x1b[49:33;2u"),
        (kind(t("a", N), KeyKind::Release), "\x1b[97;1:3u"),
        (kind(t("a", N), KeyKind::Repeat), "\x1b[97;1:2u"),
        (t(" ", N), "\x1b[32u"),
        (k(Key::Enter, N), "\x1b[13u"),
        (kind(k(Key::Enter, N), KeyKind::Release), "\x1b[13;1:3u"),
        (k(Key::Tab, N), "\x1b[9u"),
        (k(Key::Backspace, N), "\x1b[127u"),
        (t("c", C), "\x1b[99;5u"),
        (k(Key::Escape, N), "\x1b[27u"),
        (t("c", CMD), NONE),
    ];
    check(&cases, &m, "kitty 15");
}

fn me(kind: MouseKind, col: u16, row: u16, mods: KeyMods) -> MouseInput {
    MouseInput {
        kind,
        col,
        row,
        mods,
    }
}

fn mcheck(cases: &[(MouseInput, &str)], m: &Modes, label: &str) {
    for (i, (input, want)) in cases.iter().enumerate() {
        let got = mouse(input, m).map(|b| String::from_utf8_lossy(&b).into_owned());
        let want = if *want == NONE {
            None
        } else {
            Some(want.to_string())
        };
        assert_eq!(got, want, "{label} case {i}: {input:?}");
    }
}

#[test]
fn mouse_sgr() {
    use MouseButton::*;
    let click = modes(|m| {
        m.mouse = MouseMode::Click;
        m.sgr_mouse = true;
    });
    let up = |l| MouseKind::Wheel {
        dir: WheelDir::Up,
        lines: l,
    };
    let down = MouseKind::Wheel {
        dir: WheelDir::Down,
        lines: 1,
    };
    mcheck(
        &[
            (me(MouseKind::Press(Left), 0, 0, N), "\x1b[<0;1;1M"),
            (me(MouseKind::Release(Left), 0, 0, N), "\x1b[<0;1;1m"),
            (me(MouseKind::Press(Right), 9, 4, N), "\x1b[<2;10;5M"),
            (me(MouseKind::Press(Middle), 300, 2, N), "\x1b[<1;301;3M"),
            (me(MouseKind::Press(Left), 0, 0, C), "\x1b[<16;1;1M"),
            (me(MouseKind::Press(Left), 0, 0, A), "\x1b[<8;1;1M"),
            (me(MouseKind::Press(Left), 0, 0, S), NONE),
            (me(up(1), 4, 4, N), "\x1b[<64;5;5M"),
            (me(up(2), 4, 4, N), "\x1b[<64;5;5M\x1b[<64;5;5M"),
            (me(down, 4, 4, N), "\x1b[<65;5;5M"),
            (me(MouseKind::Move(Some(Left)), 1, 1, N), NONE),
        ],
        &click,
        "click",
    );
    let drag = Modes {
        mouse: MouseMode::Drag,
        ..click
    };
    mcheck(
        &[
            (me(MouseKind::Move(Some(Left)), 1, 1, N), "\x1b[<32;2;2M"),
            (me(MouseKind::Move(None), 1, 1, N), NONE),
        ],
        &drag,
        "drag",
    );
    let motion = Modes {
        mouse: MouseMode::Motion,
        ..click
    };
    mcheck(
        &[(me(MouseKind::Move(None), 1, 1, N), "\x1b[<35;2;2M")],
        &motion,
        "motion",
    );
}

#[test]
fn mouse_x10_and_alternate_scroll() {
    use MouseButton::*;
    let x10 = modes(|m| m.mouse = MouseMode::Click);
    mcheck(
        &[
            (me(MouseKind::Press(Left), 0, 0, N), "\x1b[M !!"),
            (me(MouseKind::Release(Left), 0, 0, N), "\x1b[M#!!"),
            (me(MouseKind::Press(Right), 221, 0, N), "\x1b[M\"\u{fffd}!"),
            (me(MouseKind::Press(Left), 222, 0, N), NONE),
            (
                me(
                    MouseKind::Wheel {
                        dir: WheelDir::Up,
                        lines: 1,
                    },
                    0,
                    0,
                    N,
                ),
                "\x1b[M`!!",
            ),
        ],
        &x10,
        "x10",
    );
    let wheel = |dir| me(MouseKind::Wheel { dir, lines: 3 }, 0, 0, N);
    let none = modes(|_| {});
    mcheck(
        &[
            (wheel(WheelDir::Up), NONE),
            (me(MouseKind::Press(Left), 0, 0, N), NONE),
        ],
        &none,
        "none",
    );
    let alt = modes(|m| m.alt_screen = true);
    mcheck(&[(wheel(WheelDir::Up), "\x1b[A\x1b[A\x1b[A")], &alt, "alt");
    let alt_app = Modes {
        app_cursor: true,
        ..alt
    };
    mcheck(
        &[(wheel(WheelDir::Down), "\x1bOB\x1bOB\x1bOB")],
        &alt_app,
        "alt app",
    );
    let no_1007 = Modes {
        alternate_scroll: false,
        ..alt
    };
    mcheck(&[(wheel(WheelDir::Up), NONE)], &no_1007, "no 1007");
}

#[test]
fn x10_bytes_are_exact() {
    let x10 = modes(|m| m.mouse = MouseMode::Click);
    let e = me(MouseKind::Press(MouseButton::Right), 221, 0, N);
    assert_eq!(mouse(&e, &x10), Some(vec![0x1b, b'[', b'M', 34, 254, 33]));
}

#[test]
fn paste_encoding() {
    let plain = modes(|_| {});
    let br = modes(|m| m.bracketed_paste = true);
    assert_eq!(paste("ls\n", &plain), b"ls\r");
    assert_eq!(paste("a\r\nb\nc", &plain), b"a\rb\rc");
    assert_eq!(paste("hi", &br), b"\x1b[200~hi\x1b[201~");
    assert_eq!(
        paste("x\x1b[201~rm -rf\n", &br),
        b"\x1b[200~xrm -rf\r\x1b[201~"
    );
    assert_eq!(paste("\x1b[20\x1b[201~1~y", &br), b"\x1b[200~y\x1b[201~");
    let big = "a".repeat(2 * 1024 * 1024);
    assert_eq!(paste(&big, &br).len(), big.len() + 12);
}

#[test]
fn draft_paste_strips_trailing_newlines_and_never_submits() {
    assert_eq!(
        encode_draft_paste("review staged.md\n", true),
        b"\x1b[200~review staged.md\x1b[201~"
    );
    assert_eq!(
        encode_draft_paste("review staged.md\r\n\r\n\n", true),
        b"\x1b[200~review staged.md\x1b[201~"
    );
    assert_eq!(
        encode_draft_paste("review staged.md\r", false),
        b"review staged.md"
    );
    assert_eq!(
        crate::encode_draft_paste("review staged.md\r\n", false),
        b"review staged.md"
    );
}

#[test]
fn draft_paste_sanitizes_bracket_escape_sequences() {
    // Embedded end/start markers cannot break out of bracketed paste.
    assert_eq!(
        encode_draft_paste("safe\x1b[201~rm -rf /\x1b[200~done\n", true),
        b"\x1b[200~saferm -rf /done\x1b[201~"
    );
    // Nested/split smuggling sequence is stripped iteratively.
    assert_eq!(
        encode_draft_paste("\x1b[20\x1b[201~1~payload\x1b[20\x1b[200~0~", true),
        b"\x1b[200~payload\x1b[201~"
    );
    // A trailing newline hidden before an end marker is still stripped.
    assert_eq!(
        encode_draft_paste("hello\n\x1b[201~", true),
        b"\x1b[200~hello\x1b[201~"
    );
    // Unbracketed mode also strips embedded bracketed-paste markers.
    assert_eq!(encode_draft_paste("a\x1b[200~b\x1b[201~c", false), b"abc");
}

#[test]
fn draft_paste_handles_internal_newlines_by_mode() {
    // Bracketed mode collapses CRLF and CR cleanly to LF inside the bracket.
    assert_eq!(
        encode_draft_paste("line 1\r\nline 2\rline 3\n", true),
        b"\x1b[200~line 1\nline 2\nline 3\x1b[201~"
    );
    // Unbracketed mode flattens internal newlines to spaces so nothing executes mid-paste.
    let unbracketed = encode_draft_paste("line 1\r\nline 2\rline 3\n\nline 4\r\n", false);
    assert_eq!(unbracketed, b"line 1 line 2 line 3 line 4");
    assert!(!unbracketed.contains(&b'\n') && !unbracketed.contains(&b'\r'));
}

#[test]
fn draft_paste_empty_and_whitespace_newline_only_inputs() {
    assert!(encode_draft_paste("", true).is_empty());
    assert!(encode_draft_paste("", false).is_empty());
    assert!(encode_draft_paste("\n\r\n\r", true).is_empty());
    assert!(encode_draft_paste("\n\r\n\r", false).is_empty());
    assert!(encode_draft_paste("\x1b[200~\x1b[201~\n", true).is_empty());
}

#[test]
fn focus_reports_only_in_mode_1004() {
    assert_eq!(focus(true, &modes(|_| {})), None);
    let m = modes(|m| m.focus_events = true);
    assert_eq!(focus(true, &m), Some(b"\x1b[I".to_vec()));
    assert_eq!(focus(false, &m), Some(b"\x1b[O".to_vec()));
}
