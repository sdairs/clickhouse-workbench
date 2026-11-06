//! JSON lines files: append-only, rotated at [`ROTATE_AT`] into `x.1.jsonl`…`x.3.jsonl`, read
//! newest first with a torn last line skipped. Each line carries `"v": 1`.

use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;

use super::RawStore;
use super::atomic::{ensure_dir, open_private};
use super::paths::{FileKind, Paths};

/// A file rotates once appending would take it past 5 MiB.
pub const ROTATE_AT: u64 = 5 * 1024 * 1024;
/// Backups kept: `.1` (newest) to `.3`.
pub const ROTATIONS: usize = 3;

/// An append-only file.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum JsonlFile {
    /// `commands.jsonl` (WB-008).
    Commands,
    /// `history/<target-hash>.jsonl` (WB-028); the hash is [`super::target_hash`].
    History(String),
}

impl JsonlFile {
    /// The live file.
    pub fn path(&self, p: &Paths) -> PathBuf {
        match self {
            JsonlFile::Commands => p.file(FileKind::Commands),
            JsonlFile::History(hash) => p.history_dir().join(format!("{hash}.jsonl")),
        }
    }
}

/// `x.jsonl` → `x.<n>.jsonl`; `n == 0` is the live file.
pub fn rotated(live: &Path, n: usize) -> PathBuf {
    if n == 0 {
        return live.to_path_buf();
    }
    let stem = live.file_stem().and_then(|s| s.to_str()).unwrap_or("log");
    live.with_file_name(format!("{stem}.{n}.jsonl"))
}

/// Appends `line` (plus a newline) to `live`, rotating first if it would pass `limit`. A torn
/// last line from a crash gets its newline first, so the new line stays whole.
pub fn append_to(live: &Path, line: &[u8], limit: u64) -> io::Result<()> {
    if let Some(dir) = live.parent() {
        ensure_dir(dir)?;
    }
    let len = fs::metadata(live).map_or(0, |m| m.len());
    if len > 0 && len + line.len() as u64 + 1 > limit {
        rotate(live)?;
    }
    let torn = ends_torn(live)?;
    let mut f = open_private(live, true)?;
    let mut buf = Vec::with_capacity(line.len() + 2);
    if torn {
        buf.push(b'\n');
    }
    buf.extend_from_slice(line);
    if buf.last() != Some(&b'\n') {
        buf.push(b'\n');
    }
    f.write_all(&buf)
}

/// True when `path` is non-empty and its last byte isn't a newline.
fn ends_torn(path: &Path) -> io::Result<bool> {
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

/// `x.2` → `x.3` (the old `.3` goes), `x.1` → `x.2`, `x` → `x.1`.
fn rotate(live: &Path) -> io::Result<()> {
    let _ = fs::remove_file(rotated(live, ROTATIONS));
    for n in (0..ROTATIONS).rev() {
        let from = rotated(live, n);
        if from.exists() {
            fs::rename(&from, rotated(live, n + 1))?;
        }
    }
    Ok(())
}

/// The complete lines of `bytes`, newest first; an unterminated last line is torn and skipped.
pub fn complete_lines(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut parts: Vec<&[u8]> = bytes.split(|&b| b == b'\n').collect();
    // After the last newline: empty, or a torn line.
    parts.pop();
    parts
        .into_iter()
        .rev()
        .filter(|l| !l.iter().all(u8::is_ascii_whitespace))
        .map(<[u8]>::to_vec)
        .collect()
}

/// Up to `max` lines from `live` and its rotations, newest first.
pub fn read_from(live: &Path, max: usize) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for n in 0..=ROTATIONS {
        if out.len() >= max {
            break;
        }
        let Ok(bytes) = fs::read(rotated(live, n)) else {
            continue;
        };
        out.extend(complete_lines(&bytes).into_iter().take(max - out.len()));
    }
    out
}

/// One record with `"v": 1` added in front of its fields (it must serialise to an object).
#[derive(Serialize)]
struct Line<'a, T: Serialize> {
    v: u32,
    #[serde(flatten)]
    record: &'a T,
}

/// Appends `record` as one line with `"v": 1`.
pub fn append_json<T: Serialize>(s: &dyn RawStore, f: &JsonlFile, record: &T) {
    if let Ok(bytes) = serde_json::to_vec(&Line { v: 1, record }) {
        s.append(f, bytes);
    }
}

/// Up to `max` records, newest first; lines that don't parse (a torn line made whole by a later
/// append, a newer `v`) are skipped.
pub fn read_json_lines<T: DeserializeOwned>(s: &dyn RawStore, f: &JsonlFile, max: usize) -> Vec<T> {
    s.read_lines(f, max)
        .into_iter()
        .filter_map(|l| {
            let v: serde_json::Value = serde_json::from_slice(&l).ok()?;
            if v.get("v").and_then(serde_json::Value::as_u64) != Some(1) {
                return None;
            }
            serde_json::from_value(v).ok()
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
    fn a_torn_last_line_is_skipped() {
        let lines = complete_lines(b"{\"v\":1,\"a\":1}\n{\"v\":1,\"a\":2}\n{\"v\":1,\"a\"");
        assert_eq!(
            lines,
            [b"{\"v\":1,\"a\":2}".to_vec(), b"{\"v\":1,\"a\":1}".to_vec()]
        );
        assert!(complete_lines(b"").is_empty());
        assert!(complete_lines(b"torn").is_empty());
    }

    #[test]
    fn an_append_after_a_torn_line_stays_whole() {
        let d = tmp();
        let live = d.path().join("commands.jsonl");
        fs::write(&live, b"{\"v\":1}\n{\"v\":1,\"to").unwrap_or_else(|e| panic!("{e}"));
        append_to(&live, b"{\"v\":1,\"n\":2}", ROTATE_AT).unwrap_or_else(|e| panic!("{e}"));
        let lines = read_from(&live, 10);
        assert_eq!(lines[0], b"{\"v\":1,\"n\":2}");
        assert_eq!(
            lines.len(),
            3,
            "the torn fragment is its own (unparsable) line"
        );
    }

    #[test]
    fn rotation_at_the_limit_keeps_three_backups() {
        let d = tmp();
        let live = d.path().join("history").join("abcd.jsonl");
        // Each line is 10 bytes with its newline; the limit fits two.
        for i in 0..12 {
            append_to(&live, format!("line-{i:04}").as_bytes(), 20)
                .unwrap_or_else(|e| panic!("{e}"));
        }
        let names: Vec<String> = (0..=ROTATIONS + 1)
            .map(|n| rotated(&live, n))
            .filter(|p| p.exists())
            .filter_map(|p| p.file_name()?.to_str().map(str::to_owned))
            .collect();
        assert_eq!(
            names,
            ["abcd.jsonl", "abcd.1.jsonl", "abcd.2.jsonl", "abcd.3.jsonl"]
        );
        let newest: Vec<String> = read_from(&live, 100)
            .into_iter()
            .map(|l| String::from_utf8_lossy(&l).into_owned())
            .collect();
        // Four files of two lines: the newest eight survive, newest first.
        assert_eq!(newest.len(), 8);
        assert_eq!(newest[0], "line-0011");
        assert_eq!(newest[7], "line-0004");
        assert_eq!(read_from(&live, 3).len(), 3, "capped by the caller");
    }
}
