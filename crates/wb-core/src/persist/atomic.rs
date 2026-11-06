//! Crash-safe file operations: atomic replace, private modes, temp cleanup, quarantine.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// The root and `history/` are private to the person (0700); files are 0600.
pub const DIR_MODE: u32 = 0o700;
pub const FILE_MODE: u32 = 0o600;

/// The infix of temp files: `<name>.tmp-<pid>-<n>`.
const TMP: &str = ".tmp-";
/// The infix of quarantined copies: `<name>.corrupt-<unix-seconds>[-<n>]`.
const CORRUPT: &str = ".corrupt-";

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Creates `dir` (and missing parents) private to the person; an existing one is left as is.
pub fn ensure_dir(dir: &Path) -> io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(DIR_MODE);
    }
    b.create(dir)?;
    set_mode(dir, DIR_MODE)
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

/// Opens `path` for writing with mode 0600: truncating, or appending when `append`.
pub fn open_private(path: &Path, append: bool) -> io::Result<File> {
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
        o.mode(FILE_MODE);
    }
    let f = o.open(path)?;
    set_mode(path, FILE_MODE)?;
    Ok(f)
}

/// Replaces `path` with `bytes` so a crash leaves the old file or the new one: write
/// `<name>.tmp-<pid>-<n>` beside it, fsync, rename over, fsync the directory.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = parent(path)?;
    ensure_dir(dir)?;
    let tmp = temp_path(path)?;
    let result = (|| {
        let mut f = open_private(&tmp, false)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)?;
        sync_dir(dir)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn parent(path: &Path) -> io::Result<&Path> {
    path.parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no parent directory"))
}

fn file_name(path: &Path) -> io::Result<String> {
    path.file_name()
        .and_then(|n| n.to_str())
        .map(str::to_owned)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))
}

/// `<name>.tmp-<pid>-<n>` beside `path`.
pub fn temp_path(path: &Path) -> io::Result<PathBuf> {
    let n = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let name = file_name(path)?;
    Ok(parent(path)?.join(format!("{name}{TMP}{}-{n}", std::process::id())))
}

/// Makes a rename in `dir` durable. A no-op where directories can't be opened.
pub fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        File::open(dir)?.sync_all()?;
    }
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// Removes temp files a crashed run left in `dir` (`*.tmp-<pid>-<n>`). Returns how many.
pub fn clean_temps(dir: &Path) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut n = 0;
    for e in entries.flatten() {
        let name = e.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some((_, tail)) = name.rsplit_once(TMP) else {
            continue;
        };
        let is_ours = tail
            .split_once('-')
            .is_some_and(|(pid, seq)| is_digits(pid) && is_digits(seq));
        if is_ours && e.path().is_file() && fs::remove_file(e.path()).is_ok() {
            n += 1;
        }
    }
    n
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// Seconds since the epoch, for quarantine names.
pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Renames `path` to `<name>.corrupt-<secs>` (`-<n>` added if that exists), then deletes the
/// oldest copies beyond `keep`. Returns the new path.
pub fn quarantine_at(path: &Path, secs: u64, keep: usize) -> io::Result<PathBuf> {
    let dir = parent(path)?;
    let name = file_name(path)?;
    let mut to = dir.join(format!("{name}{CORRUPT}{secs}"));
    let mut n = 1;
    while to.exists() {
        to = dir.join(format!("{name}{CORRUPT}{secs}-{n}"));
        n += 1;
    }
    fs::rename(path, &to)?;
    let mut copies = corrupt_copies(dir, &name);
    copies.sort();
    let excess = copies.len().saturating_sub(keep);
    for (_, old) in copies.into_iter().take(excess) {
        let _ = fs::remove_file(old);
    }
    let _ = sync_dir(dir);
    Ok(to)
}

/// The quarantined copies of `name` in `dir`, as ((secs, n), path).
pub fn corrupt_copies(dir: &Path, name: &str) -> Vec<((u64, u64), PathBuf)> {
    let prefix = format!("{name}{CORRUPT}");
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|e| {
            let file = e.file_name();
            let tail = file.to_str()?.strip_prefix(&prefix)?.to_owned();
            let (secs, n) = match tail.split_once('-') {
                Some((s, n)) => (s.parse().ok()?, n.parse().ok()?),
                None => (tail.parse().ok()?, 0),
            };
            Some(((secs, n), e.path()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> tempfile::TempDir {
        tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"))
    }

    #[test]
    fn write_atomic_replaces_and_leaves_no_temp() {
        let d = tmp();
        let p = d.path().join("a.json");
        write_atomic(&p, b"one").unwrap_or_else(|e| panic!("{e}"));
        write_atomic(&p, b"two").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(fs::read(&p).ok().as_deref(), Some(&b"two"[..]));
        let names: Vec<_> = fs::read_dir(d.path())
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(names, ["a.json"]);
    }

    #[test]
    fn clean_temps_removes_only_ours() {
        let d = tmp();
        for name in [
            "a.json.tmp-12-0",
            "b.toml.tmp-1-22",
            "keep.tmp-x",
            "notes.txt",
        ] {
            fs::write(d.path().join(name), b"x").unwrap_or_else(|e| panic!("{e}"));
        }
        assert_eq!(clean_temps(d.path()), 2);
        assert!(d.path().join("keep.tmp-x").exists());
        assert!(d.path().join("notes.txt").exists());
    }

    #[test]
    fn quarantine_keeps_the_newest_three() {
        let d = tmp();
        let p = d.path().join("settings.toml");
        let mut moved = Vec::new();
        for secs in [100, 100, 200, 300] {
            fs::write(&p, b"bad").unwrap_or_else(|e| panic!("{e}"));
            moved.push(quarantine_at(&p, secs, 3).unwrap_or_else(|e| panic!("{e}")));
        }
        assert!(!p.exists());
        assert!(!moved[0].exists(), "the oldest copy is deleted");
        assert!(moved[1..].iter().all(|m| m.exists()));
        assert_eq!(corrupt_copies(d.path(), "settings.toml").len(), 3);
        assert!(moved[1].ends_with("settings.toml.corrupt-100-1"));
    }
}
