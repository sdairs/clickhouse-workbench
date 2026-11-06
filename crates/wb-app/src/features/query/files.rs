//! `.sql` files (WB-025): ⌘O opens one into a new tab (or the current tab when it is untitled
//! and empty), ⌘S saves (a Save dialog for untitled tabs), ⇧⌘S saves as. Files over 5 MiB and
//! invalid UTF-8 are refused; writes are atomic (a temp file beside it, then a rename), and a
//! file changed on disk since it was loaded asks before it is overwritten.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use rune::{FileDialogOptions, FileDialogResult, Tx};

use super::state::{FileRef, OPEN_LIMIT, QueryTab, text_hash};
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::shell::TabId;
use crate::state::AppState;

/// Why a file could not be opened.
#[derive(Debug, PartialEq, Eq)]
pub enum OpenError {
    TooLarge(u64),
    NotUtf8,
    Io(String),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenError::TooLarge(n) => write!(
                f,
                "it is {:.1} MiB; the editor opens files up to 5 MiB",
                *n as f64 / (1024.0 * 1024.0)
            ),
            OpenError::NotUtf8 => f.write_str("it is not UTF-8 text"),
            OpenError::Io(e) => f.write_str(e),
        }
    }
}

/// Reads `path` for the editor: its text and mtime.
pub fn read(path: &Path) -> Result<(String, SystemTime), OpenError> {
    let meta = std::fs::metadata(path).map_err(|e| OpenError::Io(e.to_string()))?;
    if meta.len() > OPEN_LIMIT {
        return Err(OpenError::TooLarge(meta.len()));
    }
    let bytes = std::fs::read(path).map_err(|e| OpenError::Io(e.to_string()))?;
    let text = String::from_utf8(bytes).map_err(|_| OpenError::NotUtf8)?;
    Ok((text, mtime(path).unwrap_or(SystemTime::UNIX_EPOCH)))
}

fn mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Replaces `path` with `text`: written beside it, synced, renamed over. Returns the new mtime.
pub fn write(path: &Path, text: &str) -> std::io::Result<SystemTime> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "query.sql".into());
    let tmp = dir.join(format!(".{name}.chwb-{}.tmp", std::process::id()));
    let result = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        drop(f);
        if let Ok(meta) = std::fs::metadata(path) {
            let _ = std::fs::set_permissions(&tmp, meta.permissions());
        }
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result?;
    Ok(mtime(path).unwrap_or_else(SystemTime::now))
}

fn toast(s: &mut AppState, key: &str, title: String, body: Option<String>, kind: ToastKind) {
    s.toasts.push(ToastSpec {
        key: format!("query-{key}"),
        title,
        body,
        kind,
        action: None,
    });
}

/// ⌘O: the Open dialog, filtered to `.sql`.
pub fn open(s: &mut AppState, tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "Open SQL file".into(),
        directory: s.projects.active_path().map(Path::to_path_buf),
        ..Default::default()
    }
    .filter("SQL", &["sql"]);
    tx.open_file(
        options,
        |s: &mut AppState, result: FileDialogResult, _tx| {
            if let Ok(Some(path)) = result {
                open_path(s, &path);
            }
        },
    );
}

/// Opens `path` into the active tab when it is an untitled empty query tab, else a new one.
pub fn open_path(s: &mut AppState, path: &Path) -> Option<TabId> {
    let (text, mtime) = match read(path) {
        Ok(r) => r,
        Err(e) => {
            let name = display_name(path);
            toast(
                s,
                "open",
                format!("Couldn't open {name}"),
                Some(e.to_string()),
                ToastKind::Failure,
            );
            return None;
        }
    };
    let reuse = s.shell.tabs.active().filter(|id| {
        s.shell.tabs.get(*id).is_some_and(|t| t.kind == super::KIND)
            && s.query
                .tabs
                .get(id)
                .is_some_and(|t| t.file.is_none() && t.edit.text.is_empty() && !t.running())
    });
    let id = match reuse {
        Some(id) => id,
        None => super::new_tab(s),
    };
    let t = s.query.tab_mut(id);
    t.set_text(&text);
    t.results = Default::default();
    t.file = Some(FileRef {
        path: path.to_path_buf(),
        mtime,
    });
    t.saved_text_hash = text_hash(&text);
    s.shell.generation += 1;
    Some(id)
}

fn display_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// ⌘S: saves to the tab's file (asking first if it changed on disk), or Save As.
pub fn save(s: &mut AppState, id: TabId, tx: &mut Tx) {
    let Some(file) = s.query.tabs.get(&id).and_then(|t| t.file.clone()) else {
        save_as(s, id, tx);
        return;
    };
    if mtime(&file.path).is_some_and(|m| m != file.mtime) {
        s.query.overwrite = Some(id);
        return;
    }
    save_to(s, id, &file.path);
}

/// ⇧⌘S: the Save dialog, starting in the active project.
pub fn save_as(s: &mut AppState, id: TabId, tx: &mut Tx) {
    let Some(t) = s.query.tabs.get(&id) else {
        return;
    };
    let file_name = match &t.file {
        Some(f) => display_name(&f.path),
        None => format!("{}.sql", t.name().to_lowercase().replace(' ', "-")),
    };
    let directory = t
        .file
        .as_ref()
        .and_then(|f| f.path.parent().map(Path::to_path_buf))
        .or_else(|| s.projects.active_path().map(Path::to_path_buf));
    let options = FileDialogOptions {
        title: "Save SQL file".into(),
        directory,
        file_name: Some(file_name),
        ..Default::default()
    }
    .filter("SQL", &["sql"]);
    tx.save_file(
        options,
        move |s: &mut AppState, result: FileDialogResult, _tx| {
            if let Ok(Some(path)) = result {
                save_to(s, id, &with_sql_extension(path));
            }
        },
    );
}

fn with_sql_extension(p: PathBuf) -> PathBuf {
    if p.extension().is_some() {
        p
    } else {
        p.with_extension("sql")
    }
}

/// Writes the tab's buffer to `path` and makes it the tab's file.
pub fn save_to(s: &mut AppState, id: TabId, path: &Path) -> bool {
    let Some(text) = s.query.tabs.get(&id).map(|t| t.edit.text.clone()) else {
        return false;
    };
    match write(path, &text) {
        Ok(mtime) => {
            let t: &mut QueryTab = s.query.tab_mut(id);
            t.file = Some(FileRef {
                path: path.to_path_buf(),
                mtime,
            });
            t.saved_text_hash = text_hash(&text);
            s.query.overwrite = None;
            s.shell.generation += 1;
            true
        }
        Err(e) => {
            let name = display_name(path);
            toast(
                s,
                "save",
                format!("Couldn't save {name}"),
                Some(e.to_string()),
                ToastKind::Failure,
            );
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_is_atomic_and_read_refuses_bad_files() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let p = dir.path().join("report.sql");
        write(&p, "SELECT 1;\n").unwrap_or_else(|e| panic!("{e}"));
        write(&p, "SELECT 2;\n").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(read(&p).map(|r| r.0), Ok("SELECT 2;\n".to_owned()));
        let left: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap_or_else(|e| panic!("{e}"))
            .collect();
        assert_eq!(left.len(), 1, "no temp file left behind");
        let bad = dir.path().join("bad.sql");
        std::fs::write(&bad, [0xff, 0xfe, b'x']).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(read(&bad).map(|r| r.0), Err(OpenError::NotUtf8));
        let big = dir.path().join("big.sql");
        let f = std::fs::File::create(&big).unwrap_or_else(|e| panic!("{e}"));
        f.set_len(OPEN_LIMIT + 1).unwrap_or_else(|e| panic!("{e}"));
        assert!(matches!(read(&big), Err(OpenError::TooLarge(_))));
    }

    #[test]
    fn save_as_adds_the_extension() {
        assert_eq!(with_sql_extension("/x/a".into()), PathBuf::from("/x/a.sql"));
        assert_eq!(
            with_sql_extension("/x/a.txt".into()),
            PathBuf::from("/x/a.txt")
        );
    }
}
