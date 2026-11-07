//! The compat set (WB-043): vttest-screen-style and esctest2-style single sequences under
//! `fixtures/vt/compat/`, replayed through the generic suite. The snapshots are blessed from
//! `alacritty_terminal`; `compat/VERDICTS.md` says which of them are right against xterm, and
//! is where a second backend's differences get labelled.
//!
//! Re-bless with `WB_TERM_BLESS=1 cargo test -p wb-term --test compat`, then review the diff.
use std::path::{Path, PathBuf};

use wb_term::{BackendConfig, TermSize, VtBackend, alacritty};

#[path = "support/suite.rs"]
mod suite;

use suite::{backend_suite, names_on_disk};

/// Every compat fixture replays at this size (small, so a whole screen fits one diff).
const COLS: u16 = 20;
const ROWS: u16 = 6;

const COMPAT: &[&str] = &[
    "cha-hpa-vpa",
    "cht-cbt",
    "decrqm-ansi",
    "decrqm-dec",
    "decsc-decrc",
    "decsc-restores-sgr",
    "decscusr-steady-bar",
    "decscusr-underline",
    "decstbm-decom",
    "decstr-soft-reset",
    "ech",
    "el-ed-variants",
    "kitty-keyboard-query",
    "osc10-11-query",
    "osc133-prompt-marks",
    "osc4-query",
    "osc9-777-notify",
    "rep",
    "ris-full-reset",
    "sgr-colon-underline",
    "sgr-partial-resets",
    "su-sd",
    "tbc-hts",
    "vt1-cub-wrap-edge",
    "vt1-cursor-box",
    "vt2-decaln",
    "vt2-decawm-off",
    "vt2-ind-nel",
    "vt2-irm-insert",
    "vt2-lnm-newline",
    "vt2-reverse-index-top",
    "vt3-g0-dec-graphics-box",
    "vt3-g1-so-si",
    "vt3-uk-charset",
    "vt4-decdwl",
    "vt6-cpr",
    "vt6-da1",
    "vt6-da2",
    "vt6-decxcpr",
    "vt6-dsr-status",
    "vt7-vt52-mode",
    "vt8-ich-dch",
    "vt8-il-dl-region",
    "xtversion",
    "xtwinops-size-report",
];

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/vt/compat")
}

fn fixtures() -> Vec<(&'static str, u16, u16)> {
    COMPAT.iter().map(|&n| (n, COLS, ROWS)).collect()
}

fn make_alacritty(size: TermSize) -> Box<dyn VtBackend> {
    alacritty(size, BackendConfig::default())
}

#[test]
fn compat_set_replays_to_its_snapshots() {
    let failures = backend_suite("alacritty", make_alacritty, &dir(), &fixtures());
    assert!(
        failures.is_empty(),
        "{} snapshot(s) differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn every_compat_fixture_is_listed_and_has_a_verdict() {
    let listed: Vec<String> = COMPAT.iter().map(|&n| n.to_owned()).collect();
    assert_eq!(
        names_on_disk(&dir()),
        listed,
        "compat/*.bin and COMPAT must match"
    );
    assert!(listed.len() >= 30);
    let verdicts = std::fs::read_to_string(dir().join("VERDICTS.md")).unwrap_or_default();
    let missing: Vec<&String> = listed
        .iter()
        .filter(|n| !verdicts.contains(&format!("| `{n}` |")))
        .collect();
    assert!(missing.is_empty(), "no VERDICTS.md row for {missing:?}");
}
