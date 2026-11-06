//! `rune::Runtime` tests of the terminal view: keys reach the PTY (and the app keeps its
//! reserved chords), selection and copy, paste, the wheel, damage-only rebuilds, and the flood
//! check (`#[ignore]`, run by WB-052).

#![allow(
    clippy::expect_used,
    reason = "a test without its view has already failed"
)]

use rune::{Env, Key, KeyEvent, Mods, PhysicalInput, PhysicalKeyCode, Runtime, WheelEvent};

use super::grid_view::{PAD, row_builds};
use super::metrics;
use super::scenes;
use crate::state::AppState;

const DT: f64 = 1.0 / 60.0;

fn runtime(scene: fn(&mut AppState)) -> Runtime<AppState> {
    let mut s = AppState::default();
    scene(&mut s);
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    settle(&mut rt);
    rt
}

fn settle(rt: &mut Runtime<AppState>) {
    for _ in 0..40 {
        rt.frame(DT);
    }
}

/// The window point of a grid cell's centre.
fn at(rt: &Runtime<AppState>, col: u16, row: u16) -> (f32, f32) {
    let (cx, cy) = rt
        .find("terminal/grid")
        .unwrap_or_else(|| panic!("no terminal/grid"));
    let v = rt.state.terminal.view.as_ref().expect("a view");
    let m = metrics::current();
    let (gw, gh) = (
        v.snap.size.cols as f32 * m.cell_w,
        v.snap.size.rows as f32 * m.cell_h,
    );
    (
        cx - gw / 2.0 + (col as f32 + 0.5) * m.cell_w,
        cy - gh / 2.0 + (row as f32 + 0.5) * m.cell_h,
    )
}

/// Clicks the grid so the view has the keyboard, and forgets what that wrote.
fn focus(rt: &mut Runtime<AppState>) {
    let (x, y) = at(rt, 2, 0);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(rt);
    sent_take(rt);
}

fn sent_take(rt: &mut Runtime<AppState>) -> Vec<u8> {
    let v = rt.state.terminal.view.as_mut().expect("a view");
    let out = v.sent().to_vec();
    if let super::Output::Capture(b) = &mut v.out {
        b.clear();
    }
    out
}

fn key(rt: &mut Runtime<AppState>, key: Key, f: impl FnOnce(&mut Mods)) {
    let mut mods = Mods::default();
    f(&mut mods);
    rt.key(KeyEvent { key, mods });
    rt.frame(DT);
}

fn text(t: &str) -> Key {
    Key::Text(t.to_owned())
}

fn feed(rt: &mut Runtime<AppState>, bytes: &[u8]) {
    rt.state.terminal.view.as_ref().expect("a view").feed(bytes);
    settle(rt);
}

#[test]
fn typed_text_and_ctrl_c_reach_the_pty() {
    let mut rt = runtime(scenes::shell_prompt);
    focus(&mut rt);
    key(&mut rt, text("l"), |_| {});
    key(&mut rt, text("s"), |_| {});
    key(&mut rt, Key::Enter, |_| {});
    assert_eq!(sent_take(&mut rt), b"ls\r");
    key(&mut rt, text("c"), |m| m.ctrl = true);
    assert_eq!(sent_take(&mut rt), [0x03]);
    // A layout that reports Ctrl-C as the control character itself.
    key(&mut rt, text("\u{3}"), |m| m.ctrl = true);
    assert_eq!(sent_take(&mut rt), [0x03]);
}

#[test]
fn tab_and_escape_are_the_terminals_not_focus_navigations() {
    let mut rt = runtime(scenes::shell_prompt);
    focus(&mut rt);
    assert!(rt.has_focus());
    key(&mut rt, Key::Tab, |_| {});
    key(&mut rt, Key::Tab, |m| m.shift = true);
    key(&mut rt, Key::Escape, |_| {});
    assert_eq!(sent_take(&mut rt), b"\t\x1b[Z\x1b");
    assert!(rt.has_focus(), "Tab moved focus off the terminal");
    // Physical keys are claimed ahead of focus routing, once each.
    for code in [PhysicalKeyCode::Tab, PhysicalKeyCode::Escape] {
        rt.physical_input(PhysicalInput::Key {
            key: code,
            mods: Mods::default(),
            pressed: true,
            repeat: false,
        });
        rt.frame(DT);
    }
    assert_eq!(sent_take(&mut rt), b"\t\x1b");
    assert!(rt.has_focus());
    assert!(!rt.state.palette.open);
}

#[test]
fn option_is_meta_and_arrows_follow_decckm() {
    let mut rt = runtime(scenes::shell_prompt);
    focus(&mut rt);
    key(&mut rt, text("b"), |m| m.alt = true);
    assert_eq!(sent_take(&mut rt), b"\x1bb");
    key(&mut rt, Key::Up, |_| {});
    assert_eq!(sent_take(&mut rt), b"\x1b[A");
    feed(&mut rt, b"\x1b[?1h");
    key(&mut rt, Key::Up, |_| {});
    key(&mut rt, Key::Left, |_| {});
    assert_eq!(sent_take(&mut rt), b"\x1bOA\x1bOD");
    // Option-as-Meta off: Option's composed character is typed as is.
    rt.state.terminal.option_as_meta = false;
    key(&mut rt, text("∫"), |m| m.alt = true);
    assert_eq!(sent_take(&mut rt), "∫".as_bytes());
}

#[test]
fn paste_is_bracketed_when_the_application_asks() {
    let clip = rune::clipboard::memory();
    let mut rt = runtime(scenes::shell_prompt);
    rt.use_clipboard(&clip);
    focus(&mut rt);
    clip.set_content(rune::ClipboardContent::new("echo a\necho b\x1b[201~"));
    key(&mut rt, Key::Command('v'), |m| m.cmd = true);
    settle(&mut rt);
    assert_eq!(sent_take(&mut rt), b"echo a\recho b\x1b[201~");
    feed(&mut rt, b"\x1b[?2004h");
    key(&mut rt, Key::Command('v'), |m| m.cmd = true);
    settle(&mut rt);
    assert_eq!(sent_take(&mut rt), b"\x1b[200~echo a\recho b\x1b[201~");
}

#[test]
fn drag_selects_and_cmd_c_copies_the_text() {
    let mut rt = runtime(scenes::shell_prompt);
    focus(&mut rt);
    let (x0, y0) = at(&rt, 0, 1);
    let (x1, y1) = at(&rt, 12, 1);
    rt.pointer_down(x0, y0);
    rt.frame(DT);
    rt.pointer_move(x1, y1);
    rt.frame(DT);
    rt.pointer_up(x1, y1);
    settle(&mut rt);
    let sel = rt
        .state
        .terminal
        .view
        .as_ref()
        .and_then(|v| v.snap.selection);
    assert!(sel.is_some(), "no selection after a drag");
    assert!(rt.find("terminal/selection").is_some());
    rt.copy_request = None;
    key(&mut rt, Key::Command('c'), |m| m.cmd = true);
    let copied = rt
        .copy_request
        .as_ref()
        .map(|c| c.content().text().to_owned());
    assert_eq!(copied.as_deref(), Some("crates  docs"));
    assert!(sent_take(&mut rt).is_empty(), "⌘C wrote to the PTY");
    // ⌘A selects everything, history included.
    key(&mut rt, Key::Command('a'), |m| m.cmd = true);
    rt.copy_request = None;
    key(&mut rt, Key::Command('c'), |m| m.cmd = true);
    let all = rt
        .copy_request
        .as_ref()
        .map(|c| c.content().text().to_owned())
        .unwrap_or_default();
    assert!(all.starts_with("user@devbox:~/acme$ ls\ncrates"), "{all:?}");
}

#[test]
fn a_reporting_application_gets_the_click_instead_of_a_selection() {
    let mut rt = runtime(scenes::shell_prompt);
    focus(&mut rt);
    feed(&mut rt, b"\x1b[?1000h\x1b[?1006h");
    let (x, y) = at(&rt, 4, 2);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(&mut rt);
    assert_eq!(sent_take(&mut rt), b"\x1b[<0;5;3M\x1b[<0;5;3m");
    assert!(
        rt.state
            .terminal
            .view
            .as_ref()
            .is_some_and(|v| v.snap.selection.is_none())
    );
}

#[test]
fn the_wheel_scrolls_history_and_typing_snaps_back() {
    let mut rt = runtime(scenes::shell_prompt);
    focus(&mut rt);
    let lines: Vec<u8> = (0..40)
        .flat_map(|i| format!("line {i}\r\n").into_bytes())
        .collect();
    feed(&mut rt, &lines);
    let offset = |rt: &Runtime<AppState>| {
        rt.state
            .terminal
            .view
            .as_ref()
            .map_or(0, |v| v.snap.display_offset)
    };
    assert_eq!(offset(&rt), 0);
    let (x, y) = at(&rt, 5, 1);
    let ch = metrics::current().cell_h;
    // Two and a half lines' worth, as two events: the half carries over.
    rt.wheel_event(WheelEvent::new(0.0, ch * 1.25).at(x, y));
    rt.frame(DT);
    rt.wheel_event(WheelEvent::new(0.0, ch * 1.25).at(x, y));
    settle(&mut rt);
    assert_eq!(offset(&rt), 2);
    assert!(sent_take(&mut rt).is_empty());
    // New output doesn't move a scrolled-up viewport: the same lines stay in view.
    let top = |rt: &Runtime<AppState>| {
        rt.state
            .terminal
            .view
            .as_ref()
            .map(|v| v.snap.rows[0].text())
    };
    let shown = top(&rt);
    feed(&mut rt, b"more\r\n");
    assert_eq!(top(&rt), shown);
    assert_eq!(offset(&rt), 3);
    key(&mut rt, text("x"), |_| {});
    settle(&mut rt);
    assert_eq!(offset(&rt), 0);
    assert_eq!(sent_take(&mut rt), b"x");
}

#[test]
fn the_wheel_sends_arrows_in_an_alt_screen_with_1007() {
    let mut rt = runtime(scenes::tui_altscreen);
    let (x, y) = at(&rt, 5, 5);
    let ch = metrics::current().cell_h;
    rt.wheel_event(WheelEvent::new(0.0, -ch * 2.0).at(x, y));
    settle(&mut rt);
    // vim set DECCKM, so the arrows are SS3.
    assert_eq!(sent_take(&mut rt), b"\x1bOB\x1bOB");
}

#[test]
fn cmd_k_still_opens_the_palette_and_writes_nothing() {
    let mut rt = runtime(scenes::shell_prompt);
    focus(&mut rt);
    key(&mut rt, Key::Command('k'), |m| m.cmd = true);
    settle(&mut rt);
    assert!(rt.state.palette.open, "⌘K didn't reach the palette");
    assert!(sent_take(&mut rt).is_empty());
    // ⌃` is the dock's.
    rt.state.palette.open = false;
    settle(&mut rt);
    focus(&mut rt);
    key(&mut rt, text("`"), |m| m.ctrl = true);
    settle(&mut rt);
    assert!(!rt.state.shell.dock.open, "⌃` didn't toggle the dock");
    assert!(sent_take(&mut rt).is_empty());
}

#[test]
fn a_one_character_echo_rebuilds_exactly_one_row() {
    let mut rt = runtime(scenes::shell_prompt);
    focus(&mut rt);
    settle(&mut rt);
    let before = row_builds();
    feed(&mut rt, b"l");
    assert_eq!(row_builds() - before, 1, "an echo rebuilt other rows");
    let row = rt
        .state
        .terminal
        .view
        .as_ref()
        .map(|v| v.snap.rows[2].text())
        .unwrap_or_default();
    assert_eq!(row, "user@devbox:~/acme$ l");
    // A cursor that only moves commits nothing and rebuilds nothing.
    let before = row_builds();
    let v = rt.state.terminal.view.as_mut().expect("a view");
    v.feed(b"\x1b[D");
    let mut changed = true;
    rt.update(|s, tx| {
        changed = s.terminal.view.as_mut().is_some_and(|v| v.poll(tx));
    });
    settle(&mut rt);
    assert!(!changed, "a cursor move asked for a commit");
    assert_eq!(row_builds(), before);
    let m = metrics::current();
    let rect = rt
        .state
        .terminal
        .view
        .as_ref()
        .map(|v| v.cursor.get())
        .unwrap_or_default();
    assert_eq!(rect[0], 20.0 * m.cell_w);
}

#[test]
fn every_row_is_labelled_with_its_text() {
    let rt = runtime(scenes::shell_prompt);
    let want = include_str!("../../../../../fixtures/vt/shell-prompt.grid.txt");
    let rows: Vec<String> = (0..4)
        .map(|i| {
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(&format!("terminal/row/{i}")))
                .and_then(|e| e.label)
                .unwrap_or_default()
        })
        .collect();
    let got = rows.iter().map(|r| format!("{r}\n")).collect::<String>();
    assert_eq!(got, want);
}

#[test]
fn the_layout_sizes_a_live_grid_but_a_replay_keeps_its_size() {
    let mut rt = runtime(scenes::shell_prompt);
    let v = rt.state.terminal.view.as_ref().expect("a view");
    assert_eq!((v.size.cols, v.size.rows), (70, 4));
    rt.update(|s, _| {
        if let Some(v) = s.terminal.view.as_mut() {
            v.fixed = false;
        }
        s.shell.dock.height = 300.0;
    });
    settle(&mut rt);
    let m = metrics::current();
    let v = rt.state.terminal.view.as_ref().expect("a view");
    let (w, h) = rt
        .presented("terminal/view")
        .map(|p| (p.0[2], p.0[3]))
        .unwrap_or_default();
    assert_eq!(
        (v.size.cols, v.size.rows),
        m.fit(w - 2.0 * PAD, h - 2.0 * PAD),
        "view {w}×{h}"
    );
    assert_eq!(v.snap.size, v.size);
}

#[test]
fn an_ime_composition_is_drawn_and_its_commit_typed() {
    let mut rt = runtime(scenes::shell_prompt);
    focus(&mut rt);
    rt.update(|s, tx| {
        super::on_ime(s, &rune::Ime::Preedit("に".into(), None), tx);
    });
    settle(&mut rt);
    assert!(rt.find("terminal/preedit").is_some());
    assert!(sent_take(&mut rt).is_empty());
    rt.update(|s, tx| {
        super::on_ime(s, &rune::Ime::Commit("日本".into()), tx);
    });
    settle(&mut rt);
    assert!(rt.find("terminal/preedit").is_none());
    assert_eq!(sent_take(&mut rt), "日本".as_bytes());
}

#[test]
fn the_empty_dock_offers_a_shell_and_an_exit_keeps_the_grid() {
    let rt = runtime(scenes::empty);
    assert!(rt.find("terminal/empty").is_some());
    assert!(rt.find("terminal/start").is_some());
    let rt = runtime(scenes::exited);
    assert!(rt.find("terminal/exited").is_some());
    assert!(rt.find("terminal/row/0").is_some());
    let items = (super::FEATURE.dock.as_ref().expect("dock").items)(&rt.state);
    assert_eq!(items[0].badge.as_deref(), Some("✕ 1"));
}

/// FU-03: a live session's PTY reader wakes the UI through `Services::waker()`, so a session
/// with nothing to say asks for no timed frames (no 16 ms poll).
#[test]
fn a_live_session_wakes_through_the_services_waker_not_a_16_ms_poll() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};
    use wb_term::{SpawnSpec, TermSize};

    let wakes = Arc::new(AtomicUsize::new(0));
    let w = wakes.clone();
    let mut s = AppState::default();
    s.services.set_waker(Arc::new(move || {
        w.fetch_add(1, Ordering::SeqCst);
    }));
    super::open_dock(&mut s);
    let spec = SpawnSpec {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), "printf 'ready\\r\\n'; sleep 5".into()],
        cwd: std::env::temp_dir(),
        env: Vec::new(),
        env_remove: Vec::new(),
    };
    super::spawn_in_dock(&mut s, spec, TermSize::cells(80, 24));
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(s, crate::view::view, (1280.0, 800.0), env);
    rt.on_key = Some(crate::shell::on_key);
    rt.poll = Some(crate::shell::poll);
    rt.frame(0.0);
    settle(&mut rt);
    let start = Instant::now();
    while wakes.load(Ordering::SeqCst) == 0 {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "the PTY never woke the UI"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let printed = |rt: &Runtime<AppState>| {
        rt.state
            .terminal
            .view
            .as_ref()
            .is_some_and(|v| v.snap.text().contains("ready"))
    };
    while !printed(&rt) {
        assert!(start.elapsed() < Duration::from_secs(5), "no output landed");
        rt.frame(0.0);
        std::thread::sleep(Duration::from_millis(5));
    }
    let v = rt.state.terminal.view.as_ref().expect("a view");
    assert!(v.is_live() && v.woken);
    // Holding the logical clock while the shell sleeps: nothing asks for a frame soon.
    let soon = |rt: &Runtime<AppState>| rt.wake_deadline().is_some_and(|d| d - rt.clock < 0.05);
    let mut asked = false;
    let end = Instant::now() + Duration::from_millis(300);
    while Instant::now() < end {
        rt.frame(0.0);
        asked |= soon(&rt);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!asked, "a live, quiet session asked for timed frames");
}

/// `cat` of a 50 MB file in a 200×60 terminal: done in ≤ 3 s, frames ≤ 8 ms p95 / 16 ms p99,
/// and Ctrl-C stops a flood within 200 ms. Real PTY; run in release:
/// `cargo test -p wb-app --release -- --ignored flood --nocapture`.
#[test]
#[ignore = "real PTY, timing-sensitive: WB-052 runs it in release"]
fn flood() {
    use std::time::{Duration, Instant};
    use wb_term::{BackendConfig, SpawnSpec, TermSize};

    let dir = std::env::temp_dir().join(format!("wb-flood-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let file = dir.join("flood.txt");
    let mut data = Vec::with_capacity(51 << 20);
    let mut i = 0u64;
    while data.len() < 50_000_000 {
        let line = if i.is_multiple_of(3) {
            format!(
                "\x1b[3{}mline {i:>9}\x1b[0m plain text after the colour, then \x1b[1mbold\x1b[0m and more\r\n",
                i % 8
            )
        } else {
            format!(
                "line {i:>9} the quick brown fox jumps over the lazy dog 0123456789 abcdefghij\r\n"
            )
        };
        data.extend_from_slice(line.as_bytes());
        i += 1;
    }
    std::fs::write(&file, &data).expect("write the flood file");

    let size = TermSize::cells(200, 60);
    let spawn = |cmd: String| {
        let spec = SpawnSpec {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), cmd],
            cwd: dir.clone(),
            env: Vec::new(),
            env_remove: Vec::new(),
        };
        let mut v =
            super::TermView::spawn(spec, size, BackendConfig::default(), None).expect("spawn sh");
        v.fixed = true;
        v
    };
    let run = |v: super::TermView| {
        let mut s = AppState::default();
        s.terminal.view = Some(v);
        super::open_dock(&mut s);
        s.shell.dock.height = 1120.0;
        let env = Env {
            system_dark: true,
            scale: 2.0,
        };
        let mut rt = Runtime::new(s, crate::view::view, (1400.0, 1600.0), env);
        rt.on_key = Some(crate::shell::on_key);
        rt.poll = Some(crate::shell::poll);
        rt.frame(0.0);
        rt
    };
    let pct = |t: &mut Vec<f64>, p: f64| {
        t.sort_by(f64::total_cmp);
        t.get(((t.len() as f64 * p) as usize).min(t.len().saturating_sub(1)))
            .copied()
            .unwrap_or(0.0)
    };

    // 1. The whole file.
    let start = Instant::now();
    let mut rt = run(spawn(format!("cat {}", file.display())));
    let mut frames = Vec::new();
    while rt
        .state
        .terminal
        .view
        .as_ref()
        .is_some_and(|v| v.exit.is_none())
    {
        let t = Instant::now();
        rt.frame(1.0 / 120.0);
        frames.push(t.elapsed().as_secs_f64() * 1000.0);
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "cat never finished"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    let total = start.elapsed();
    let (p95, p99) = (pct(&mut frames, 0.95), pct(&mut frames, 0.99));
    println!(
        "flood: 50 MB at 200x60 in {:.2} s, {} frames, p95 {p95:.2} ms, p99 {p99:.2} ms, max {:.2} ms",
        total.as_secs_f64(),
        frames.len(),
        frames.last().copied().unwrap_or(0.0)
    );

    // 2. Ctrl-C into an endless flood.
    let mut rt2 = run(spawn(format!("while :; do cat {}; done", file.display())));
    let (x, y) = rt2.find("terminal/grid").expect("grid");
    rt2.pointer_down(x, y);
    rt2.pointer_up(x, y);
    let warm = Instant::now();
    while warm.elapsed() < Duration::from_millis(500) {
        rt2.frame(1.0 / 120.0);
        std::thread::sleep(Duration::from_millis(4));
    }
    let sent = Instant::now();
    rt2.key(KeyEvent {
        key: Key::Text("c".into()),
        mods: Mods {
            ctrl: true,
            ..Mods::default()
        },
    });
    let mut last_output = sent;
    while sent.elapsed() < Duration::from_secs(2) {
        let seen = rt2
            .state
            .terminal
            .view
            .as_ref()
            .is_some_and(|v| v.session.has_unseen_output());
        if seen {
            last_output = Instant::now();
        }
        rt2.frame(1.0 / 120.0);
        if rt2
            .state
            .terminal
            .view
            .as_ref()
            .is_some_and(|v| v.exit.is_some())
            && !seen
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let stop = last_output.duration_since(sent);
    println!("flood: Ctrl-C stopped output after {} ms", stop.as_millis());
    let _ = std::fs::remove_dir_all(&dir);

    assert!(total <= Duration::from_secs(3), "cat took {total:?}");
    assert!(
        p95 <= 8.0 && p99 <= 16.0,
        "frames p95 {p95:.2} ms, p99 {p99:.2} ms"
    );
    assert!(stop <= Duration::from_millis(200), "Ctrl-C took {stop:?}");
}
