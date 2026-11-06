//! Replaying recorded PTY output (`WB_TERM_RECORD` files) into a backend: fixture tests,
//! headless scenes, and WB-051's fake agent (which steps it on a virtual clock).
use std::io;
use std::path::Path;

use crate::backend::VtBackend;
use crate::session::CHUNK;
use crate::snapshot::{GridSnapshot, TermEvent};

/// A recorded byte stream and how far it has been fed.
#[derive(Clone, Debug, Default)]
pub struct Replay {
    bytes: Vec<u8>,
    pos: usize,
}

impl Replay {
    pub fn new(bytes: Vec<u8>) -> Replay {
        Replay { bytes, pos: 0 }
    }

    pub fn open(path: impl AsRef<Path>) -> io::Result<Replay> {
        Ok(Replay::new(std::fs::read(path)?))
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn is_done(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    /// Feed up to `max` more bytes (in reader-sized chunks); returns how many were fed.
    pub fn step(&mut self, backend: &mut dyn VtBackend, max: usize) -> usize {
        let end = (self.pos + max).min(self.bytes.len());
        for chunk in self.bytes[self.pos..end].chunks(CHUNK) {
            backend.feed(chunk);
        }
        let n = end - self.pos;
        self.pos = end;
        n
    }

    /// Feed the rest, then flush any synchronized update left open, as the reader's sync
    /// timeout would.
    pub fn finish(&mut self, backend: &mut dyn VtBackend) {
        self.step(backend, usize::MAX - self.pos);
        backend.flush_sync();
    }

    /// Replay all of `bytes` into `backend` and return the final snapshot and events
    /// (`PtyWrite` replies included).
    pub fn run(bytes: &[u8], backend: &mut dyn VtBackend) -> (GridSnapshot, Vec<TermEvent>) {
        let mut r = Replay::new(bytes.to_vec());
        r.finish(backend);
        let mut snap = GridSnapshot::default();
        backend.snapshot(&mut snap);
        let mut events = Vec::new();
        backend.drain_events(&mut events);
        (snap, events)
    }
}
