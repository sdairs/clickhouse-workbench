//! Remembered compare pairs (WB-039): a left and a right ClickHouse target with a database on
//! each, persisted as `~/.clickhouse/workbench/compare-pairs.toml`. WB-036's infra map draws
//! pairs as dashed edges, so the store lives here rather than in the wb-app feature.
//!
//! ```toml
//! version = 1
//!
//! [[pair]]
//! left = "local-clickhouse:%2Ffixture%2Facme:default"   # TargetId::key()
//! right = "cloud-service:<org>:<id>"
//! left_db = "analytics"
//! right_db = "analytics_prod"
//! name = "local ↔ prod"                                   # optional
//! last_used = "2026-11-06T09:30:00.250Z"
//! ```
//!
//! A pair is identified by its two targets and two databases: running it again only moves
//! `last_used`. Entries this version can't read and unknown top-level keys are kept and written
//! back.

use std::fmt;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use toml::{Table, Value};

use crate::TargetId;
use crate::history::{fmt_ts, parse_ts};
use crate::persist::{FileKind, RawStore};

/// The file's schema version.
pub const VERSION: i64 = 1;

/// Pairs kept; the least recently used beyond this are dropped.
pub const MAX_PAIRS: usize = 50;

/// Two targets and a database on each.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComparePair {
    pub left: TargetId,
    pub right: TargetId,
    pub left_db: String,
    pub right_db: String,
    pub name: Option<String>,
    pub last_used: SystemTime,
}

impl ComparePair {
    /// A pair comparing the same database name on both sides.
    pub fn new(left: TargetId, right: TargetId, db: &str, last_used: SystemTime) -> Self {
        ComparePair {
            left,
            right,
            left_db: db.to_owned(),
            right_db: db.to_owned(),
            name: None,
            last_used,
        }
    }

    /// Whether `other` compares the same two sides (name and `last_used` aside).
    pub fn same_sides(&self, other: &ComparePair) -> bool {
        self.left == other.left
            && self.right == other.right
            && self.left_db == other.left_db
            && self.right_db == other.right_db
    }

    /// The right database differs from the left: a name mapping.
    pub fn is_mapped(&self) -> bool {
        self.left_db != self.right_db
    }

    /// Left and right swapped (with their databases).
    pub fn swapped(&self) -> ComparePair {
        ComparePair {
            left: self.right.clone(),
            right: self.left.clone(),
            left_db: self.right_db.clone(),
            right_db: self.left_db.clone(),
            name: self.name.clone(),
            last_used: self.last_used,
        }
    }

    /// A `/`-free id for element keys and palette rows.
    pub fn key(&self) -> String {
        let raw = format!(
            "{}|{}|{}|{}",
            self.left.key(),
            self.right.key(),
            self.left_db,
            self.right_db
        );
        let hex = blake3::hash(raw.as_bytes()).to_hex();
        hex.as_str()[..16].to_owned()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Entry {
    left: String,
    right: String,
    left_db: String,
    right_db: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    last_used: String,
}

impl Entry {
    fn pair(self) -> Option<ComparePair> {
        Some(ComparePair {
            left: TargetId::from_key(&self.left)?,
            right: TargetId::from_key(&self.right)?,
            left_db: self.left_db,
            right_db: self.right_db,
            name: self.name,
            last_used: parse_ts(&self.last_used)?,
        })
    }

    fn of(p: &ComparePair) -> Entry {
        Entry {
            left: p.left.key(),
            right: p.right.key(),
            left_db: p.left_db.clone(),
            right_db: p.right_db.clone(),
            name: p.name.clone(),
            last_used: fmt_ts(p.last_used),
        }
    }
}

/// Why the file could not be read.
#[derive(Debug)]
pub enum LoadError {
    Io(std::io::Error),
    Parse(toml::de::Error),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::Io(e) => write!(f, "compare-pairs.toml: {e}"),
            LoadError::Parse(e) => write!(f, "compare-pairs.toml: {e}"),
        }
    }
}

impl std::error::Error for LoadError {}

/// Every remembered pair, plus what the file held that this version doesn't understand.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ComparePairStore {
    pairs: Vec<ComparePair>,
    unreadable: Vec<Value>,
    extra: Table,
    generation: u64,
}

impl ComparePairStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Parses the file's text.
    pub fn from_toml(text: &str) -> Result<ComparePairStore, toml::de::Error> {
        let mut doc: Table = text.parse()?;
        doc.remove("version");
        let mut out = ComparePairStore::default();
        match doc.remove("pair") {
            Some(Value::Array(items)) => {
                for v in items {
                    match v.clone().try_into::<Entry>().ok().and_then(Entry::pair) {
                        Some(p) => out.pairs.push(p),
                        None => out.unreadable.push(v),
                    }
                }
            }
            Some(v) => {
                out.extra.insert("pair".into(), v);
            }
            None => {}
        }
        out.extra.extend(doc);
        out.sort();
        Ok(out)
    }

    /// The file's text: `version`, unknown keys, then one `[[pair]]` per pair, most recent first.
    pub fn to_toml(&self) -> String {
        let mut doc = Table::new();
        doc.insert("version".into(), Value::Integer(VERSION));
        for (k, v) in &self.extra {
            doc.insert(k.clone(), v.clone());
        }
        let mut items: Vec<Value> = self
            .pairs
            .iter()
            .filter_map(|p| Value::try_from(Entry::of(p)).ok())
            .collect();
        items.extend(self.unreadable.iter().cloned());
        if !items.is_empty() {
            doc.insert("pair".into(), Value::Array(items));
        }
        toml::to_string(&doc).unwrap_or_default()
    }

    /// Reads the file from `store`; a missing file is an empty store.
    pub fn load_from(store: &dyn RawStore) -> Result<ComparePairStore, LoadError> {
        match store.read(FileKind::ComparePairs) {
            Ok(Some(bytes)) => {
                let text = String::from_utf8(bytes).map_err(|e| {
                    LoadError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, e))
                })?;
                ComparePairStore::from_toml(&text).map_err(LoadError::Parse)
            }
            Ok(None) => Ok(ComparePairStore::default()),
            Err(e) => Err(LoadError::Io(e)),
        }
    }

    /// Queues the file on `store`.
    pub fn save_to(&self, store: &dyn RawStore) {
        store.write(FileKind::ComparePairs, self.to_toml().into_bytes());
    }

    fn sort(&mut self) {
        self.pairs.sort_by_key(|p| std::cmp::Reverse(p.last_used));
    }

    /// Records a run of `pair` at `pair.last_used`: an existing pair with the same sides moves to
    /// the front (keeping its name unless `pair` names it), a new one is added. Returns its index.
    pub fn touch(&mut self, pair: ComparePair) -> usize {
        let name = match self.pairs.iter().position(|p| p.same_sides(&pair)) {
            Some(i) => {
                let old = self.pairs.remove(i);
                pair.name.clone().or(old.name)
            }
            None => pair.name.clone(),
        };
        let pair = ComparePair { name, ..pair };
        self.pairs.push(pair.clone());
        self.sort();
        self.pairs.truncate(MAX_PAIRS);
        self.generation += 1;
        self.pairs
            .iter()
            .position(|p| p.same_sides(&pair))
            .unwrap_or(0)
    }

    /// Renames the pair at `index` (`None` clears the name).
    pub fn rename(&mut self, index: usize, name: Option<String>) -> bool {
        match self.pairs.get_mut(index) {
            Some(p) => {
                p.name = name.filter(|n| !n.trim().is_empty());
                self.generation += 1;
                true
            }
            None => false,
        }
    }

    /// Forgets the pair at `index`.
    pub fn remove(&mut self, index: usize) -> Option<ComparePair> {
        (index < self.pairs.len()).then(|| {
            self.generation += 1;
            self.pairs.remove(index)
        })
    }

    /// Every pair, most recently used first.
    pub fn pairs(&self) -> &[ComparePair] {
        &self.pairs
    }

    pub fn get(&self, index: usize) -> Option<&ComparePair> {
        self.pairs.get(index)
    }

    /// The pair with this [`ComparePair::key`].
    pub fn by_key(&self, key: &str) -> Option<(usize, &ComparePair)> {
        self.pairs.iter().enumerate().find(|(_, p)| p.key() == key)
    }

    /// Every pair with `target` on either side.
    pub fn involving<'a>(&'a self, target: &'a TargetId) -> impl Iterator<Item = &'a ComparePair> {
        self.pairs
            .iter()
            .filter(move |p| &p.left == target || &p.right == target)
    }

    pub fn len(&self) -> usize {
        self.pairs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }

    /// Bumped by every change.
    pub fn generation(&self) -> u64 {
        self.generation
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::*;
    use crate::persist::MemoryStore;

    fn local() -> TargetId {
        TargetId::LocalClickHouse {
            project: "/fixture/acme".into(),
            name: "default".into(),
        }
    }

    fn cloud() -> TargetId {
        TargetId::CloudService {
            org: "00000000-0000-4000-8000-000000000001".into(),
            id: "00000000-0000-4000-8000-000000000011".into(),
        }
    }

    fn at(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_790_000_000 + secs)
    }

    #[test]
    fn pairs_round_trip_and_reorder_by_last_use() {
        let mem = MemoryStore::default();
        let mut s = ComparePairStore::new();
        s.touch(ComparePair::new(local(), cloud(), "raw", at(10)));
        let mut mapped = ComparePair::new(cloud(), local(), "analytics", at(20));
        mapped.right_db = "analytics_prod".into();
        mapped.name = Some("prod ↔ local".into());
        s.touch(mapped.clone());
        assert_eq!(s.pairs()[0].left_db, "analytics");
        assert!(s.pairs()[0].is_mapped());
        s.save_to(&mem);

        // A restart reads them back in the same order.
        let mut back = ComparePairStore::load_from(&mem).unwrap();
        assert_eq!(back.pairs(), s.pairs());

        // Running the older pair again moves it to the front without a duplicate.
        back.touch(ComparePair::new(local(), cloud(), "raw", at(30)));
        assert_eq!(back.len(), 2);
        assert_eq!(back.pairs()[0].left_db, "raw");
        assert_eq!(back.pairs()[0].last_used, at(30));
        // A re-run without a name keeps the one it had.
        back.touch(ComparePair {
            name: None,
            last_used: at(40),
            ..mapped
        });
        assert_eq!(back.pairs()[0].name.as_deref(), Some("prod ↔ local"));
        back.save_to(&mem);
        let again = ComparePairStore::load_from(&mem).unwrap();
        assert_eq!(again.pairs()[0].left_db, "analytics");
        assert_eq!(again.pairs()[1].left_db, "raw");
        assert_eq!(again.involving(&cloud()).count(), 2);
    }

    #[test]
    fn unknowns_are_kept_and_keys_are_slash_free() {
        let s = {
            let mut s = ComparePairStore::new();
            s.touch(ComparePair::new(local(), cloud(), "raw", at(1)));
            s
        };
        let text = format!(
            "future = \"kept\"\n{}\n[[pair]]\nleft = \"nonsense\"\nright = \"x\"\nleft_db = \"a\"\nright_db = \"a\"\nlast_used = \"bad\"\n",
            s.to_toml()
        );
        let read = ComparePairStore::from_toml(&text).unwrap();
        assert_eq!(read.len(), 1);
        let out = read.to_toml();
        assert!(out.contains("future = \"kept\""), "{out}");
        assert!(out.contains("left = \"nonsense\""), "{out}");
        let p = &read.pairs()[0];
        assert!(!p.key().contains('/'));
        assert_eq!(read.by_key(&p.key()).map(|(i, _)| i), Some(0));
        assert_ne!(p.key(), p.swapped().key());
        assert_eq!(p.swapped().swapped(), *p);
    }

    #[test]
    fn rename_remove_and_the_cap() {
        let mut s = ComparePairStore::new();
        for i in 0..(MAX_PAIRS as u64 + 5) {
            s.touch(ComparePair::new(local(), cloud(), &format!("db{i}"), at(i)));
        }
        assert_eq!(s.len(), MAX_PAIRS);
        assert_eq!(s.pairs()[0].left_db, format!("db{}", MAX_PAIRS + 4));
        let g = s.generation();
        assert!(s.rename(0, Some("main".into())));
        assert_eq!(s.get(0).and_then(|p| p.name.as_deref()), Some("main"));
        assert!(s.rename(0, Some("  ".into())));
        assert_eq!(s.get(0).and_then(|p| p.name.clone()), None);
        assert!(s.remove(0).is_some());
        assert!(s.remove(1000).is_none());
        assert_eq!(s.generation(), g + 3);
    }
}
