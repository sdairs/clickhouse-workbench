//! The WB-043 backend comparison: the same numbers for every backend in [`BACKENDS`].
//!
//! - feed MB/s at 200×60 in the reader's 64 KiB chunks, snapshot every 1 MiB, for four
//!   workloads: plain ASCII, SGR-heavy, CJK/emoji, and DECSTBM scrolling;
//! - `snapshot` µs for a full-damage 200×60 grid and for a two-row change;
//! - resident memory added by 10 000 and 100 000 lines of scrollback at 200 columns.
//!
//!   cargo bench -p wb-term --bench compare [-- --mb N]
//!
//! Only `alacritty_terminal` is listed today: the libghostty-vt backend is blocked (WB-043's
//! log). A second backend adds one line to `BACKENDS`.
use std::hint::black_box;
use std::time::Instant;

use wb_term::{BackendConfig, GridSnapshot, TermSize, VtBackend, alacritty};

type Make = fn(TermSize, BackendConfig) -> Box<dyn VtBackend>;

const BACKENDS: &[(&str, Make)] = &[("alacritty", alacritty)];

const SIZE: TermSize = TermSize::cells(200, 60);

fn plain(target: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(target + 256);
    let mut i = 0usize;
    while out.len() < target {
        out.extend_from_slice(
            format!(
                "2026-11-06 12:{:02}:{:02} INFO query finished rows={} elapsed=0.0{}s\r\n",
                i % 60,
                i % 59,
                i * 7,
                i % 10
            )
            .as_bytes(),
        );
        i += 1;
    }
    out
}

fn sgr(target: usize) -> Vec<u8> {
    let words = [
        "select",
        "count()",
        "FROM",
        "system.parts",
        "WHERE",
        "active",
    ];
    let mut out = Vec::with_capacity(target + 512);
    let mut i = 0usize;
    while out.len() < target {
        for (j, w) in words.iter().enumerate() {
            let v = (i * 13 + j * 29) % 256;
            out.extend_from_slice(
                format!(
                    "\x1b[3{};1m{w}\x1b[0m \x1b[38;5;{v}m|\x1b[38;2;{v};{};{}m{w}\x1b[m ",
                    (i + j) % 8,
                    255 - v,
                    (v * 3) % 256
                )
                .as_bytes(),
            );
        }
        out.extend_from_slice(b"\r\n");
        i += 1;
    }
    out
}

fn cjk_emoji(target: usize) -> Vec<u8> {
    let line = "查询完成 行数 ✅ 🚀 データベース 테이블 👩‍💻 e\u{301} 表 集計 🇯🇵\r\n";
    line.as_bytes()
        .iter()
        .copied()
        .cycle()
        .take(target / line.len() * line.len())
        .collect()
}

/// A status line pinned at the bottom while a 58-row region scrolls above it, like a pager or
/// a TUI log pane.
fn decstbm(target: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(target + 256);
    out.extend_from_slice(b"\x1b[1;58r");
    let mut i = 0usize;
    while out.len() < target {
        out.extend_from_slice(
            format!("\x1b[58;1Hline {i} of the scrolling region\n\x1b[60;1Hstatus {i}\x1b[K")
                .as_bytes(),
        );
        i += 1;
    }
    out
}

fn feed(make: Make, data: &[u8]) -> f64 {
    let mut runs = Vec::new();
    for _ in 0..3 {
        let mut b = make(SIZE, BackendConfig::default());
        let mut snap = GridSnapshot::default();
        let start = Instant::now();
        let mut since = 0usize;
        for chunk in data.chunks(64 * 1024) {
            b.feed(chunk);
            since += chunk.len();
            if since >= 1 << 20 {
                b.snapshot(&mut snap);
                since = 0;
            }
        }
        b.snapshot(&mut snap);
        runs.push(data.len() as f64 / 1e6 / start.elapsed().as_secs_f64());
    }
    runs.sort_by(f64::total_cmp);
    runs[1]
}

/// Median µs of `snapshot` after `damage` dirtied the grid, over 200 rounds.
fn snapshot_us(make: Make, damage: impl Fn(usize) -> Vec<u8>) -> f64 {
    let mut b = make(SIZE, BackendConfig::default());
    b.feed(&sgr(64 * 1024));
    let mut snap = GridSnapshot::default();
    b.snapshot(&mut snap);
    let mut times = Vec::new();
    for round in 0..200 {
        b.feed(&damage(round));
        let start = Instant::now();
        black_box(b.snapshot(&mut snap));
        times.push(start.elapsed().as_secs_f64() * 1e6);
    }
    times.sort_by(f64::total_cmp);
    times[times.len() / 2]
}

fn full_damage(round: usize) -> Vec<u8> {
    let mut out = b"\x1b[H".to_vec();
    for r in 0..60 {
        out.extend_from_slice(format!("\x1b[3{}m{:>199}", (r + round) % 8, round).as_bytes());
        if r < 59 {
            out.extend_from_slice(b"\r\n");
        }
    }
    out
}

fn two_rows(round: usize) -> Vec<u8> {
    format!("\x1b[10;1H\x1b[Kspinner {round}\x1b[60;1H\x1b[Kstatus {round}").into_bytes()
}

/// Resident set size of this process in bytes (macOS); 0 elsewhere.
fn resident() -> u64 {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: proc_pidinfo writes at most `size` bytes into the zeroed, correctly sized
        // `proc_taskinfo` we own, and we read it only when it reports a full write.
        unsafe {
            let mut info: libc::proc_taskinfo = std::mem::zeroed();
            let size = std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int;
            let n = libc::proc_pidinfo(
                libc::getpid(),
                libc::PROC_PIDTASKINFO,
                0,
                (&raw mut info).cast(),
                size,
            );
            if n == size {
                return info.pti_resident_size;
            }
        }
    }
    0
}

/// MB of resident memory added by `lines` full 200-column lines of history.
fn scrollback_mb(make: Make, lines: usize) -> f64 {
    let cfg = BackendConfig {
        scrollback: lines,
        ..BackendConfig::default()
    };
    let before = resident();
    let mut b = make(SIZE, cfg);
    let row: String = "x".repeat(200);
    let mut chunk = Vec::with_capacity(64 * 1024);
    for i in 0..lines + 60 {
        chunk.extend_from_slice(format!("\x1b[3{}m{row}\r\n", i % 8).as_bytes());
        if chunk.len() >= 60 * 1024 {
            b.feed(&chunk);
            chunk.clear();
        }
    }
    b.feed(&chunk);
    let mut snap = GridSnapshot::default();
    b.snapshot(&mut snap);
    let after = resident();
    black_box(&b);
    after.saturating_sub(before) as f64 / 1e6
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mb = args
        .iter()
        .position(|a| a == "--mb")
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(50);
    // Memory first, while the allocator holds nothing freed that a backend could reuse unseen.
    let mut memory = Vec::new();
    for &(name, make) in BACKENDS {
        for lines in [10_000, 100_000] {
            memory.push((name, lines, scrollback_mb(make, lines)));
        }
    }
    let target = mb * 1_000_000;
    let workloads: [(&str, Vec<u8>); 4] = [
        ("plain", plain(target)),
        ("sgr", sgr(target)),
        ("cjk-emoji", cjk_emoji(target)),
        ("decstbm", decstbm(target)),
    ];
    println!("| backend | metric | value |");
    println!("| --- | --- | --- |");
    for &(name, make) in BACKENDS {
        for (w, data) in &workloads {
            let rate = feed(make, data);
            println!(
                "| {name} | feed/{w} {:.0} MB | {rate:.0} MB/s |",
                data.len() as f64 / 1e6
            );
        }
        println!(
            "| {name} | snapshot full 200x60 | {:.1} µs |",
            snapshot_us(make, full_damage)
        );
        println!(
            "| {name} | snapshot 2 rows | {:.1} µs |",
            snapshot_us(make, two_rows)
        );
    }
    for (name, lines, mb) in memory {
        println!("| {name} | scrollback {lines} x 200 RSS | {mb:.1} MB |");
    }
}
