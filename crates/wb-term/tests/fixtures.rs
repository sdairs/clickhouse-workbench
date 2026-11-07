//! Replays every `fixtures/vt/<name>.bin` and diffs the grid text and style snapshot.
//!
//! Re-bless after an intended change with `WB_TERM_BLESS=1 cargo test -p wb-term --test
//! fixtures`, then review the diff. The suite takes a backend constructor so WB-043 can run it
//! against libghostty-vt too.
use std::path::{Path, PathBuf};

use wb_term::{BackendConfig, GridSnapshot, TermSize, VtBackend, alacritty};

#[path = "support/suite.rs"]
mod suite;

use suite::{backend_suite, diff, names_on_disk, replay, style};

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

fn make_alacritty(size: TermSize) -> Box<dyn VtBackend> {
    alacritty(size, BackendConfig::default())
}

#[test]
fn fixtures_replay_to_their_snapshots() {
    let failures = backend_suite("alacritty", make_alacritty, &dir(), FIXTURES);
    assert!(
        failures.is_empty(),
        "{} snapshot(s) differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn every_fixture_is_listed() {
    let on_disk = names_on_disk(&dir());
    let listed: Vec<String> = FIXTURES.iter().map(|f| f.0.to_owned()).collect();
    assert_eq!(on_disk, listed, "fixtures/vt/*.bin and FIXTURES must match");
    assert!(listed.len() >= 25);
}

#[test]
fn wrapped_lines_reflow_80_40_120() {
    let (mut b, _, _) = replay(make_alacritty, &dir(), "wrapped-lines", 80, 6);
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
