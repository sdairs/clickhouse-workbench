//! Persistence under `~/.clickhouse/workbench/` (WB-007, 01-architecture "Persistence").
//!
//! - [`Paths`] resolves the root: `$WB_HOME`, else `~/.clickhouse/workbench/`.
//! - [`RawStore`] is the object-safe byte layer. [`DiskStore`] writes through one background
//!   thread (atomic, coalesced per file, `flush` waits); [`MemoryStore`] keeps everything in
//!   memory for headless runs and tests.
//! - [`load`] and [`save`] are the typed layer over any store: a schema version in every file,
//!   migrations, read-only for files a newer Workbench wrote, and quarantine for corrupt ones.
//! - JSON lines files ([`JsonlFile`]) are append-only, rotated at 5 MiB, read newest first.
//!
//! None of these files holds a secret (WB-048 keeps those in the keychain).

mod atomic;
mod jsonl;
mod paths;
mod settings;
mod versioned;
mod workspace;
mod writer;

use std::sync::Arc;

pub use jsonl::{
    JsonlFile, ROTATE_AT, ROTATIONS, append_json, read_json_lines, rotated as jsonl_rotated,
};
pub use paths::{FileKind, Format, Paths, WB_HOME, target_hash};
pub use settings::{PollingSettings, Settings};
pub use versioned::{Loaded, MigrateError, Recovery, Versioned, load, save};
pub use workspace::WorkspaceFile;
pub use writer::{DiskStore, MemoryStore};

/// How many `.corrupt-<ts>` copies are kept per file.
pub const CORRUPT_KEEP: usize = 3;

/// The object-safe byte layer under the typed helpers. Writes and appends are queued; reads see
/// queued writes.
pub trait RawStore: Send + Sync {
    /// The file's bytes, `None` when it doesn't exist.
    fn read(&self, f: FileKind) -> std::io::Result<Option<Vec<u8>>>;
    /// Replaces the file, atomically; queued, and coalesced with other queued writes of `f`.
    fn write(&self, f: FileKind, bytes: Vec<u8>);
    /// Moves the file aside to `<name>.corrupt-<unix-seconds>`, keeping at most
    /// [`CORRUPT_KEEP`] such copies, and says where it went.
    fn quarantine(&self, f: FileKind) -> std::io::Result<std::path::PathBuf>;
    /// Appends one line (a trailing newline is added); queued.
    fn append(&self, f: &JsonlFile, line: Vec<u8>);
    /// Up to `max` lines, newest first, across the rotated files; a torn last line is skipped.
    fn read_lines(&self, f: &JsonlFile, max: usize) -> Vec<Vec<u8>>;
    /// Blocks until every queued write and append is on disk.
    fn flush(&self);
    /// Where the files live, `None` for a memory store.
    fn root(&self) -> Option<&std::path::Path> {
        None
    }
}

/// The store the app runs on: a [`DiskStore`] at `$WB_HOME` when it is set; otherwise a
/// [`MemoryStore`] when `headless` (so `--snap`, `--tree`, `--script` and tests never touch the
/// person's state) or when there is no home directory; else a [`DiskStore`] at
/// `~/.clickhouse/workbench/`.
pub fn open_store(headless: bool) -> Arc<dyn RawStore> {
    open_store_from(
        std::env::var_os(WB_HOME),
        std::env::var_os("HOME"),
        headless,
    )
}

/// [`open_store`] over the given variables (tests pass their own).
pub fn open_store_from(
    wb_home: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
    headless: bool,
) -> Arc<dyn RawStore> {
    let explicit = wb_home.as_ref().is_some_and(|v| !v.is_empty());
    if headless && !explicit {
        return Arc::new(MemoryStore::default());
    }
    match Paths::resolve(wb_home, home) {
        Some(p) => Arc::new(DiskStore::open(p)),
        None => Arc::new(MemoryStore::default()),
    }
}
