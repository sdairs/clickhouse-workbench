//! The typed layer: versions, migrations, read-only newer files and corrupt-file recovery.

use std::fmt;
use std::path::PathBuf;

use serde::Serialize;
use serde::de::DeserializeOwned;

use super::RawStore;
use super::paths::{FileKind, Format};

/// A whole file with a schema version. `Default` must carry `version = CURRENT`.
pub trait Versioned: Serialize + DeserializeOwned + Default {
    /// The version this build writes.
    const CURRENT: u32;
    const KIND: FileKind;

    /// Rewrites a file of version `from` (< `CURRENT`; 0 when it has no version key) into the
    /// current shape. The `version` key is set to `CURRENT` afterwards.
    fn migrate(from: u32, v: serde_json::Value) -> Result<serde_json::Value, MigrateError> {
        let _ = from;
        Ok(v)
    }
}

/// A migration that can't make sense of the old file: treated as corruption.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MigrateError(pub String);

impl fmt::Display for MigrateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for MigrateError {}

/// What [`load`] found.
#[derive(Debug)]
pub struct Loaded<T> {
    pub value: T,
    /// A newer Workbench wrote it (or it couldn't be read): never overwrite it.
    pub read_only: bool,
    /// Set once, on the load that moved a corrupt file aside.
    pub recovery: Option<Recovery>,
}

/// A corrupt file moved aside (`persist/recovered`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recovery {
    pub file: PathBuf,
    pub moved_to: PathBuf,
    pub error: String,
}

/// The `version` key a file carries, as written.
pub const VERSION_KEY: &str = "version";

/// Loads `T`, never failing: a missing file gives the default; an older one is migrated in
/// memory (written back by the next [`save`]); a newer one loads what parses and comes back
/// `read_only`; a corrupt one is quarantined and the default comes back with `recovery`.
pub fn load<T: Versioned>(s: &dyn RawStore) -> Loaded<T> {
    let fresh = |read_only| Loaded {
        value: T::default(),
        read_only,
        recovery: None,
    };
    let bytes = match s.read(T::KIND) {
        Ok(Some(b)) => b,
        Ok(None) => return fresh(false),
        // Unreadable (permissions, say): don't clobber what we can't see.
        Err(_) => return fresh(true),
    };
    let v = match decode(T::KIND.format(), &bytes) {
        Ok(v) => v,
        Err(e) => return recover(s, e),
    };
    let version = v
        .get(VERSION_KEY)
        .and_then(serde_json::Value::as_u64)
        .map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX));
    if version > T::CURRENT {
        // Whatever this build understands; nothing is ever written back.
        let value = serde_json::from_value(v).unwrap_or_default();
        return Loaded {
            value,
            read_only: true,
            recovery: None,
        };
    }
    let mut v = if version < T::CURRENT {
        match T::migrate(version, v) {
            Ok(v) => v,
            Err(e) => return recover(s, format!("migrating from version {version}: {e}")),
        }
    } else {
        v
    };
    if let Some(obj) = v.as_object_mut() {
        obj.insert(VERSION_KEY.into(), T::CURRENT.into());
    }
    match serde_json::from_value(v) {
        Ok(value) => Loaded {
            value,
            read_only: false,
            recovery: None,
        },
        Err(e) => recover(s, e.to_string()),
    }
}

/// Queues `value` for writing; a no-op when `read_only`.
pub fn save<T: Versioned>(s: &dyn RawStore, value: &T, read_only: bool) {
    if read_only {
        return;
    }
    if let Ok(bytes) = encode(T::KIND.format(), value) {
        s.write(T::KIND, bytes);
    }
}

fn recover<T: Versioned>(s: &dyn RawStore, error: String) -> Loaded<T> {
    let file = s
        .root()
        .map_or_else(|| PathBuf::from(T::KIND.name()), |r| r.join(T::KIND.name()));
    match s.quarantine(T::KIND) {
        Ok(moved_to) => Loaded {
            value: T::default(),
            read_only: false,
            recovery: Some(Recovery {
                file,
                moved_to,
                error,
            }),
        },
        // Couldn't move it aside: keep it, and don't overwrite it either.
        Err(_) => Loaded {
            value: T::default(),
            read_only: true,
            recovery: None,
        },
    }
}

/// The file as a JSON value: TOML tables become objects.
fn decode(format: Format, bytes: &[u8]) -> Result<serde_json::Value, String> {
    let text = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
    let v = match format {
        Format::Toml => {
            let t: toml::Table = toml::from_str(text).map_err(|e| e.to_string())?;
            serde_json::to_value(t).map_err(|e| e.to_string())?
        }
        Format::Json | Format::JsonLines => {
            serde_json::from_str(text).map_err(|e| e.to_string())?
        }
    };
    if v.is_object() {
        Ok(v)
    } else {
        Err("not a table".to_owned())
    }
}

fn encode<T: Serialize>(format: Format, value: &T) -> Result<Vec<u8>, String> {
    match format {
        Format::Toml => toml::to_string_pretty(value)
            .map(String::into_bytes)
            .map_err(|e| e.to_string()),
        Format::Json | Format::JsonLines => {
            let mut b = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
            b.push(b'\n');
            Ok(b)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde::Deserialize;

    use super::*;
    use crate::persist::{DiskStore, MemoryStore, Paths, Settings, WorkspaceFile};

    fn disk() -> (tempfile::TempDir, DiskStore) {
        let d = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
        let s = DiskStore::open(Paths {
            root: d.path().join("wb"),
        });
        (d, s)
    }

    fn put(s: &DiskStore, f: FileKind, text: &str) {
        let root = &s.paths().root;
        fs::create_dir_all(root).unwrap_or_else(|e| panic!("{e}"));
        fs::write(s.paths().file(f), text).unwrap_or_else(|e| panic!("{e}"));
    }

    fn bytes(s: &DiskStore, f: FileKind) -> String {
        fs::read_to_string(s.paths().file(f)).unwrap_or_else(|e| panic!("read: {e}"))
    }

    #[test]
    fn settings_round_trip_and_keep_unknown_keys() {
        let (_d, s) = disk();
        put(
            &s,
            FileKind::Settings,
            "version = 1\ntheme = \"dark\"\ndefault_row_limit = 500\n\n[polling]\nlocal_secs = 3\n\n[map]\nrenderer = \"layered\"\n",
        );
        let l = load::<Settings>(&s);
        assert!(!l.read_only && l.recovery.is_none());
        let mut v = l.value;
        assert_eq!(v.default_row_limit, 500);
        assert_eq!(v.polling.local_secs, 3.0);
        assert_eq!(
            v.polling.cloud_secs, 30.0,
            "a missing key takes its default"
        );
        assert_eq!(v.extra.get("theme").and_then(|t| t.as_str()), Some("dark"));
        v.chctl_path = Some("/opt/chctl".into());
        save(&s, &v, false);
        s.flush();
        let text = bytes(&s, FileKind::Settings);
        assert!(text.contains("renderer = \"layered\""), "{text}");
        assert!(text.contains("theme = \"dark\""), "{text}");
        let back = load::<Settings>(&s).value;
        assert_eq!(back, v);
    }

    #[test]
    fn workspace_round_trips_and_keeps_unknown_keys() {
        let (_d, s) = disk();
        put(
            &s,
            FileKind::Workspace,
            r#"{"version":1,"shell":{"tabs":[]},"open_projects":["/w/a"],"projects":{"active":"/w/a"}}"#,
        );
        let mut v = load::<WorkspaceFile>(&s).value;
        assert_eq!(v.open_projects, [PathBuf::from("/w/a")]);
        assert!(v.extra.contains_key("projects"));
        v.last_target = Some("cloud-service:o:i".into());
        save(&s, &v, false);
        s.flush();
        let back = load::<WorkspaceFile>(&s).value;
        assert_eq!(back, v);
        assert_eq!(back.extra["projects"]["active"], "/w/a");
        // The default round-trips too, through a memory store.
        let m = MemoryStore::default();
        save(&m, &WorkspaceFile::default(), false);
        assert_eq!(load::<WorkspaceFile>(&m).value, WorkspaceFile::default());
        assert_eq!(m.writes(), 1);
    }

    #[test]
    fn a_corrupt_file_is_moved_aside_and_defaults_load() {
        let (_d, s) = disk();
        let mut moved = Vec::new();
        for _ in 0..4 {
            put(&s, FileKind::Settings, "version = = 1\n[polling\n");
            let l = load::<Settings>(&s);
            assert_eq!(l.value, Settings::default());
            assert!(!l.read_only);
            let r = l.recovery.unwrap_or_else(|| panic!("no recovery"));
            assert_eq!(r.file, s.paths().file(FileKind::Settings));
            assert!(!r.error.is_empty());
            let name = r
                .moved_to
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("");
            assert!(name.starts_with("settings.toml.corrupt-"), "{name}");
            moved.push(r.moved_to);
            assert!(load::<Settings>(&s).recovery.is_none(), "raised once");
        }
        assert!(
            !moved[0].exists(),
            "a fourth corruption deletes the oldest copy"
        );
        assert!(moved[1..].iter().all(|p| p.exists()));
        let copies = fs::read_dir(&s.paths().root)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".corrupt-"))
            .count();
        assert_eq!(copies, 3);
    }

    #[test]
    fn a_wrong_type_is_corruption_too() {
        let m = MemoryStore::with(FileKind::Settings, "default_row_limit = \"lots\"\n");
        let l = load::<Settings>(&m);
        assert!(l.recovery.is_some());
        assert_eq!(m.corrupt(FileKind::Settings).len(), 1);
    }

    #[test]
    fn a_newer_file_loads_read_only_and_is_never_overwritten() {
        let (_d, s) = disk();
        let text = "version = 2\ndefault_row_limit = 5\nnew_thing = true\n";
        put(&s, FileKind::Settings, text);
        let l = load::<Settings>(&s);
        assert!(l.read_only && l.recovery.is_none());
        assert_eq!(l.value.default_row_limit, 5);
        let mut v = l.value;
        v.default_row_limit = 9;
        save(&s, &v, l.read_only);
        s.flush();
        assert_eq!(bytes(&s, FileKind::Settings), text);
    }

    /// A test-only file whose v0 called `row_limit` `rows`.
    #[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
    struct Legacy {
        version: u32,
        row_limit: u32,
    }

    impl Versioned for Legacy {
        const CURRENT: u32 = 1;
        const KIND: FileKind = FileKind::Jobs;
        fn migrate(from: u32, mut v: serde_json::Value) -> Result<serde_json::Value, MigrateError> {
            assert_eq!(from, 0);
            let obj = v
                .as_object_mut()
                .ok_or_else(|| MigrateError("not an object".into()))?;
            let rows = obj
                .remove("rows")
                .ok_or_else(|| MigrateError("no rows".into()))?;
            obj.insert("row_limit".into(), rows);
            Ok(v)
        }
    }

    #[test]
    fn a_v0_file_migrates_and_the_next_save_writes_v1() {
        let (_d, s) = disk();
        put(&s, FileKind::Jobs, r#"{"rows": 7}"#);
        let l = load::<Legacy>(&s);
        assert!(!l.read_only && l.recovery.is_none());
        assert_eq!(
            l.value,
            Legacy {
                version: 1,
                row_limit: 7
            }
        );
        assert_eq!(
            bytes(&s, FileKind::Jobs),
            r#"{"rows": 7}"#,
            "not written on load"
        );
        save(&s, &l.value, l.read_only);
        s.flush();
        let v: serde_json::Value =
            serde_json::from_str(&bytes(&s, FileKind::Jobs)).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(v, serde_json::json!({ "version": 1, "row_limit": 7 }));
        // A migration that fails is corruption.
        put(&s, FileKind::Jobs, r#"{"other": 1}"#);
        assert!(load::<Legacy>(&s).recovery.is_some());
    }

    fn keys(v: &serde_json::Value, out: &mut Vec<String>) {
        if let Some(m) = v.as_object() {
            for (k, v) in m {
                out.push(k.clone());
                keys(v, out);
            }
        }
    }

    #[test]
    fn no_file_holds_a_secret_field() {
        let mut names = Vec::new();
        for v in [
            serde_json::to_value(Settings::default()),
            serde_json::to_value(Settings {
                chctl_path: Some("/x".into()),
                ..Settings::default()
            }),
            serde_json::to_value(WorkspaceFile::default()),
        ] {
            keys(&v.unwrap_or_else(|e| panic!("{e}")), &mut names);
        }
        assert!(names.len() > 5, "{names:?}");
        for n in names {
            let n = n.to_ascii_lowercase();
            for bad in ["password", "secret", "token", "key_secret"] {
                assert!(!n.contains(bad), "field {n} looks like a secret");
            }
        }
    }
}
