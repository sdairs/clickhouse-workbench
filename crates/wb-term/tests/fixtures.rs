//! Replays every `fixtures/vt/<name>.bin` and diffs the grid text and style snapshot.
//!
//! Re-bless after an intended change with `WB_TERM_BLESS=1 cargo test -p wb-term --test
//! fixtures`, then review the diff. The suite takes a backend constructor so WB-043 can run it
//! against libghostty-vt too.
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use wb_term::{BackendConfig, GridSnapshot, Replay, TermEvent, TermSize, VtBackend, alacritty};

/// Every fixture and the size it replays at.
const FIXTURES: &[(&str, u16, u16)] = &[
    ("alt-screen-1047", 40, 6),
    ("alt-screen-1049", 40, 6),
    ("alt-screen-1049-active", 40, 6),
    ("alt-screen-47", 40, 6),
    ("bell", 40, 3),
    ("bracketed-paste", 40, 3),
    ("claude-startup", 100, 30),
    ("combining", 40, 3),
    ("cursor-hidden", 40, 3),
    ("cursor-movement", 40, 8),
    ("cursor-shapes", 40, 3),
    ("dec-graphics", 40, 5),
    ("decckm-keypad", 40, 3),
    ("device-reports", 40, 3),
    ("erase", 40, 7),
    ("focus-1004", 40, 3),
    ("insert-delete-char", 40, 5),
    ("insert-delete-line", 40, 8),
    ("kitty-keyboard", 40, 3),
    ("mouse-modes", 40, 3),
    ("mouse-motion-x10", 40, 3),
    ("osc-notify", 40, 3),
    ("osc-title", 40, 3),
    ("osc52-clipboard", 40, 3),
    ("osc7-cwd", 40, 3),
    ("osc8-hyperlink", 40, 3),
    ("scroll-region", 40, 8),
    ("scroll-region-reverse", 40, 7),
    ("scrollback", 30, 5),
    ("sgr-16", 70, 6),
    ("sgr-256", 80, 18),
    ("sgr-attrs", 80, 3),
    ("sgr-truecolor", 70, 3),
    ("shell-prompt", 70, 4),
    ("sync-2026", 40, 4),
    ("sync-2026-stalled", 40, 4),
    ("tabs", 40, 4),
    ("vim-session", 80, 24),
    ("wide-chars", 40, 6),
    ("wrapped-lines", 80, 6),
];

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/vt")
}

fn bless() -> bool {
    std::env::var_os("WB_TERM_BLESS").is_some()
}

fn esc(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).escape_debug().to_string()
}

fn event(e: &TermEvent) -> Value {
    match e {
        TermEvent::PtyWrite(b) => json!({ "pty_write": esc(b) }),
        TermEvent::Title(t) => json!({ "title": t }),
        TermEvent::ResetTitle => json!("reset_title"),
        TermEvent::Cwd(p) => json!({ "cwd": p.display().to_string() }),
        TermEvent::Bell => json!("bell"),
        TermEvent::ClipboardStore(s) => json!({ "clipboard_store": s }),
        TermEvent::Notification { title, body } => json!({ "notification": [title, body] }),
    }
}

/// Style runs: maximal spans of cells with the same non-default style, one string each.
fn runs(s: &GridSnapshot) -> Vec<String> {
    let mut out = Vec::new();
    for (r, row) in s.rows.iter().enumerate() {
        let mut c = 0;
        while c < row.cells.len() {
            let a = row.cells[c];
            let key = (a.fg, a.bg, a.attrs, a.link);
            let mut end = c + 1;
            while end < row.cells.len() {
                let b = row.cells[end];
                if (b.fg, b.bg, b.attrs, b.link) != key {
                    break;
                }
                end += 1;
            }
            let default =
                a.fg == s.default_fg && a.bg == s.default_bg && a.attrs.is_empty() && a.link == 0;
            if !default {
                let mut desc = format!(
                    "r{r} c{c}-{} fg={} bg={}",
                    end - 1,
                    a.fg.to_hex(),
                    a.bg.to_hex()
                );
                for n in a.attrs.names() {
                    desc.push(' ');
                    desc.push_str(n);
                }
                if let Some(l) = s.link(&a) {
                    desc.push_str(&format!(" link={l}"));
                }
                out.push(desc);
            }
            c = end;
        }
        for (col, cell) in row.cells.iter().enumerate() {
            if cell.width == 2 {
                out.push(format!("r{r} c{col} wide"));
            }
        }
    }
    out
}

fn style(s: &GridSnapshot, events: &[TermEvent]) -> String {
    let m = s.modes;
    let v = json!({
        "size": [s.size.cols, s.size.rows],
        "cursor": {
            "col": s.cursor.col, "row": s.cursor.row, "visible": s.cursor.visible,
            "blinking": s.cursor.blinking, "shape": format!("{:?}", s.cursor.shape),
        },
        "modes": {
            "alt_screen": m.alt_screen, "app_cursor": m.app_cursor, "app_keypad": m.app_keypad,
            "bracketed_paste": m.bracketed_paste, "mouse": format!("{:?}", m.mouse),
            "sgr_mouse": m.sgr_mouse, "focus_events": m.focus_events,
            "alternate_scroll": m.alternate_scroll, "kitty_flags": m.kitty_flags,
        },
        "display_offset": s.display_offset,
        "history_len": s.history_len,
        "default_fg": s.default_fg.to_hex(),
        "default_bg": s.default_bg.to_hex(),
        "wrapped_rows": s.rows.iter().enumerate().filter(|(_, r)| r.wrapped).map(|(i, _)| i).collect::<Vec<_>>(),
        "events": events.iter().map(event).collect::<Vec<_>>(),
        "runs": runs(s),
    });
    let mut text = serde_json::to_string_pretty(&v).unwrap_or_default();
    text.push('\n');
    text
}

/// Compare (or, when blessing, write) one snapshot file; returns a failure line.
fn diff(path: &Path, got: &str) -> Option<String> {
    if bless() {
        std::fs::write(path, got).ok();
        return None;
    }
    let want = std::fs::read_to_string(path).unwrap_or_default();
    if want == got {
        return None;
    }
    let line = want
        .lines()
        .zip(got.lines())
        .position(|(a, b)| a != b)
        .unwrap_or(0);
    Some(format!(
        "{}: differs at line {}\n  want: {:?}\n  got:  {:?}",
        path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        line + 1,
        want.lines().nth(line).unwrap_or(""),
        got.lines().nth(line).unwrap_or("")
    ))
}

type Make = fn(TermSize) -> Box<dyn VtBackend>;

fn make_alacritty(size: TermSize) -> Box<dyn VtBackend> {
    alacritty(size, BackendConfig::default())
}

fn replay(
    make: Make,
    name: &str,
    cols: u16,
    rows: u16,
) -> (Box<dyn VtBackend>, GridSnapshot, Vec<TermEvent>) {
    let bytes = std::fs::read(dir().join(format!("{name}.bin"))).unwrap_or_default();
    assert!(!bytes.is_empty(), "{name}.bin missing or empty");
    let mut b = make(TermSize::cells(cols, rows));
    let (snap, events) = Replay::run(&bytes, b.as_mut());
    (b, snap, events)
}

/// The whole suite against one backend.
pub fn suite(make: Make) -> Vec<String> {
    let mut failures = Vec::new();
    for &(name, cols, rows) in FIXTURES {
        let (_, snap, events) = replay(make, name, cols, rows);
        failures.extend(diff(&dir().join(format!("{name}.grid.txt")), &snap.text()));
        failures.extend(diff(
            &dir().join(format!("{name}.style.json")),
            &style(&snap, &events),
        ));
    }
    failures
}

#[test]
fn fixtures_replay_to_their_snapshots() {
    let failures = suite(make_alacritty);
    assert!(
        failures.is_empty(),
        "{} snapshot(s) differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn every_fixture_is_listed() {
    let mut on_disk: Vec<String> = std::fs::read_dir(dir())
        .map(|d| {
            d.filter_map(|e| e.ok())
                .filter_map(|e| {
                    e.file_name()
                        .to_str()?
                        .strip_suffix(".bin")
                        .map(str::to_owned)
                })
                .collect()
        })
        .unwrap_or_default();
    on_disk.sort();
    let listed: Vec<String> = FIXTURES.iter().map(|f| f.0.to_owned()).collect();
    assert_eq!(on_disk, listed, "fixtures/vt/*.bin and FIXTURES must match");
    assert!(listed.len() >= 25);
}

#[test]
fn wrapped_lines_reflow_80_40_120() {
    let (mut b, _, _) = replay(make_alacritty, "wrapped-lines", 80, 6);
    let mut failures = Vec::new();
    for cols in [40u16, 120] {
        b.resize(TermSize::cells(cols, 6));
        let mut snap = GridSnapshot::default();
        b.snapshot(&mut snap);
        failures.extend(diff(
            &dir().join(format!("wrapped-lines.cols{cols}.grid.txt")),
            &snap.text(),
        ));
        failures.extend(diff(
            &dir().join(format!("wrapped-lines.cols{cols}.style.json")),
            &style(&snap, &[]),
        ));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
