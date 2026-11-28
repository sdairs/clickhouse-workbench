//! `wb-bridge-hook`: tiny one-shot hook forwarder invoked by ephemeral harness hooks (D-22).
//!
//! Example: `wb-bridge-hook --harness claude-code --event PreToolUse`
//!
//! Reads bounded hook JSON from stdin (at most 256 KiB, 500 ms timeout), parses and redacts it
//! into a [`wb_bridge::HookEvent`], connects to `WB_BRIDGE_SOCKET` with `WB_BRIDGE_SESSION` and
//! `WB_BRIDGE_TOKEN` (500 ms timeout), sends a one-shot `wb_hook` line, reads the reply, and
//! exits `0`.
//!
//! **Fail-open silently:** any missing environment variable, missing socket, malformed input, or
//! timeout causes a silent exit `0` with nothing written to stdout or stderr so the user's agent
//! session is never disrupted.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::process::ExitCode;
use std::sync::mpsc;
use std::time::Duration;

use serde_json::Value;
use wb_bridge::{ENV_SESSION, ENV_SOCKET, ENV_TOKEN, HookEvent, hello};

const STDIN_TIMEOUT: Duration = Duration::from_millis(500);
const SOCKET_TIMEOUT: Duration = Duration::from_millis(500);
const MAX_STDIN_BYTES: u64 = 256 * 1024;
const MAX_REPLY_BYTES: u64 = 1024;

struct CliArgs {
    harness: String,
    event: String,
}

fn parse_args() -> CliArgs {
    let mut harness = String::new();
    let mut event = String::new();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        if let Some(v) = arg.strip_prefix("--harness=") {
            harness = v.to_owned();
        } else if let Some(v) = arg.strip_prefix("--event=") {
            event = v.to_owned();
        } else {
            match arg.as_str() {
                "--harness" => {
                    if let Some(v) = it.next() {
                        harness = v;
                    }
                }
                "--event" => {
                    if let Some(v) = it.next() {
                        event = v;
                    }
                }
                _ => {}
            }
        }
    }
    CliArgs { harness, event }
}

fn read_stdin_bounded() -> Option<Vec<u8>> {
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let stdin = io::stdin();
        let res = stdin.lock().take(MAX_STDIN_BYTES).read_to_end(&mut buf);
        let _ = tx.send(res.ok().map(|_| buf));
    });
    match rx.recv_timeout(STDIN_TIMEOUT) {
        Ok(Some(bytes)) => Some(bytes),
        _ => None,
    }
}

fn run() -> Option<()> {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let (socket, session, token) = (var(ENV_SOCKET)?, var(ENV_SESSION)?, var(ENV_TOKEN)?);
    let args = parse_args();

    let stdin_bytes = read_stdin_bounded()?;
    let raw: Value = if stdin_bytes.iter().all(u8::is_ascii_whitespace) {
        Value::Object(serde_json::Map::new())
    } else {
        serde_json::from_slice(&stdin_bytes)
            .unwrap_or_else(|_| Value::Object(serde_json::Map::new()))
    };

    let event = HookEvent::from_claude_hook_json(&args.event, &raw, &args.harness);
    let payload = format!("{}\n", hello::hook_line(&session, &token, &event));

    let mut stream = UnixStream::connect(&socket).ok()?;
    let _ = stream.set_write_timeout(Some(SOCKET_TIMEOUT));
    let _ = stream.set_read_timeout(Some(SOCKET_TIMEOUT));
    stream.write_all(payload.as_bytes()).ok()?;
    stream.flush().ok()?;

    let mut reader = BufReader::new(stream.take(MAX_REPLY_BYTES));
    let mut reply = String::new();
    let _ = reader.read_line(&mut reply);
    Some(())
}

fn main() -> ExitCode {
    let _ = run();
    ExitCode::SUCCESS
}
