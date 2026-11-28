//! Behaviour of the alacritty backend beyond what the replay fixtures pin.
use super::*;
use crate::Replay;

fn backend(cols: u16, rows: u16) -> AlacrittyBackend {
    AlacrittyBackend::new(TermSize::cells(cols, rows), BackendConfig::default())
}

fn snap(b: &mut AlacrittyBackend) -> GridSnapshot {
    let mut s = GridSnapshot::default();
    b.snapshot(&mut s);
    s
}

#[test]
fn echo_damages_one_row() {
    let mut b = backend(40, 5);
    b.feed(b"$ ");
    let mut s = GridSnapshot::default();
    assert_eq!(b.snapshot(&mut s), Damage::Full);
    let before: Vec<u64> = s.rows.iter().map(|r| r.version).collect();
    b.feed(b"x");
    assert_eq!(b.snapshot(&mut s), Damage::Rows(vec![0]));
    assert_ne!(s.rows[0].version, before[0]);
    assert_eq!(s.rows[1].version, before[1]);
    assert_eq!(s.cursor.col, 3);
    let seq = s.seq;
    assert_eq!(b.snapshot(&mut s), Damage::None);
    assert_eq!(s.seq, seq);
}

#[test]
fn alt_screen_restores_primary() {
    let mut b = backend(20, 4);
    b.feed(b"primary\r\n\x1b[?1049h\x1b[2J\x1b[Hfull screen");
    let s = snap(&mut b);
    assert!(s.modes.alt_screen);
    assert_eq!(s.rows[0].text(), "full screen");
    b.feed(b"\x1b[?1049l");
    let s = snap(&mut b);
    assert!(!s.modes.alt_screen);
    assert_eq!(s.rows[0].text(), "primary");
}

#[test]
fn device_reports_and_color_queries_become_pty_writes() {
    let mut b = backend(20, 4);
    b.feed(b"ab\x1b[6n\x1b]11;?\x07");
    let mut ev = Vec::new();
    b.drain_events(&mut ev);
    assert_eq!(ev[0], TermEvent::PtyWrite(b"\x1b[1;3R".to_vec()));
    let TermEvent::PtyWrite(bg) = &ev[1] else {
        panic!("{ev:?}")
    };
    assert!(
        String::from_utf8_lossy(bg).starts_with("\x1b]11;rgb:1313/1313/1212"),
        "{bg:?}"
    );
}

#[test]
fn synchronized_output_waits_for_end_or_flush() {
    let mut b = backend(20, 4);
    b.feed(b"\x1b[?2026hhidden");
    assert!(b.sync_deadline().is_some());
    assert_eq!(snap(&mut b).rows[0].text(), "");
    b.flush_sync();
    assert!(b.sync_deadline().is_none());
    assert_eq!(snap(&mut b).rows[0].text(), "hidden");
    b.feed(b"\x1b[?2026h more\x1b[?2026l");
    assert_eq!(snap(&mut b).rows[0].text(), "hidden more");
}

#[test]
fn scrollback_viewport_and_selection_text() {
    let mut b = backend(20, 3);
    for i in 0..10 {
        b.feed(format!("line {i}\r\n").as_bytes());
    }
    let s = snap(&mut b);
    assert_eq!(s.history_len, 8);
    assert_eq!(s.rows[0].text(), "line 8");
    b.scroll_viewport(2);
    let s = snap(&mut b);
    assert_eq!(s.display_offset, 2);
    assert_eq!(s.rows[0].text(), "line 6");
    assert!(!s.cursor.visible);
    // New output keeps a scrolled-up viewport where it is.
    b.feed(b"more\r\n");
    assert_eq!(snap(&mut b).rows[0].text(), "line 6");
    b.scroll_to_bottom();
    assert_eq!(snap(&mut b).display_offset, 0);

    let sel = Selection::new(SelKind::Cells, BufPoint::new(-3, 0), BufPoint::new(-2, 3));
    assert_eq!(b.text(&sel), "line 6\nline");
    let word = Selection::new(SelKind::Words, BufPoint::new(-3, 1), BufPoint::new(-3, 1));
    assert_eq!(b.text(&word), "line");
    let lines = Selection::new(SelKind::Lines, BufPoint::new(-3, 2), BufPoint::new(-3, 2));
    assert_eq!(b.text(&lines), "line 6\n");
    let block = Selection::new(SelKind::Block, BufPoint::new(-3, 5), BufPoint::new(-2, 5));
    assert_eq!(b.text(&block), "6\n7");
}

#[test]
fn backend_selection_follows_scrolling_and_clears_on_overwrite() {
    let mut b = backend(20, 3);
    b.feed(b"one\r\ntwo\r\n");
    b.set_selection(Some(Selection::new(
        SelKind::Cells,
        BufPoint::new(0, 0),
        BufPoint::new(0, 2),
    )));
    assert_eq!(b.selection_text().as_deref(), Some("one"));
    b.feed(b"three\r\nfour\r\n");
    let s = snap(&mut b);
    // "one" scrolled into history: the selection moved with it.
    assert_eq!(s.selection.map(|r| r.start.line), Some(-2));
    assert_eq!(b.selection_text().as_deref(), Some("one"));
    b.feed(b"\x1b[2J");
    b.set_selection(Some(Selection::new(
        SelKind::Cells,
        BufPoint::new(1, 0),
        BufPoint::new(1, 3),
    )));
    b.feed(b"\x1b[2;1Hxx");
    assert_eq!(snap(&mut b).selection, None);
}

#[test]
fn wrapped_lines_join_when_copied_and_reflow() {
    let mut b = backend(10, 4);
    b.feed(b"0123456789abcde");
    let s = snap(&mut b);
    assert!(s.rows[0].wrapped);
    let sel = Selection::new(SelKind::Cells, BufPoint::new(0, 0), BufPoint::new(1, 4));
    assert_eq!(b.text(&sel), "0123456789abcde");
    b.resize(TermSize::cells(20, 4));
    assert_eq!(snap(&mut b).rows[0].text(), "0123456789abcde");
}

#[test]
fn find_literal_case_and_regex() {
    let mut b = backend(10, 3);
    b.feed(b"Foo bar\r\nfoo\r\n0123456789foo\r\n");
    let q = |text: &str, cs, re| SearchQuery {
        text: text.into(),
        case_sensitive: cs,
        regex: re,
    };
    assert_eq!(b.find(&q("foo", false, false), 100).len(), 3);
    assert_eq!(b.find(&q("foo", true, false), 100).len(), 2);
    let across_wrap = b.find(&q("9f", true, false), 100);
    assert_eq!(
        across_wrap,
        vec![Match {
            start: BufPoint::new(0, 9),
            end: BufPoint::new(1, 0)
        }]
    );
    assert_eq!(b.find(&q("o+", true, true), 2).len(), 2);
    assert!(b.find(&q("(", false, true), 10).is_empty());
    assert_eq!(b.find(&q(".", false, false), 10).len(), 0);
}

#[test]
fn clear_scrollback_drops_history() {
    let mut b = backend(10, 2);
    b.feed(b"a\r\nb\r\nc\r\nd");
    assert_eq!(snap(&mut b).history_len, 2);
    b.clear_scrollback();
    let s = snap(&mut b);
    assert_eq!(s.history_len, 0);
    assert_eq!(s.rows[1].text(), "d");
}

#[test]
fn replay_matches_direct_feed() {
    let mut a = backend(20, 3);
    let (s, _) = Replay::run(b"\x1b[31mred\x1b[0m", &mut a);
    assert_eq!(
        s.rows[0].cells[0].fg,
        BackendConfig::default().palette.ansi[1]
    );
}

#[test]
fn bracketed_paste_mode_tracks_dec_mode_2004() {
    let mut b = backend(40, 5);
    let dyn_b: &dyn VtBackend = &b;
    assert!(!dyn_b.bracketed_paste_mode());
    assert!(!snap(&mut b).modes.bracketed_paste);

    b.feed(b"\x1b[?2004h");
    assert!(b.bracketed_paste_mode());
    assert!(b.modes().bracketed_paste);
    assert!(snap(&mut b).modes.bracketed_paste);

    b.feed(b"\x1b[?2004l");
    assert!(!b.bracketed_paste_mode());
    assert!(!b.modes().bracketed_paste);
    assert!(!snap(&mut b).modes.bracketed_paste);
}
