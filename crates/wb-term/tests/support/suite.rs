//! The VT fixture suite, generic over the backend (WB-041's fixture test, made generic for
//! WB-043): replay recorded bytes into any [`VtBackend`] and diff the grid text and a style
//! snapshot. Re-bless with `WB_TERM_BLESS=1` and review the diff.
#![allow(dead_code)] // Each test binary uses a different subset.

use std::path::Path;

use serde_json::{Value, json};
use wb_term::{GridSnapshot, Replay, TermEvent, TermSize, VtBackend};

/// A backend constructor: the suite builds a fresh backend per fixture.
pub type Make = fn(TermSize) -> Box<dyn VtBackend>;

pub fn bless() -> bool {
    std::env::var_os("WB_TERM_BLESS").is_some()
}

pub fn esc(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).escape_debug().to_string()
}

pub fn event(e: &TermEvent) -> Value {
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
pub fn runs(s: &GridSnapshot) -> Vec<String> {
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

pub fn style(s: &GridSnapshot, events: &[TermEvent]) -> String {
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
pub fn diff(path: &Path, got: &str) -> Option<String> {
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

pub fn replay(
    make: Make,
    dir: &Path,
    name: &str,
    cols: u16,
    rows: u16,
) -> (Box<dyn VtBackend>, GridSnapshot, Vec<TermEvent>) {
    let bytes = std::fs::read(dir.join(format!("{name}.bin"))).unwrap_or_default();
    assert!(!bytes.is_empty(), "{name}.bin missing or empty");
    let mut b = make(TermSize::cells(cols, rows));
    let (snap, events) = Replay::run(&bytes, b.as_mut());
    (b, snap, events)
}

/// Replay every fixture in `fixtures` (name, cols, rows) from `dir` into a fresh backend from
/// `make` and diff it against `<name>.grid.txt` / `<name>.style.json`. Returns one line per
/// differing file, prefixed with `label`, so a run over two backends lists failures per backend.
pub fn backend_suite(
    label: &str,
    make: Make,
    dir: &Path,
    fixtures: &[(&str, u16, u16)],
) -> Vec<String> {
    let mut failures = Vec::new();
    for &(name, cols, rows) in fixtures {
        let (_, snap, events) = replay(make, dir, name, cols, rows);
        let found = [
            diff(&dir.join(format!("{name}.grid.txt")), &snap.text()),
            diff(
                &dir.join(format!("{name}.style.json")),
                &style(&snap, &events),
            ),
        ];
        failures.extend(
            found
                .into_iter()
                .flatten()
                .map(|f| format!("[{label}] {f}")),
        );
    }
    failures
}

/// The `.bin` names in `dir`, sorted (for "every fixture is listed" checks).
pub fn names_on_disk(dir: &Path) -> Vec<String> {
    let mut on_disk: Vec<String> = std::fs::read_dir(dir)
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
    on_disk
}
