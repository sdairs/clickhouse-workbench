//! `VtBackend::find` over a 10 000-line buffer (WB-042): literal, case-sensitive and regex
//! counts, the 1 000-match cap, and positions in buffer coordinates.
#![allow(clippy::expect_used)] // Test setup failures should panic with a reason.

use wb_term::{BackendConfig, SearchQuery, TermSize, VtBackend, alacritty};

/// 10 000 numbered lines; every 10th says `Error`, every 25th `error` (lower case), every 7th
/// carries `id=<n>`.
fn fixture() -> Vec<u8> {
    let mut out = Vec::new();
    for n in 1..=10_000u32 {
        let mut line = format!("line {n:05} alpha");
        if n % 10 == 0 {
            line.push_str(" Error");
        }
        if n % 25 == 0 {
            line.push_str(" error");
        }
        if n % 7 == 0 {
            line.push_str(&format!(" id={n}"));
        }
        out.extend_from_slice(line.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out
}

fn backend() -> Box<dyn VtBackend> {
    let mut b = alacritty(
        TermSize::cells(80, 24),
        BackendConfig {
            scrollback: 10_000,
            ..BackendConfig::default()
        },
    );
    b.feed(&fixture());
    b
}

fn q(text: &str, case_sensitive: bool, regex: bool) -> SearchQuery {
    SearchQuery {
        text: text.to_owned(),
        case_sensitive,
        regex,
    }
}

#[test]
fn counts_over_ten_thousand_lines() {
    let b = backend();
    // 10 000 lines and the empty line under them: 9 977 lines of history, all kept.
    let unlimited = 100_000;
    assert_eq!(b.find(&q("alpha", false, false), unlimited).len(), 10_000);
    assert_eq!(b.find(&q("ALPHA", false, false), unlimited).len(), 10_000);
    assert_eq!(b.find(&q("ALPHA", true, false), unlimited).len(), 0);
    // Case-insensitive "error" hits both spellings.
    assert_eq!(b.find(&q("Error", true, false), unlimited).len(), 1_000);
    assert_eq!(b.find(&q("error", true, false), unlimited).len(), 400);
    assert_eq!(b.find(&q("error", false, false), unlimited).len(), 1_400);
    // Regex: ids ending in 5.
    let want = (1..=10_000u32)
        .filter(|n| n % 7 == 0 && n % 10 == 5)
        .count();
    assert_eq!(b.find(&q(r"id=\d*5\b", false, true), unlimited).len(), want);
    // A literal query treats regex syntax as text; an invalid regex finds nothing.
    assert_eq!(b.find(&q(r"id=\d", false, false), unlimited).len(), 0);
    assert_eq!(b.find(&q("a(", false, true), unlimited).len(), 0);
    assert!(q("a(", false, true).error().is_some());
}

#[test]
fn caps_at_the_limit_top_to_bottom() {
    let b = backend();
    let hits = b.find(&q("alpha", false, false), 1_001);
    assert_eq!(hits.len(), 1_001);
    assert!(hits.windows(2).all(|w| w[0].start < w[1].start));
    // The first hit is the oldest line still in the history; the last line is on screen.
    assert!(hits[0].start.line < 0);
    let all = b.find(&q("alpha", false, false), 100_000);
    let last = all.last().expect("hits");
    assert!(last.end.line >= 0 && last.end.line < 24);
    assert_eq!(last.end.col - last.start.col, 4);
}
