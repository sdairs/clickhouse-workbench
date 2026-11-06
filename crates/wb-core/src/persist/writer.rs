//! The two stores: [`DiskStore`], whose writes go through one background thread, and
//! [`MemoryStore`].

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use super::atomic::{clean_temps, quarantine_at, unix_now, write_atomic};
use super::jsonl::{JsonlFile, ROTATE_AT, append_to, read_from};
use super::paths::{FileKind, Paths};
use super::{CORRUPT_KEEP, RawStore};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How many write errors [`DiskStore::errors`] remembers.
const ERRORS_KEPT: usize = 8;

enum Msg {
    /// `pending[kind]` has bytes to write (or had: a later message may have taken them).
    Write(FileKind),
    Append(JsonlFile, Vec<u8>),
    Flush(Sender<()>),
}

struct Shared {
    paths: Paths,
    /// The newest queued bytes per file: queued writes coalesce here, last value wins.
    pending: Mutex<BTreeMap<FileKind, Vec<u8>>>,
    /// Held around every disk operation, so a read never sees a half-landed write.
    io: Mutex<()>,
    errors: Mutex<Vec<String>>,
    rotate_at: u64,
}

impl Shared {
    fn note(&self, what: &str, path: &Path, e: &io::Error) {
        let mut errs = lock(&self.errors);
        if errs.len() == ERRORS_KEPT {
            errs.remove(0);
        }
        errs.push(format!("{what} {}: {e}", path.display()));
    }

    fn run(&self, rx: Receiver<Msg>) {
        for msg in rx {
            match msg {
                Msg::Write(kind) => {
                    let _io = lock(&self.io);
                    let Some(bytes) = lock(&self.pending).remove(&kind) else {
                        continue;
                    };
                    let path = self.paths.file(kind);
                    if let Err(e) = write_atomic(&path, &bytes) {
                        self.note("write", &path, &e);
                    }
                }
                Msg::Append(f, line) => {
                    let _io = lock(&self.io);
                    let path = f.path(&self.paths);
                    if let Err(e) = append_to(&path, &line, self.rotate_at) {
                        self.note("append", &path, &e);
                    }
                }
                Msg::Flush(ack) => {
                    let _ = ack.send(());
                }
            }
        }
    }
}

/// Files under a [`Paths`] root. Writes and appends queue to one `chwb-persist` thread, so the
/// UI thread never waits on the disk after startup; reads are synchronous. Opening removes temp
/// files a crashed run left behind. The root is created (0700) on the first write.
pub struct DiskStore {
    shared: Arc<Shared>,
    tx: Option<Sender<Msg>>,
    thread: Option<JoinHandle<()>>,
}

impl DiskStore {
    pub fn open(paths: Paths) -> DiskStore {
        DiskStore::with_rotation(paths, ROTATE_AT)
    }

    /// [`DiskStore::open`] with JSON lines files rotating at `rotate_at` bytes (tests).
    pub fn with_rotation(paths: Paths, rotate_at: u64) -> DiskStore {
        clean_temps(&paths.root);
        clean_temps(&paths.history_dir());
        let shared = Arc::new(Shared {
            paths,
            pending: Mutex::new(BTreeMap::new()),
            io: Mutex::new(()),
            errors: Mutex::new(Vec::new()),
            rotate_at,
        });
        let (tx, rx) = mpsc::channel();
        let worker = shared.clone();
        let thread = std::thread::Builder::new()
            .name("chwb-persist".into())
            .spawn(move || worker.run(rx));
        match thread {
            Ok(t) => DiskStore {
                shared,
                tx: Some(tx),
                thread: Some(t),
            },
            Err(e) => {
                // No thread: every message is handled when it is sent, on the caller's thread.
                let path = shared.paths.root.clone();
                shared.note("spawn writer for", &path, &e);
                DiskStore {
                    shared,
                    tx: None,
                    thread: None,
                }
            }
        }
    }

    pub fn paths(&self) -> &Paths {
        &self.shared.paths
    }

    /// The most recent write and append failures, oldest first.
    pub fn errors(&self) -> Vec<String> {
        lock(&self.shared.errors).clone()
    }

    fn send(&self, msg: Msg) {
        match &self.tx {
            Some(tx) => {
                if let Err(mpsc::SendError(msg)) = tx.send(msg) {
                    self.inline(msg);
                }
            }
            None => self.inline(msg),
        }
    }

    fn inline(&self, msg: Msg) {
        let (tx, rx) = mpsc::channel();
        let _ = tx.send(msg);
        drop(tx);
        self.shared.run(rx);
    }
}

impl Drop for DiskStore {
    /// Lands everything queued, then stops the thread.
    fn drop(&mut self) {
        drop(self.tx.take());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl RawStore for DiskStore {
    fn read(&self, f: FileKind) -> io::Result<Option<Vec<u8>>> {
        let _io = lock(&self.shared.io);
        if let Some(bytes) = lock(&self.shared.pending).get(&f) {
            return Ok(Some(bytes.clone()));
        }
        match std::fs::read(self.shared.paths.file(f)) {
            Ok(b) => Ok(Some(b)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn write(&self, f: FileKind, bytes: Vec<u8>) {
        lock(&self.shared.pending).insert(f, bytes);
        self.send(Msg::Write(f));
    }

    fn quarantine(&self, f: FileKind) -> io::Result<PathBuf> {
        self.flush();
        let _io = lock(&self.shared.io);
        quarantine_at(&self.shared.paths.file(f), unix_now(), CORRUPT_KEEP)
    }

    fn append(&self, f: &JsonlFile, line: Vec<u8>) {
        self.send(Msg::Append(f.clone(), line));
    }

    fn read_lines(&self, f: &JsonlFile, max: usize) -> Vec<Vec<u8>> {
        self.flush();
        let _io = lock(&self.shared.io);
        read_from(&f.path(&self.shared.paths), max)
    }

    fn flush(&self) {
        let (ack, done) = mpsc::channel();
        self.send(Msg::Flush(ack));
        let _ = done.recv();
    }

    fn root(&self) -> Option<&Path> {
        Some(&self.shared.paths.root)
    }
}

#[derive(Default)]
struct Mem {
    files: BTreeMap<FileKind, Vec<u8>>,
    corrupt: BTreeMap<FileKind, Vec<Vec<u8>>>,
    lines: BTreeMap<JsonlFile, Vec<Vec<u8>>>,
    writes: usize,
}

/// Everything in memory: headless runs without `WB_HOME`, and tests. Never touches the disk.
#[derive(Default)]
pub struct MemoryStore {
    mem: Mutex<Mem>,
}

impl MemoryStore {
    /// A store holding `bytes` as `f`'s file (tests).
    pub fn with(f: FileKind, bytes: impl Into<Vec<u8>>) -> MemoryStore {
        let s = MemoryStore::default();
        lock(&s.mem).files.insert(f, bytes.into());
        s
    }

    /// How many whole-file writes landed.
    pub fn writes(&self) -> usize {
        lock(&self.mem).writes
    }

    /// The quarantined copies of `f`, oldest first.
    pub fn corrupt(&self, f: FileKind) -> Vec<Vec<u8>> {
        lock(&self.mem).corrupt.get(&f).cloned().unwrap_or_default()
    }
}

impl RawStore for MemoryStore {
    fn read(&self, f: FileKind) -> io::Result<Option<Vec<u8>>> {
        Ok(lock(&self.mem).files.get(&f).cloned())
    }

    fn write(&self, f: FileKind, bytes: Vec<u8>) {
        let mut m = lock(&self.mem);
        m.files.insert(f, bytes);
        m.writes += 1;
    }

    fn quarantine(&self, f: FileKind) -> io::Result<PathBuf> {
        let mut m = lock(&self.mem);
        let bytes = m
            .files
            .remove(&f)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, f.name()))?;
        let copies = m.corrupt.entry(f).or_default();
        copies.push(bytes);
        let excess = copies.len().saturating_sub(CORRUPT_KEEP);
        copies.drain(..excess);
        Ok(PathBuf::from(format!(
            "{}.corrupt-{}",
            f.name(),
            unix_now()
        )))
    }

    fn append(&self, f: &JsonlFile, line: Vec<u8>) {
        lock(&self.mem)
            .lines
            .entry(f.clone())
            .or_default()
            .push(line);
    }

    fn read_lines(&self, f: &JsonlFile, max: usize) -> Vec<Vec<u8>> {
        let m = lock(&self.mem);
        let Some(lines) = m.lines.get(f) else {
            return Vec::new();
        };
        lines.iter().rev().take(max).cloned().collect()
    }

    fn flush(&self) {}
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::persist::{Settings, load, save};

    fn root() -> (tempfile::TempDir, Paths) {
        let d = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
        let p = Paths {
            root: d.path().join("workbench"),
        };
        (d, p)
    }

    #[test]
    fn writes_coalesce_and_reads_see_queued_bytes() {
        let (_d, p) = root();
        let s = DiskStore::open(p.clone());
        assert!(
            !p.root.exists(),
            "nothing is created before the first write"
        );
        for i in 0..50 {
            s.write(FileKind::Jobs, format!("{{\"n\":{i}}}").into_bytes());
        }
        assert_eq!(
            s.read(FileKind::Jobs).ok().flatten().as_deref(),
            Some(&b"{\"n\":49}"[..])
        );
        s.flush();
        assert_eq!(
            fs::read(p.file(FileKind::Jobs)).ok().as_deref(),
            Some(&b"{\"n\":49}"[..])
        );
        assert!(s.errors().is_empty(), "{:?}", s.errors());
    }

    #[test]
    fn an_interrupted_write_leaves_the_original_and_its_temp_is_cleaned() {
        let (_d, p) = root();
        let s = DiskStore::open(p.clone());
        let v = Settings {
            default_row_limit: 42,
            ..Settings::default()
        };
        save(&s, &v, false);
        drop(s);
        // A crash after the temp file was written, before the rename.
        let tmp = p.root.join("settings.toml.tmp-4242-7");
        fs::write(&tmp, b"default_row_limit = 99\nversion = ").unwrap_or_else(|e| panic!("{e}"));
        let s = DiskStore::open(p.clone());
        assert!(!tmp.exists(), "cleaned on start");
        let l = load::<Settings>(&s);
        assert!(l.recovery.is_none());
        assert_eq!(l.value.default_row_limit, 42);
    }

    #[test]
    fn dropping_the_store_lands_everything_queued() {
        let (_d, p) = root();
        let s = DiskStore::open(p.clone());
        s.write(FileKind::Remotes, b"version = 1\n".to_vec());
        s.append(&JsonlFile::Commands, b"{\"v\":1}".to_vec());
        drop(s);
        assert!(p.file(FileKind::Remotes).exists());
        assert_eq!(
            fs::read(p.file(FileKind::Commands)).ok().as_deref(),
            Some(&b"{\"v\":1}\n"[..])
        );
    }

    #[cfg(unix)]
    #[test]
    fn files_are_0600_and_directories_0700() {
        use std::os::unix::fs::PermissionsExt;
        let (_d, p) = root();
        let s = DiskStore::open(p.clone());
        save(&s, &Settings::default(), false);
        s.append(
            &JsonlFile::History("0123456789abcdef".into()),
            b"{\"v\":1}".to_vec(),
        );
        s.append(&JsonlFile::Commands, b"{\"v\":1}".to_vec());
        s.flush();
        let mode = |path: &Path| {
            fs::metadata(path)
                .map(|m| m.permissions().mode() & 0o777)
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        };
        assert_eq!(mode(&p.root), 0o700);
        assert_eq!(mode(&p.history_dir()), 0o700);
        assert_eq!(mode(&p.file(FileKind::Settings)), 0o600);
        assert_eq!(mode(&p.file(FileKind::Commands)), 0o600);
        assert_eq!(mode(&p.history_dir().join("0123456789abcdef.jsonl")), 0o600);
    }

    #[test]
    fn jsonl_through_the_store_rotates_and_reads_newest_first() {
        let (_d, p) = root();
        let s = DiskStore::with_rotation(p.clone(), 64);
        let f = JsonlFile::History("feedfacefeedface".into());
        for i in 0..40 {
            crate::persist::append_json(&s, &f, &serde_json::json!({ "i": i }));
        }
        let got: Vec<serde_json::Value> = crate::persist::read_json_lines(&s, &f, 5);
        let is: Vec<_> = got.iter().map(|v| v["i"].as_u64()).collect();
        assert_eq!(is, [Some(39), Some(38), Some(37), Some(36), Some(35)]);
        assert!(got.iter().all(|v| v["v"] == 1));
        let live = f.path(&p);
        assert!(crate::persist::jsonl_rotated(&live, 3).exists());
        assert!(!crate::persist::jsonl_rotated(&live, 4).exists());
        // The memory store reads newest first too.
        let m = MemoryStore::default();
        for i in 0..3 {
            crate::persist::append_json(&m, &f, &serde_json::json!({ "i": i }));
        }
        let got: Vec<serde_json::Value> = crate::persist::read_json_lines(&m, &f, 2);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0]["i"], 2);
    }
}
