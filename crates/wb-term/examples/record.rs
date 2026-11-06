//! Capture a VT fixture: run a program in a real PTY + session, type a script, and let
//! `WB_TERM_RECORD` write the raw output.
//!
//!   WB_TERM_RECORD=out.bin cargo run -p wb-term --example record -- \
//!       --cols 100 --rows 30 --step '800|ihello\e' --step '300|:q!\r' -- vim -u NONE
//!
//! `--step 'MS|TEXT'` waits MS milliseconds, then types TEXT (`\e` ESC, `\r`, `\n`, `\t`,
//! `\xNN`). After the last step it waits `--tail MS` (default 500) and hangs up. Scrub home
//! paths, user names and hostnames from the file before committing it.
use std::path::PathBuf;
use std::time::{Duration, Instant};

use wb_term::{BackendConfig, SpawnSpec, TermSize, alacritty, spawn_session};

fn unescape(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 1 < b.len() {
            let (byte, skip) = match b[i + 1] {
                b'e' => (0x1b, 2),
                b'r' => (b'\r', 2),
                b'n' => (b'\n', 2),
                b't' => (b'\t', 2),
                b'\\' => (b'\\', 2),
                b'x' if i + 3 < b.len() => {
                    (u8::from_str_radix(&s[i + 2..i + 4], 16).unwrap_or(b'?'), 4)
                }
                _ => (b'\\', 1),
            };
            out.push(byte);
            i += skip;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

fn main() -> std::io::Result<()> {
    if std::env::var_os("WB_TERM_RECORD").is_none() {
        eprintln!("set WB_TERM_RECORD=<file> to choose where the output goes");
        std::process::exit(2);
    }
    let mut args = std::env::args().skip(1);
    let (mut cols, mut rows, mut tail) = (100u16, 30u16, 500u64);
    let mut cwd = std::env::current_dir()?;
    let mut steps: Vec<(u64, Vec<u8>)> = Vec::new();
    let mut argv = Vec::new();
    while let Some(a) = args.next() {
        let mut val = || args.next().unwrap_or_default();
        match a.as_str() {
            "--cols" => cols = val().parse().unwrap_or(cols),
            "--rows" => rows = val().parse().unwrap_or(rows),
            "--tail" => tail = val().parse().unwrap_or(tail),
            "--cwd" => cwd = PathBuf::from(val()),
            "--step" => {
                let v = val();
                let (ms, text) = v.split_once('|').unwrap_or(("0", &v));
                steps.push((ms.parse().unwrap_or(0), unescape(text)));
            }
            "--" => {
                argv.extend(args.by_ref());
                break;
            }
            other => argv.push(other.to_owned()),
        }
    }
    let Some(program) = argv.first().cloned() else {
        eprintln!(
            "usage: record [--cols N] [--rows N] [--cwd DIR] [--step 'MS|TEXT']... -- PROGRAM ARGS"
        );
        std::process::exit(2);
    };
    let spec = SpawnSpec {
        program: program.into(),
        args: argv[1..].to_vec(),
        cwd,
        ..SpawnSpec::default()
    };
    let size = TermSize::cells(cols, rows);
    let (pty, session) =
        spawn_session(spec, size, alacritty(size, BackendConfig::default()), || {})?;
    for (ms, text) in steps {
        std::thread::sleep(Duration::from_millis(ms));
        pty.write(text);
    }
    let deadline = Instant::now() + Duration::from_millis(tail);
    while Instant::now() < deadline && session.exit_status().is_none() {
        std::thread::sleep(Duration::from_millis(20));
    }
    pty.hangup();
    std::thread::sleep(Duration::from_millis(100));
    Ok(())
}
