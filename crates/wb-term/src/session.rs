//! The PTY threads, and [`TermSession`]: a backend fed by the reader thread and polled by the UI.
use std::fs::File;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::thread;
use std::time::Instant;

use crate::TermSize;
use crate::backend::VtBackend;
use crate::pty::{ExitStatus, OutputSink, Pty, PtyWriter, SpawnSpec};
use crate::snapshot::{Damage, GridSnapshot, TermEvent};

/// Read size, and the most the reader feeds per lock hold.
pub(crate) const CHUNK: usize = 64 * 1024;

/// Blocking reads into a 64 KiB buffer until EOF or an error (EIO once the child is gone).
pub(crate) fn reader_loop(
    mut reader: Box<dyn Read + Send>,
    sink: &dyn OutputSink,
    mut record: Option<File>,
) {
    let mut buf = vec![0u8; CHUNK];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if let Some(f) = record.as_mut()
                    && f.write_all(&buf[..n]).is_err()
                {
                    record = None;
                }
                sink.bytes(&buf[..n]);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

/// Drains the write queue into the PTY in chunks of at most 64 KiB, so a child that stops
/// reading blocks only this thread.
pub(crate) fn writer_loop(rx: Receiver<Vec<u8>>, mut out: Box<dyn Write + Send>) {
    while let Ok(bytes) = rx.recv() {
        for chunk in bytes.chunks(CHUNK) {
            if out.write_all(chunk).and_then(|_| out.flush()).is_err() {
                return;
            }
        }
    }
}

type Waker = Box<dyn Fn() + Send + Sync>;

/// A terminal session: the backend behind a mutex, fed by the PTY reader thread, polled by the
/// UI once per frame. Implements [`OutputSink`].
///
/// The reader wakes the UI only while the session is visible and only if no wake is pending;
/// [`TermSession::poll`] clears the pending flag. Device reports (`PtyWrite`) go straight back to
/// the PTY from the reader thread, so a hidden session still answers `CSI 6 n`.
pub struct TermSession {
    backend: Mutex<Box<dyn VtBackend>>,
    waker: Waker,
    wake_pending: AtomicBool,
    visible: AtomicBool,
    dirty: AtomicBool,
    writer: Mutex<WriterSlot>,
    events: Mutex<Vec<TermEvent>>,
    exit: Mutex<Option<ExitStatus>>,
    sync_tx: Mutex<Option<Sender<Instant>>>,
    me: Weak<TermSession>,
}

enum WriterSlot {
    /// Replies queued before the PTY existed.
    Pending(Vec<u8>),
    Ready(PtyWriter),
}

/// Events kept for the UI before old ones are dropped.
const MAX_EVENTS: usize = 1024;

impl TermSession {
    /// A session over `backend`; `waker` asks the UI for a frame (Rune's `Waker`).
    pub fn new(
        backend: Box<dyn VtBackend>,
        waker: impl Fn() + Send + Sync + 'static,
    ) -> Arc<TermSession> {
        Arc::new_cyclic(|me| TermSession {
            backend: Mutex::new(backend),
            waker: Box::new(waker),
            wake_pending: AtomicBool::new(false),
            visible: AtomicBool::new(true),
            dirty: AtomicBool::new(true),
            writer: Mutex::new(WriterSlot::Pending(Vec::new())),
            events: Mutex::new(Vec::new()),
            exit: Mutex::new(None),
            sync_tx: Mutex::new(None),
            me: me.clone(),
        })
    }

    /// Where device reports go; replies queued before this are flushed now.
    pub fn attach_writer(&self, w: PtyWriter) {
        if let Ok(mut slot) = self.writer.lock()
            && let WriterSlot::Pending(buf) =
                std::mem::replace(&mut *slot, WriterSlot::Ready(w.clone()))
        {
            w.write(buf);
        }
    }

    /// Hidden sessions keep parsing but never wake the UI; showing one wakes it once.
    pub fn set_visible(&self, visible: bool) {
        let was = self.visible.swap(visible, Ordering::AcqRel);
        if visible && !was {
            self.wake();
        }
    }

    /// Whether output arrived since the last poll (hidden tabs' activity dot).
    pub fn has_unseen_output(&self) -> bool {
        self.dirty.load(Ordering::Acquire)
    }

    fn wake(&self) {
        if self.visible.load(Ordering::Acquire) && !self.wake_pending.swap(true, Ordering::AcqRel) {
            (self.waker)();
        }
    }

    fn lock(&self) -> MutexGuard<'_, Box<dyn VtBackend>> {
        self.backend.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Copy damaged rows into `snap` and drain events into `events`. Returns whether anything
    /// changed. One lock per call; call once per frame while the terminal is visible.
    pub fn poll(&self, snap: &mut GridSnapshot, events: &mut Vec<TermEvent>) -> bool {
        self.wake_pending.store(false, Ordering::Release);
        self.dirty.store(false, Ordering::Release);
        let seq = snap.seq;
        let damage = self.lock().snapshot(snap);
        let n = events.len();
        if let Ok(mut q) = self.events.lock() {
            events.append(&mut q);
        }
        damage != Damage::None || snap.seq != seq || events.len() != n
    }

    /// Run `f` with the backend locked (resize, scroll, selection, copy, find).
    pub fn with_backend<R>(&self, f: impl FnOnce(&mut dyn VtBackend) -> R) -> R {
        let mut b = self.lock();
        let r = f(b.as_mut());
        drop(b);
        r
    }

    /// Whether the terminal application currently has bracketed paste mode (DEC mode 2004) enabled.
    pub fn bracketed_paste_mode(&self) -> bool {
        self.lock().bracketed_paste_mode()
    }

    /// Encode `text` as a non-submitting draft paste using the backend's current bracketed-paste
    /// mode and write it to the attached PTY (D-22).
    pub fn paste_draft(&self, text: &str) -> io::Result<()> {
        let bracketed = self.bracketed_paste_mode();
        let bytes = crate::input::encode_draft_paste(text, bracketed);
        if bytes.is_empty() {
            return Ok(());
        }
        let mut slot = self.writer.lock().unwrap_or_else(|p| p.into_inner());
        match &mut *slot {
            WriterSlot::Ready(w) => w.0.send(bytes).map_err(|_| {
                io::Error::new(io::ErrorKind::BrokenPipe, "terminal PTY writer closed")
            }),
            WriterSlot::Pending(buf) => {
                buf.extend(bytes);
                Ok(())
            }
        }
    }

    /// The child's exit status once it exited.
    pub fn exit_status(&self) -> Option<ExitStatus> {
        self.exit.lock().ok()?.clone()
    }

    fn route(&self, evs: Vec<TermEvent>) {
        let mut reply = Vec::new();
        let mut keep = Vec::new();
        for e in evs {
            match e {
                TermEvent::PtyWrite(b) => reply.extend(b),
                other => keep.push(other),
            }
        }
        if !reply.is_empty()
            && let Ok(mut slot) = self.writer.lock()
        {
            match &mut *slot {
                WriterSlot::Ready(w) => w.write(reply),
                WriterSlot::Pending(buf) => buf.extend(reply),
            }
        }
        if !keep.is_empty()
            && let Ok(mut q) = self.events.lock()
        {
            q.extend(keep);
            let over = q.len().saturating_sub(MAX_EVENTS);
            q.drain(..over);
        }
    }

    /// A synchronized update is open: make sure it is flushed at its deadline even if no more
    /// output arrives.
    fn arm_sync(&self, deadline: Instant) {
        let Ok(mut tx) = self.sync_tx.lock() else {
            return;
        };
        if let Some(t) = tx.as_ref()
            && t.send(deadline).is_ok()
        {
            return;
        }
        let (t, rx) = mpsc::channel::<Instant>();
        let _ = t.send(deadline);
        let me = self.me.clone();
        let spawned = thread::Builder::new()
            .name("wb-term-sync".into())
            .spawn(move || sync_ticker(rx, me));
        if spawned.is_ok() {
            *tx = Some(t);
        }
    }
}

fn sync_ticker(rx: Receiver<Instant>, me: Weak<TermSession>) {
    let mut deadline: Option<Instant> = None;
    loop {
        let msg = match deadline {
            Some(d) => rx.recv_timeout(d.saturating_duration_since(Instant::now())),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match msg {
            Ok(d) => deadline = Some(d),
            Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {
                deadline = None;
                let Some(s) = me.upgrade() else { return };
                let mut evs = Vec::new();
                {
                    let mut b = s.lock();
                    if b.sync_deadline().is_some_and(|d| d <= Instant::now()) {
                        b.flush_sync();
                    }
                    b.drain_events(&mut evs);
                }
                s.route(evs);
                s.dirty.store(true, Ordering::Release);
                s.wake();
            }
        }
    }
}

impl OutputSink for TermSession {
    fn bytes(&self, data: &[u8]) {
        for chunk in data.chunks(CHUNK) {
            let mut evs = Vec::new();
            let deadline = {
                let mut b = self.lock();
                b.feed(chunk);
                b.drain_events(&mut evs);
                b.sync_deadline()
            };
            self.route(evs);
            if let Some(d) = deadline {
                self.arm_sync(d);
            }
        }
        self.dirty.store(true, Ordering::Release);
        self.wake();
    }

    fn exited(&self, status: ExitStatus) {
        if let Ok(mut e) = self.exit.lock() {
            *e = Some(status);
        }
        self.dirty.store(true, Ordering::Release);
        // Exit matters even for a hidden tab (its title shows "exited").
        if !self.wake_pending.swap(true, Ordering::AcqRel) {
            (self.waker)();
        }
    }
}

/// Spawn `spec` in a PTY feeding a new session over `backend`.
pub fn spawn_session(
    spec: SpawnSpec,
    size: TermSize,
    backend: Box<dyn VtBackend>,
    waker: impl Fn() + Send + Sync + 'static,
) -> io::Result<(Pty, Arc<TermSession>)> {
    let session = TermSession::new(backend, waker);
    let pty = Pty::spawn(spec, size, session.clone())?;
    session.attach_writer(pty.writer());
    Ok((pty, session))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;
    use crate::backend::{BackendConfig, alacritty};

    #[test]
    fn reader_records_raw_output_and_feeds_the_sink() {
        let dir = std::env::temp_dir().join(format!("wb-term-rec-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("out.bin");
        let file = File::create(&path).ok();
        let wakes = Arc::new(AtomicUsize::new(0));
        let w = wakes.clone();
        let session = TermSession::new(
            alacritty(TermSize::cells(20, 3), BackendConfig::default()),
            move || {
                w.fetch_add(1, Ordering::SeqCst);
            },
        );
        let input: Box<dyn Read + Send> = Box::new(io::Cursor::new(b"hi\x1b[31m!\x1b[6n".to_vec()));
        reader_loop(input, session.as_ref(), file);
        assert_eq!(
            std::fs::read(&path).ok().as_deref(),
            Some(&b"hi\x1b[31m!\x1b[6n"[..])
        );
        let _ = std::fs::remove_dir_all(&dir);

        // Woken once; a second chunk while the wake is pending doesn't wake again.
        session.bytes(b"x");
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        let mut snap = GridSnapshot::default();
        let mut events = Vec::new();
        assert!(session.poll(&mut snap, &mut events));
        assert_eq!(snap.rows[0].text(), "hi!x");

        // The CPR reply waited for the writer and is flushed on attach.
        let (tx, rx) = mpsc::channel();
        session.attach_writer(PtyWriter(tx));
        assert_eq!(rx.try_recv().ok(), Some(b"\x1b[1;4R".to_vec()));

        // Hidden: parses, doesn't wake; showing wakes.
        session.set_visible(false);
        session.bytes(b"y");
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        assert!(session.has_unseen_output());
        session.set_visible(true);
        assert_eq!(wakes.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn stalled_sync_is_flushed_by_the_ticker() {
        let wakes = Arc::new(AtomicUsize::new(0));
        let w = wakes.clone();
        let session = TermSession::new(
            alacritty(TermSize::cells(20, 3), BackendConfig::default()),
            move || {
                w.fetch_add(1, Ordering::SeqCst);
            },
        );
        session.bytes(b"\x1b[?2026hheld");
        let mut snap = GridSnapshot::default();
        let mut events = Vec::new();
        session.poll(&mut snap, &mut events);
        assert_eq!(snap.rows[0].text(), "");
        let deadline = Instant::now() + std::time::Duration::from_secs(2);
        while wakes.load(Ordering::SeqCst) < 2 && Instant::now() < deadline {
            thread::sleep(std::time::Duration::from_millis(10));
        }
        session.poll(&mut snap, &mut events);
        assert_eq!(snap.rows[0].text(), "held");
    }

    #[test]
    fn session_tracks_bracketed_paste_mode_and_injects_drafts() {
        let session = TermSession::new(
            alacritty(TermSize::cells(40, 5), BackendConfig::default()),
            || {},
        );
        let (tx, rx) = mpsc::channel();
        session.attach_writer(PtyWriter(tx));

        assert!(!session.bracketed_paste_mode());
        assert!(session.paste_draft("first\nsecond\n").is_ok());
        assert_eq!(rx.try_recv().ok(), Some(b"first second".to_vec()));

        session.bytes(b"\x1b[?2004h");
        assert!(session.bracketed_paste_mode());
        assert!(session.paste_draft("first\r\nsecond\r\n").is_ok());
        assert_eq!(
            rx.try_recv().ok(),
            Some(b"\x1b[200~first\nsecond\x1b[201~".to_vec())
        );

        session.bytes(b"\x1b[?2004l");
        assert!(!session.bracketed_paste_mode());
        assert!(session.paste_draft("a\rb\n").is_ok());
        assert_eq!(rx.try_recv().ok(), Some(b"a b".to_vec()));
    }
}
