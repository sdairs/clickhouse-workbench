//! `wb-bridge-stdio`: the MCP stdio shim agent harnesses launch from their MCP config (WB-044).
//!
//! Reads `WB_BRIDGE_SOCKET`, `WB_BRIDGE_SESSION` and `WB_BRIDGE_TOKEN`, connects to the
//! workbench's bridge socket (retrying for 2 s), sends the hello line, then copies stdin → socket
//! and socket → stdout byte for byte until either side closes. No Tokio, no Rune: it starts in
//! milliseconds. When the app isn't running it says so on stderr and exits 1, which harnesses
//! show as a failed MCP server.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use wb_bridge::{ENV_SESSION, ENV_SOCKET, ENV_TOKEN, hello};

const RETRY_FOR: Duration = Duration::from_secs(2);

fn main() -> ExitCode {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let (Some(socket), Some(session), Some(token)) =
        (var(ENV_SOCKET), var(ENV_SESSION), var(ENV_TOKEN))
    else {
        eprintln!(
            "wb-bridge-stdio: set {ENV_SOCKET}, {ENV_SESSION} and {ENV_TOKEN} (ClickHouse Workbench sets them for agent sessions it starts)"
        );
        return ExitCode::from(2);
    };
    let start = Instant::now();
    let stream = loop {
        match UnixStream::connect(&socket) {
            Ok(s) => break s,
            Err(_) if start.elapsed() < RETRY_FOR => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => {
                eprintln!("ClickHouse Workbench is not running (no bridge at {socket})");
                return ExitCode::from(1);
            }
        }
    };
    match pump(stream, &session, &token) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("wb-bridge-stdio: {e}");
            ExitCode::from(1)
        }
    }
}

fn pump(stream: UnixStream, session: &str, token: &str) -> io::Result<()> {
    let mut up = stream.try_clone()?;
    up.write_all(format!("{}\n", hello::line(session, token)).as_bytes())?;
    let mut down = stream;
    // stdin → socket on its own thread; when stdin ends, half-close so the bridge sees EOF.
    std::thread::spawn(move || {
        let _ = copy(&mut io::stdin().lock(), &mut up);
        let _ = up.shutdown(std::net::Shutdown::Write);
    });
    // socket → stdout here: the bridge closing (EOF, revocation) ends the shim.
    copy(&mut down, &mut io::stdout().lock())
}

/// `io::copy`, flushing after every read so each MCP line reaches the other side at once.
fn copy(r: &mut impl Read, w: &mut impl Write) -> io::Result<()> {
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = match r.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        w.write_all(&buf[..n])?;
        w.flush()?;
    }
}
