//! Where the files live: the root, each file's name and format, and history paths.

use std::ffi::OsString;
use std::path::PathBuf;

use crate::TargetId;

/// The variable that moves the root (tests, `--snap-all` children, a second profile).
pub const WB_HOME: &str = "WB_HOME";

/// The persistence root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paths {
    pub root: PathBuf,
}

/// The whole-file kinds, plus `commands.jsonl` (written through [`crate::persist::JsonlFile`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FileKind {
    Settings,
    Workspace,
    Remotes,
    EnvTags,
    Jobs,
    Commands,
    /// `consumers.toml`: client groups pinned as named consumers (WB-037).
    Consumers,
    /// `compare-pairs.toml`: remembered compare pairs (WB-039).
    ComparePairs,
}

/// How a file is encoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Toml,
    Json,
    JsonLines,
}

impl FileKind {
    pub const ALL: [FileKind; 8] = [
        FileKind::Settings,
        FileKind::Workspace,
        FileKind::Remotes,
        FileKind::EnvTags,
        FileKind::Jobs,
        FileKind::Commands,
        FileKind::Consumers,
        FileKind::ComparePairs,
    ];

    /// The file name under the root.
    pub fn name(self) -> &'static str {
        match self {
            FileKind::Settings => "settings.toml",
            FileKind::Workspace => "workspace.json",
            FileKind::Remotes => "remotes.toml",
            FileKind::EnvTags => "env-tags.toml",
            FileKind::Jobs => "jobs.json",
            FileKind::Commands => "commands.jsonl",
            FileKind::Consumers => "consumers.toml",
            FileKind::ComparePairs => "compare-pairs.toml",
        }
    }

    pub fn format(self) -> Format {
        match self {
            FileKind::Settings
            | FileKind::Remotes
            | FileKind::EnvTags
            | FileKind::Consumers
            | FileKind::ComparePairs => Format::Toml,
            FileKind::Workspace | FileKind::Jobs => Format::Json,
            FileKind::Commands => Format::JsonLines,
        }
    }
}

impl Paths {
    /// `$WB_HOME` if set and not empty, else `$HOME/.clickhouse/workbench`; `None` with neither.
    pub fn from_env() -> Option<Paths> {
        Paths::resolve(std::env::var_os(WB_HOME), std::env::var_os("HOME"))
    }

    /// [`Paths::from_env`] over the given values.
    pub fn resolve(wb_home: Option<OsString>, home: Option<OsString>) -> Option<Paths> {
        if let Some(root) = wb_home.filter(|v| !v.is_empty()) {
            return Some(Paths {
                root: PathBuf::from(root),
            });
        }
        let home = home.filter(|v| !v.is_empty())?;
        Some(Paths {
            root: PathBuf::from(home).join(".clickhouse").join("workbench"),
        })
    }

    pub fn file(&self, f: FileKind) -> PathBuf {
        self.root.join(f.name())
    }

    /// `history/<target-hash>.jsonl`.
    pub fn history(&self, id: &TargetId) -> PathBuf {
        self.history_dir()
            .join(format!("{}.jsonl", target_hash(id)))
    }

    pub fn history_dir(&self) -> PathBuf {
        self.root.join("history")
    }
}

/// The first 16 hex characters of blake3(`TargetId::key()`): history file names never carry a
/// project path or a service id.
pub fn target_hash(id: &TargetId) -> String {
    let hex = blake3::hash(id.key().as_bytes()).to_hex();
    hex.as_str()[..16].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wb_home_wins_then_home() {
        let p = Paths::resolve(Some("/tmp/wb".into()), Some("/h".into()));
        assert_eq!(p.map(|p| p.root), Some(PathBuf::from("/tmp/wb")));
        let p = Paths::resolve(Some("".into()), Some("/h".into()));
        assert_eq!(
            p.map(|p| p.root),
            Some(PathBuf::from("/h/.clickhouse/workbench"))
        );
        assert_eq!(Paths::resolve(None, None), None);
    }

    #[test]
    fn history_paths_hide_the_target() {
        let id = TargetId::LocalClickHouse {
            project: PathBuf::from("/work/acme"),
            name: "default".into(),
        };
        let h = target_hash(&id);
        assert_eq!(h.len(), 16);
        assert!(h.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(h, target_hash(&id.clone()), "stable");
        let p = Paths {
            root: PathBuf::from("/r"),
        };
        let path = p.history(&id).display().to_string();
        assert_eq!(path, format!("/r/history/{h}.jsonl"));
        assert!(!path.contains("acme"));
    }

    #[test]
    fn names_are_unique() {
        let mut names: Vec<_> = FileKind::ALL.iter().map(|f| f.name()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), FileKind::ALL.len());
    }
}
