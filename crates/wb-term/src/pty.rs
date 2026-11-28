//! A pseudo-terminal running one child (`portable-pty`), with reader, writer and waiter threads.
use std::io;
use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};

pub use portable_pty::ExitStatus;

use crate::TermSize;
use crate::session::{reader_loop, writer_loop};

/// What to run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpawnSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    /// Set after the terminal defaults, so they can override them.
    pub env: Vec<(String, String)>,
    /// Removed last.
    pub env_remove: Vec<String>,
}

/// Where a [`Pty`]'s reader thread delivers output. Called on that thread.
pub trait OutputSink: Send + Sync {
    fn bytes(&self, data: &[u8]);
    /// Once, after the child exited and its output was delivered (or 500 ms passed).
    fn exited(&self, status: ExitStatus);
}

/// A cheap handle that queues bytes for the writer thread.
#[derive(Clone, Debug)]
pub struct PtyWriter(pub(crate) Sender<Vec<u8>>);

impl PtyWriter {
    /// Never blocks; bytes are dropped once the writer thread has stopped.
    pub fn write(&self, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            let _ = self.0.send(bytes);
        }
    }

    /// Encode `text` as a non-submitting draft paste (D-22) and queue it for the writer thread.
    ///
    /// Returns [`io::ErrorKind::BrokenPipe`] if the writer thread has already stopped.
    pub fn paste_draft(&self, text: &str, bracketed: bool) -> io::Result<()> {
        let bytes = crate::input::encode_draft_paste(text, bracketed);
        if bytes.is_empty() {
            return Ok(());
        }
        self.0
            .send(bytes)
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "terminal PTY writer closed"))
    }
}

/// The variable a fixture capture sets: the reader thread appends raw output to this file.
pub const RECORD_ENV: &str = "WB_TERM_RECORD";

/// The environment the child gets: `inherited`, minus `CLICKHOUSECTL_ACTOR` (WB-045 sets it
/// per session), plus the terminal's identity, a UTF-8 `LANG` when nothing inherited is UTF-8
/// (Finder-launched apps have no locale), then `spec.env`, then `spec.env_remove`.
pub fn child_env(
    inherited: impl IntoIterator<Item = (String, String)>,
    spec: &SpawnSpec,
) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = inherited
        .into_iter()
        .filter(|(k, _)| k != "CLICKHOUSECTL_ACTOR")
        .collect();
    let utf8 = |v: &str| {
        let v = v.to_ascii_lowercase();
        v.contains("utf-8") || v.contains("utf8")
    };
    let locale = ["LC_ALL", "LC_CTYPE", "LANG"].iter().find_map(|k| {
        env.iter()
            .find(|(n, v)| n == k && !v.is_empty())
            .map(|(_, v)| v.clone())
    });
    let mut set = |k: &str, v: &str| {
        env.retain(|(n, _)| n != k);
        env.push((k.to_owned(), v.to_owned()));
    };
    set("TERM", "xterm-256color");
    set("COLORTERM", "truecolor");
    set("TERM_PROGRAM", "ClickHouseWorkbench");
    set("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"));
    if !locale.as_deref().is_some_and(utf8) {
        set("LANG", "en_US.UTF-8");
    }
    for (k, v) in &spec.env {
        set(k, v);
    }
    env.retain(|(k, _)| !spec.env_remove.contains(k));
    env
}

/// A running child in a pseudo-terminal.
pub struct Pty {
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: PtyWriter,
    pid: Option<u32>,
    killer: Arc<Mutex<Box<dyn ChildKiller + Send + Sync>>>,
    status: Arc<Mutex<Option<ExitStatus>>>,
    last_resize: Mutex<Option<(Instant, TermSize)>>,
}

impl std::fmt::Debug for Pty {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pty")
            .field("pid", &self.pid)
            .finish_non_exhaustive()
    }
}

fn pty_size(size: TermSize) -> PtySize {
    let s = size.clamped();
    PtySize {
        rows: s.rows,
        cols: s.cols,
        pixel_width: s.cols * s.cell_w_px,
        pixel_height: s.rows * s.cell_h_px,
    }
}

fn io_err(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

impl Pty {
    /// Open a PTY, start `spec` in it, and start the reader (64 KiB reads into `sink`), writer
    /// (drains [`Pty::write`]) and waiter (reports the exit) threads.
    pub fn spawn(spec: SpawnSpec, size: TermSize, sink: Arc<dyn OutputSink>) -> io::Result<Pty> {
        let pair = native_pty_system()
            .openpty(pty_size(size))
            .map_err(io_err)?;
        let mut cmd = CommandBuilder::new(&spec.program);
        cmd.args(&spec.args);
        cmd.cwd(&spec.cwd);
        cmd.env_clear();
        for (k, v) in child_env(std::env::vars(), &spec) {
            cmd.env(k, v);
        }
        let mut child = pair.slave.spawn_command(cmd).map_err(io_err)?;
        // Our copy of the slave must close, or the reader never sees EOF.
        drop(pair.slave);
        let master = pair.master;
        let reader = master.try_clone_reader().map_err(io_err)?;
        let out = master.take_writer().map_err(io_err)?;
        let pid = child.process_id();
        let killer = Arc::new(Mutex::new(child.clone_killer()));
        let status = Arc::new(Mutex::new(None));

        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        thread::Builder::new()
            .name("wb-term-writer".into())
            .spawn(move || writer_loop(rx, out))?;

        let record = std::env::var_os(RECORD_ENV).and_then(|p| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(p)
                .ok()
        });
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let reader_sink = sink.clone();
        thread::Builder::new()
            .name("wb-term-reader".into())
            .spawn(move || {
                reader_loop(reader, reader_sink.as_ref(), record);
                let _ = done_tx.send(());
            })?;

        let waiter_status = status.clone();
        thread::Builder::new()
            .name("wb-term-waiter".into())
            .spawn(move || {
                let st = child
                    .wait()
                    .unwrap_or_else(|_| ExitStatus::with_exit_code(1));
                if let Ok(mut s) = waiter_status.lock() {
                    *s = Some(st.clone());
                }
                // Let the reader drain what the child wrote before it exited.
                let _ = done_rx.recv_timeout(Duration::from_millis(500));
                sink.exited(st);
            })?;

        Ok(Pty {
            master: Mutex::new(master),
            writer: PtyWriter(tx),
            pid,
            killer,
            status,
            last_resize: Mutex::new(None),
        })
    }

    /// Queue bytes for the child; never blocks.
    pub fn write(&self, bytes: Vec<u8>) {
        self.writer.write(bytes);
    }

    /// Encode `text` as a non-submitting draft paste (D-22) and queue it for the child.
    ///
    /// Uses bracketed paste (`\x1b[200~…\x1b[201~`) when `bracketed` is `true`, and flattens
    /// internal newlines to spaces when `false`. Trailing newlines are always stripped so the
    /// draft never auto-submits.
    pub fn paste_draft(&self, text: &str, bracketed: bool) -> io::Result<()> {
        self.writer.paste_draft(text, bracketed)
    }

    /// A handle for writing from elsewhere (a session answering device reports).
    pub fn writer(&self) -> PtyWriter {
        self.writer.clone()
    }

    /// Set the PTY's window size (`TIOCSWINSZ`, which sends the child `SIGWINCH`).
    pub fn resize(&self, size: TermSize) -> io::Result<()> {
        if let Ok(mut last) = self.last_resize.lock() {
            *last = Some((Instant::now(), size));
        }
        let m = self.master.lock().map_err(io_err)?;
        m.resize(pty_size(size)).map_err(io_err)
    }

    /// [`Pty::resize`] at most every 50 ms during a live window drag: returns `false` when the
    /// call was skipped, so the caller sends the final size again once the drag ends.
    pub fn resize_throttled(&self, size: TermSize) -> io::Result<bool> {
        let recent = self
            .last_resize
            .lock()
            .ok()
            .and_then(|l| *l)
            .is_some_and(|(t, s)| s == size || t.elapsed() < Duration::from_millis(50));
        if recent {
            return Ok(false);
        }
        self.resize(size).map(|_| true)
    }

    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// The PTY's foreground process group (`tcgetpgrp`): differs from [`Pty::pid`] while the
    /// shell runs a job.
    pub fn foreground_process_group(&self) -> Option<i32> {
        self.master.lock().ok()?.process_group_leader()
    }

    /// The exit status once the child has exited.
    pub fn try_wait(&self) -> Option<ExitStatus> {
        self.status.lock().ok()?.clone()
    }

    /// SIGHUP to the child's process group (and the foreground group), SIGKILL after 2 s.
    pub fn hangup(&self) {
        if self.try_wait().is_some() {
            return;
        }
        let groups: Vec<i32> = self
            .pid
            .map(|p| p as i32)
            .into_iter()
            .chain(self.foreground_process_group())
            .filter(|&g| g > 1)
            .collect();
        signal_groups(&groups, libc::SIGHUP);
        let status = self.status.clone();
        let killer = self.killer.clone();
        let _ = thread::Builder::new()
            .name("wb-term-hangup".into())
            .spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(2);
                while Instant::now() < deadline {
                    if status.lock().map(|s| s.is_some()).unwrap_or(true) {
                        return;
                    }
                    thread::sleep(Duration::from_millis(25));
                }
                signal_groups(&groups, libc::SIGKILL);
                if let Ok(mut k) = killer.lock() {
                    let _ = k.kill();
                }
            });
    }
}

fn signal_groups(groups: &[i32], sig: i32) {
    for &g in groups {
        // SAFETY: `kill` takes plain integers; a negative pid addresses the process group `g`
        // (always > 1 here, so never "every process"). A stale group only yields ESRCH.
        unsafe {
            libc::kill(-g, sig);
        }
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        self.hangup();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get<'a>(env: &'a [(String, String)], k: &str) -> Option<&'a str> {
        env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str())
    }

    fn kv(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn env_defaults_and_overrides() {
        let spec = SpawnSpec {
            env: kv(&[("TERM_PROGRAM_VERSION", "9.9"), ("FOO", "bar")]),
            env_remove: vec!["SECRET".into()],
            ..SpawnSpec::default()
        };
        let env = child_env(
            kv(&[
                ("PATH", "/usr/bin"),
                ("CLICKHOUSECTL_ACTOR", "agent:x"),
                ("SECRET", "s"),
                ("TERM", "dumb"),
            ]),
            &spec,
        );
        assert_eq!(get(&env, "TERM"), Some("xterm-256color"));
        assert_eq!(get(&env, "COLORTERM"), Some("truecolor"));
        assert_eq!(get(&env, "TERM_PROGRAM"), Some("ClickHouseWorkbench"));
        assert_eq!(get(&env, "TERM_PROGRAM_VERSION"), Some("9.9"));
        assert_eq!(get(&env, "LANG"), Some("en_US.UTF-8"));
        assert_eq!(get(&env, "FOO"), Some("bar"));
        assert_eq!(get(&env, "PATH"), Some("/usr/bin"));
        assert_eq!(get(&env, "CLICKHOUSECTL_ACTOR"), None);
        assert_eq!(get(&env, "SECRET"), None);
        assert_eq!(env.iter().filter(|(k, _)| k == "TERM").count(), 1);
    }

    #[test]
    fn env_keeps_an_inherited_utf8_locale() {
        let env = child_env(kv(&[("LC_ALL", "de_DE.utf8")]), &SpawnSpec::default());
        assert_eq!(get(&env, "LANG"), None);
        let env = child_env(kv(&[("LANG", "C")]), &SpawnSpec::default());
        assert_eq!(get(&env, "LANG"), Some("en_US.UTF-8"));
    }

    #[test]
    fn writer_paste_draft_encodes_and_reports_closed_pipe() {
        let (tx, rx) = mpsc::channel();
        let writer = PtyWriter(tx);

        assert!(writer.paste_draft("line 1\r\nline 2\n", true).is_ok());
        assert_eq!(
            rx.try_recv().ok(),
            Some(b"\x1b[200~line 1\nline 2\x1b[201~".to_vec())
        );

        assert!(writer.paste_draft("line 1\r\nline 2\n", false).is_ok());
        assert_eq!(rx.try_recv().ok(), Some(b"line 1 line 2".to_vec()));

        // Empty or newline-only drafts are a no-op and queue nothing.
        assert!(writer.paste_draft("\r\n\n", true).is_ok());
        assert!(rx.try_recv().is_err());

        drop(rx);
        let err = writer.paste_draft("draft", true).err();
        assert_eq!(err.map(|e| e.kind()), Some(io::ErrorKind::BrokenPipe));
    }
}
