//! The history files and their append worker (WB-028).

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use uuid::Uuid;

use super::{
    COMPACT_BYTES, COMPACT_LINES, HistoryEntry, KEEP_RUNS, Op, compacted, encode, encode_op, fold,
    target_hash,
};
use crate::TargetId;

/// When a file is compacted, and what is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub bytes: u64,
    pub lines: usize,
    pub keep: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            bytes: COMPACT_BYTES,
            lines: COMPACT_LINES,
            keep: KEEP_RUNS,
        }
    }
}

enum Job {
    Append(String, Vec<u8>),
    Flush(mpsc::Sender<()>),
}

enum Where {
    /// The `history/` directory.
    Disk(PathBuf),
    /// Headless runs and tests without a root: file bytes by hash.
    Memory(Mutex<HashMap<String, Vec<u8>>>),
}

struct Inner {
    at: Where,
    limits: Limits,
    /// Complete lines per file, once counted.
    lines: Mutex<HashMap<String, usize>>,
    errors: Mutex<Vec<String>>,
}

/// Per-target history files with an append worker. Every write goes through the worker in
/// order; reads flush it first.
pub struct HistoryStore {
    inner: Arc<Inner>,
    tx: Mutex<Option<mpsc::Sender<Job>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl HistoryStore {
    /// History files under `<root>/history/` (`root` is WB-007's persistence root).
    pub fn open(root: &Path) -> Self {
        Self::with_limits(root, Limits::default())
    }

    /// [`HistoryStore::open`] with other compaction limits (tests).
    pub fn with_limits(root: &Path, limits: Limits) -> Self {
        Self::start(Where::Disk(root.join("history")), limits)
    }

    /// A store that keeps everything in memory.
    pub fn memory() -> Self {
        Self::start(Where::Memory(Mutex::new(HashMap::new())), Limits::default())
    }

    fn start(at: Where, limits: Limits) -> Self {
        let inner = Arc::new(Inner {
            at,
            limits,
            lines: Mutex::new(HashMap::new()),
            errors: Mutex::new(Vec::new()),
        });
        let (tx, rx) = mpsc::channel::<Job>();
        let w = inner.clone();
        let worker = std::thread::Builder::new()
            .name("chwb-history".into())
            .spawn(move || {
                for job in rx {
                    match job {
                        Job::Append(hash, line) => {
                            if let Err(e) = w.append(&hash, &line) {
                                w.error(format!("history append: {e}"));
                            }
                        }
                        Job::Flush(done) => {
                            let _ = done.send(());
                        }
                    }
                }
            })
            .ok();
        HistoryStore {
            inner,
            tx: Mutex::new(Some(tx)),
            worker: Mutex::new(worker),
        }
    }

    /// The `history/` directory, `None` for a memory store.
    pub fn dir(&self) -> Option<&Path> {
        match &self.inner.at {
            Where::Disk(d) => Some(d),
            Where::Memory(_) => None,
        }
    }

    /// The file `target`'s history lives in, `None` for a memory store.
    pub fn path(&self, target: &TargetId) -> Option<PathBuf> {
        self.dir()
            .map(|d| d.join(format!("{}.jsonl", target_hash(target))))
    }

    /// What went wrong on the worker so far.
    pub fn errors(&self) -> Vec<String> {
        lock(&self.inner.errors).clone()
    }

    fn send(&self, job: Job) {
        let tx = lock(&self.tx);
        match tx.as_ref() {
            Some(tx) => {
                let _ = tx.send(job);
            }
            None => self.inner.error("history store is closed".into()),
        }
    }

    /// Appends `e` (queued: never blocks on the disk).
    pub fn record(&self, e: HistoryEntry) {
        self.send(Job::Append(target_hash(&e.target), encode(&e)));
    }

    /// Pins or unpins the run `id` (queued).
    pub fn set_pinned(&self, target: &TargetId, id: Uuid, pinned: bool) {
        self.send(Job::Append(
            target_hash(target),
            encode_op(Op::Pin, id, Some(pinned)),
        ));
    }

    /// Forgets the run `id` (queued).
    pub fn forget(&self, target: &TargetId, id: Uuid) {
        self.send(Job::Append(
            target_hash(target),
            encode_op(Op::Forget, id, None),
        ));
    }

    /// Blocks until every queued line is written.
    pub fn flush(&self) {
        let (done, wait) = mpsc::channel();
        self.send(Job::Flush(done));
        let _ = wait.recv_timeout(Duration::from_secs(10));
    }

    /// `target`'s entries, oldest first, ops folded.
    pub fn load(&self, target: &TargetId) -> io::Result<Vec<HistoryEntry>> {
        self.flush();
        let bytes = self.inner.read(&target_hash(target))?;
        Ok(fold(&bytes).0)
    }

    /// Every target's entries, each file oldest first.
    pub fn load_all(&self) -> io::Result<Vec<HistoryEntry>> {
        self.flush();
        let mut out = Vec::new();
        for hash in self.inner.hashes()? {
            out.extend(fold(&self.inner.read(&hash)?).0);
        }
        Ok(out)
    }

    /// Deletes `target`'s history (after the queue drains).
    pub fn clear(&self, target: &TargetId) -> io::Result<()> {
        self.flush();
        let hash = target_hash(target);
        lock(&self.inner.lines).remove(&hash);
        match &self.inner.at {
            Where::Disk(d) => match fs::remove_file(d.join(format!("{hash}.jsonl"))) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            },
            Where::Memory(m) => {
                lock(m).remove(&hash);
                Ok(())
            }
        }
    }

    /// Compacts `target`'s file when it passes the limits; true when it was rewritten.
    pub fn compact_if_needed(&self, target: &TargetId) -> io::Result<bool> {
        self.flush();
        self.inner.compact_if_needed(&target_hash(target))
    }
}

impl Drop for HistoryStore {
    fn drop(&mut self) {
        lock(&self.tx).take();
        if let Some(w) = lock(&self.worker).take() {
            let _ = w.join();
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Inner {
    fn error(&self, e: String) {
        let mut errs = lock(&self.errors);
        if errs.len() < 32 {
            errs.push(e);
        }
    }

    fn file(dir: &Path, hash: &str) -> PathBuf {
        dir.join(format!("{hash}.jsonl"))
    }

    fn read(&self, hash: &str) -> io::Result<Vec<u8>> {
        match &self.at {
            Where::Disk(d) => match fs::read(Self::file(d, hash)) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
                r => r,
            },
            Where::Memory(m) => Ok(lock(m).get(hash).cloned().unwrap_or_default()),
        }
    }

    fn hashes(&self) -> io::Result<Vec<String>> {
        let mut out: Vec<String> = match &self.at {
            Where::Disk(d) => {
                let rd = match fs::read_dir(d) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
                    r => r?,
                };
                rd.filter_map(|e| {
                    let name = e.ok()?.file_name().into_string().ok()?;
                    let stem = name.strip_suffix(".jsonl")?;
                    // Only `<16 hex>.jsonl`, never temp files.
                    (stem.len() == 16 && stem.bytes().all(|b| b.is_ascii_hexdigit()))
                        .then(|| stem.to_owned())
                })
                .collect()
            }
            Where::Memory(m) => lock(m).keys().cloned().collect(),
        };
        out.sort();
        Ok(out)
    }

    /// One line, one `write` with `O_APPEND`; a torn last line gets its newline first. Then a
    /// compaction when the file passed the limits.
    fn append(&self, hash: &str, line: &[u8]) -> io::Result<()> {
        let mut buf = Vec::with_capacity(line.len() + 2);
        let size = match &self.at {
            Where::Disk(d) => {
                ensure_private_dir(d)?;
                let path = Self::file(d, hash);
                let torn = ends_torn(&path)?;
                if torn {
                    buf.push(b'\n');
                }
                buf.extend_from_slice(line);
                buf.push(b'\n');
                let mut f = open_private(&path, true)?;
                f.write_all(&buf)?;
                f.metadata()?.len()
            }
            Where::Memory(m) => {
                let mut files = lock(m);
                let bytes = files.entry(hash.to_owned()).or_default();
                if bytes.last().is_some_and(|b| *b != b'\n') {
                    bytes.push(b'\n');
                }
                bytes.extend_from_slice(line);
                bytes.push(b'\n');
                bytes.len() as u64
            }
        };
        let count = {
            let mut lines = lock(&self.lines);
            match lines.get_mut(hash) {
                Some(n) => {
                    *n += 1;
                    *n
                }
                None => {
                    drop(lines);
                    let n = fold(&self.read(hash)?).1;
                    lock(&self.lines).insert(hash.to_owned(), n);
                    n
                }
            }
        };
        if size > self.limits.bytes || count > self.limits.lines {
            self.compact(hash)?;
        }
        Ok(())
    }

    fn compact_if_needed(&self, hash: &str) -> io::Result<bool> {
        let bytes = self.read(hash)?;
        let lines = fold(&bytes).1;
        if bytes.len() as u64 > self.limits.bytes || lines > self.limits.lines {
            self.compact(hash)?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Rewrites the file with what [`compacted`] keeps: temp file in the same directory, then
    /// `rename` over it.
    fn compact(&self, hash: &str) -> io::Result<()> {
        let (entries, _) = fold(&self.read(hash)?);
        let kept = compacted(entries, self.limits.keep, self.limits.bytes / 2);
        let mut out = Vec::new();
        for e in &kept {
            out.extend_from_slice(&encode(e));
            out.push(b'\n');
        }
        match &self.at {
            Where::Disk(d) => {
                let path = Self::file(d, hash);
                let tmp = d.join(format!("{hash}.jsonl.tmp-{}", std::process::id()));
                {
                    let mut f = open_private(&tmp, false)?;
                    f.write_all(&out)?;
                    f.sync_all()?;
                }
                fs::rename(&tmp, &path)?;
                if let Ok(dir) = fs::File::open(d) {
                    let _ = dir.sync_all();
                }
            }
            Where::Memory(m) => {
                lock(m).insert(hash.to_owned(), out);
            }
        }
        lock(&self.lines).insert(hash.to_owned(), kept.len());
        Ok(())
    }
}

fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)
}

fn open_private(path: &Path, append: bool) -> io::Result<fs::File> {
    let mut o = OpenOptions::new();
    o.create(true);
    if append {
        o.append(true);
    } else {
        o.write(true).truncate(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(path)
}

fn ends_torn(path: &Path) -> io::Result<bool> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = match fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    if f.metadata()?.len() == 0 {
        return Ok(false);
    }
    f.seek(SeekFrom::End(-1))?;
    let mut b = [0u8; 1];
    f.read_exact(&mut b)?;
    Ok(b[0] != b'\n')
}
