//! Feed throughput: 50 MB of mixed plain / SGR / truecolor text into the alacritty backend at
//! 200×60, in the reader's 64 KiB chunks, with a snapshot every 1 MiB (≈ a 60 Hz UI under a
//! flood). WB-041-A's bar is ≥ 100 MB/s in release on Apple silicon.
//!
//!   cargo bench -p wb-term --bench feed [-- --mb N]
use std::time::Instant;

use wb_term::{BackendConfig, GridSnapshot, TermSize, alacritty};

fn workload(target: usize) -> Vec<u8> {
    let words = [
        "select",
        "count()",
        "FROM",
        "system.parts",
        "WHERE",
        "active",
        "GROUP",
        "BY",
        "table",
        "0.042",
    ];
    let mut out = Vec::with_capacity(target + 512);
    let mut i = 0usize;
    while out.len() < target {
        match i % 4 {
            // Plain log line.
            0 => out.extend_from_slice(
                format!(
                    "2026-11-06 12:{:02}:{:02} INFO query finished rows={} elapsed=0.0{}s\r\n",
                    i % 60,
                    i % 59,
                    i * 7,
                    i % 10
                )
                .as_bytes(),
            ),
            // 16/256-colour SGR per word, like `ls --color` or a compiler.
            1 | 2 => {
                for (j, w) in words.iter().enumerate() {
                    let c = (i + j) % 8;
                    out.extend_from_slice(
                        format!(
                            "\x1b[3{c};1m{w}\x1b[0m \x1b[38;5;{}m|\x1b[m ",
                            (i + j) % 256
                        )
                        .as_bytes(),
                    );
                }
                out.extend_from_slice(b"\r\n");
            }
            // Truecolor, like a TUI's syntax highlighting.
            _ => {
                for (j, w) in words.iter().enumerate() {
                    let v = (i * 13 + j * 29) % 256;
                    out.extend_from_slice(
                        format!("\x1b[38;2;{v};{};{}m{w} ", 255 - v, (v * 3) % 256).as_bytes(),
                    );
                }
                out.extend_from_slice(b"\x1b[0m\r\n");
            }
        }
        i += 1;
    }
    out
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mb = args
        .iter()
        .position(|a| a == "--mb")
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(50);
    let data = workload(mb * 1_000_000);
    let size = TermSize::cells(200, 60);
    let mut runs = Vec::new();
    for _ in 0..3 {
        let mut b = alacritty(size, BackendConfig::default());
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
        let secs = start.elapsed().as_secs_f64();
        runs.push(data.len() as f64 / 1e6 / secs);
    }
    runs.sort_by(f64::total_cmp);
    println!(
        "feed/mixed {:.1} MB at 200x60: median {:.0} MB/s (min {:.0}, max {:.0})",
        data.len() as f64 / 1e6,
        runs[1],
        runs[0],
        runs[2]
    );
}
