//! Pinned consumers (WB-037): client groups from a target's Connections tab saved under a name,
//! persisted as `~/.clickhouse/workbench/consumers.toml`. WB-036's infra map reads the store
//! to draw `target → consumer` edges, so it lives here rather than in a wb-app feature.
//!
//! ```toml
//! version = 1
//!
//! [[consumer]]
//! id = "8d6c3a52-1f0e-4a8e-9b51-0c2d6e5f7a10"
//! target = "cloud-service:6d2c…:0b7e…"   # TargetId::key()
//! name = "orders-api"
//! user = "svc_orders"                   # optional: any user when absent
//! class = "Driver"
//! product = "Python (clickhouse-connect)"
//! address = "10.0.8.3"                  # optional: any address when absent
//! ```
//!
//! A pin matches a client group of the same target with the same class and product, and the
//! same user and address where the pin names them. Entries this version can't read (a bad
//! target key, a missing field) and unknown top-level keys are kept and written back.

use std::fmt;

use serde::{Deserialize, Serialize};
use toml::{Table, Value};
use uuid::Uuid;

use crate::TargetId;
use crate::persist::{FileKind, RawStore};

/// The file's schema version.
pub const VERSION: i64 = 1;

/// One client group pinned as a named consumer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsumerPin {
    pub id: Uuid,
    pub target: TargetId,
    pub name: String,
    pub user: Option<String>,
    pub class: String,
    pub product: String,
    pub address: Option<String>,
}

/// What a pin is matched against: one merged client group of a target's Connections tab
/// (user, client class and product, address as shown).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClientGroup {
    pub user: String,
    pub class: String,
    pub product: String,
    pub address: String,
}

impl ConsumerPin {
    /// A new pin for `group` on `target`, matching its user and address exactly.
    pub fn for_group(target: TargetId, name: impl Into<String>, group: &ClientGroup) -> Self {
        ConsumerPin {
            id: Uuid::new_v4(),
            target,
            name: name.into(),
            user: Some(group.user.clone()),
            class: group.class.clone(),
            product: group.product.clone(),
            address: Some(group.address.clone()).filter(|a| !a.is_empty()),
        }
    }

    /// Whether this pin names `group` on `target`.
    pub fn matches(&self, target: &TargetId, group: &ClientGroup) -> bool {
        &self.target == target
            && self.class == group.class
            && self.product == group.product
            && self.user.as_ref().is_none_or(|u| *u == group.user)
            && self.address.as_ref().is_none_or(|a| *a == group.address)
    }
}

/// The file's entry, as written.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Entry {
    id: Uuid,
    target: String,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user: Option<String>,
    class: String,
    product: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    address: Option<String>,
}

impl Entry {
    fn pin(self) -> Option<ConsumerPin> {
        Some(ConsumerPin {
            id: self.id,
            target: TargetId::from_key(&self.target)?,
            name: self.name,
            user: self.user,
            class: self.class,
            product: self.product,
            address: self.address,
        })
    }

    fn of(p: &ConsumerPin) -> Entry {
        Entry {
            id: p.id,
            target: p.target.key(),
            name: p.name.clone(),
            user: p.user.clone(),
            class: p.class.clone(),
            product: p.product.clone(),
            address: p.address.clone(),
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
            LoadError::Io(e) => write!(f, "consumers.toml: {e}"),
            LoadError::Parse(e) => write!(f, "consumers.toml: {e}"),
        }
    }
}

impl std::error::Error for LoadError {}

/// Every pinned consumer, plus what the file held that this version doesn't understand.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ConsumerStore {
    pins: Vec<ConsumerPin>,
    /// `[[consumer]]` entries that didn't decode, written back as read.
    unreadable: Vec<Value>,
    /// Unknown top-level keys.
    extra: Table,
    /// Increments on every change.
    generation: u64,
}

impl ConsumerStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Parses the file's text.
    pub fn from_toml(text: &str) -> Result<ConsumerStore, toml::de::Error> {
        let mut doc: Table = text.parse()?;
        doc.remove("version");
        let mut out = ConsumerStore::default();
        match doc.remove("consumer") {
            Some(Value::Array(items)) => {
                for v in items {
                    match v.clone().try_into::<Entry>().ok().and_then(Entry::pin) {
                        Some(p) => out.pins.push(p),
                        None => out.unreadable.push(v),
                    }
                }
            }
            Some(v) => {
                out.extra.insert("consumer".into(), v);
            }
            None => {}
        }
        out.extra.extend(doc);
        Ok(out)
    }

    /// The file's text: `version`, unknown keys, then one `[[consumer]]` per pin.
    pub fn to_toml(&self) -> String {
        let mut doc = Table::new();
        doc.insert("version".into(), Value::Integer(VERSION));
        for (k, v) in &self.extra {
            doc.insert(k.clone(), v.clone());
        }
        let mut items: Vec<Value> = self
            .pins
            .iter()
            .filter_map(|p| Value::try_from(Entry::of(p)).ok())
            .collect();
        items.extend(self.unreadable.iter().cloned());
        if !items.is_empty() {
            doc.insert("consumer".into(), Value::Array(items));
        }
        toml::to_string(&doc).unwrap_or_default()
    }

    /// Reads the file from `store`; a missing file is an empty store.
    pub fn load_from(store: &dyn RawStore) -> Result<ConsumerStore, LoadError> {
        match store.read(FileKind::Consumers) {
            Ok(Some(bytes)) => {
                let text = String::from_utf8(bytes).map_err(|e| {
                    LoadError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, e))
                })?;
                ConsumerStore::from_toml(&text).map_err(LoadError::Parse)
            }
            Ok(None) => Ok(ConsumerStore::default()),
            Err(e) => Err(LoadError::Io(e)),
        }
    }

    /// Queues the file on `store` (atomic, coalesced with other queued writes of it).
    pub fn save_to(&self, store: &dyn RawStore) {
        store.write(FileKind::Consumers, self.to_toml().into_bytes());
    }

    /// Adds `pin`, replacing an existing pin for the same group; returns its id.
    pub fn add(&mut self, pin: ConsumerPin) -> Uuid {
        self.pins.retain(|p| {
            !(p.target == pin.target
                && p.class == pin.class
                && p.product == pin.product
                && p.user == pin.user
                && p.address == pin.address)
        });
        let id = pin.id;
        self.pins.push(pin);
        self.generation += 1;
        id
    }

    /// Removes the pin `id`; whether there was one.
    pub fn remove(&mut self, id: Uuid) -> bool {
        let n = self.pins.len();
        self.pins.retain(|p| p.id != id);
        let removed = self.pins.len() != n;
        if removed {
            self.generation += 1;
        }
        removed
    }

    /// The first pin naming `group` on `target`.
    pub fn matching(&self, target: &TargetId, group: &ClientGroup) -> Option<&ConsumerPin> {
        self.pins.iter().find(|p| p.matches(target, group))
    }

    /// Every pin on `target`, in the order they were added.
    pub fn for_target<'a>(&'a self, target: &'a TargetId) -> impl Iterator<Item = &'a ConsumerPin> {
        self.pins.iter().filter(move |p| &p.target == target)
    }

    pub fn get(&self, id: Uuid) -> Option<&ConsumerPin> {
        self.pins.iter().find(|p| p.id == id)
    }

    pub fn pins(&self) -> &[ConsumerPin] {
        &self.pins
    }

    pub fn len(&self) -> usize {
        self.pins.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pins.is_empty()
    }

    /// Bumped by every change.
    pub fn generation(&self) -> u64 {
        self.generation
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::persist::MemoryStore;

    fn cloud() -> TargetId {
        TargetId::CloudService {
            org: "00000000-0000-4000-8000-000000000001".into(),
            id: "00000000-0000-4000-8000-000000000002".into(),
        }
    }

    fn group() -> ClientGroup {
        ClientGroup {
            user: "svc_orders".into(),
            class: "Driver".into(),
            product: "Python (clickhouse-connect)".into(),
            address: "10.0.8.3".into(),
        }
    }

    #[test]
    fn pin_matches_its_group_and_not_others() {
        let p = ConsumerPin::for_group(cloud(), "orders-api", &group());
        assert!(p.matches(&cloud(), &group()));
        let other_user = ClientGroup {
            user: "grafana_ro".into(),
            ..group()
        };
        assert!(!p.matches(&cloud(), &other_user));
        let local = TargetId::LocalClickHouse {
            project: "/fixture/acme".into(),
            name: "default".into(),
        };
        assert!(!p.matches(&local, &group()));
        let any_address = ConsumerPin {
            address: None,
            ..p.clone()
        };
        let moved = ClientGroup {
            address: "10.0.8.4".into(),
            ..group()
        };
        assert!(any_address.matches(&cloud(), &moved));
        assert!(!p.matches(&cloud(), &moved));
    }

    #[test]
    fn round_trips_through_a_store_and_keeps_unknowns() {
        let mem = MemoryStore::default();
        let mut s = ConsumerStore::new();
        let id = s.add(ConsumerPin::for_group(cloud(), "orders-api", &group()));
        s.save_to(&mem);
        let back = ConsumerStore::load_from(&mem).unwrap();
        assert_eq!(back.pins(), s.pins());
        assert_eq!(back.matching(&cloud(), &group()).map(|p| p.id), Some(id));

        let text = format!(
            "version = 1\nfuture = \"kept\"\n\n{}\n[[consumer]]\nid = \"{}\"\ntarget = \"nonsense\"\nname = \"x\"\nclass = \"Bi\"\nproduct = \"Grafana\"\n",
            s.to_toml()
                .lines()
                .filter(|l| !l.starts_with("version"))
                .collect::<Vec<_>>()
                .join("\n"),
            Uuid::nil()
        );
        let read = ConsumerStore::from_toml(&text).unwrap();
        assert_eq!(read.len(), 1);
        let out = read.to_toml();
        assert!(out.contains("future = \"kept\""), "{out}");
        assert!(out.contains("target = \"nonsense\""), "{out}");
        assert!(ConsumerStore::from_toml(&out).unwrap().len() == 1);
    }

    #[test]
    fn add_replaces_the_same_group_and_remove_forgets() {
        let mut s = ConsumerStore::new();
        s.add(ConsumerPin::for_group(cloud(), "a", &group()));
        let id = s.add(ConsumerPin::for_group(cloud(), "b", &group()));
        assert_eq!(s.len(), 1);
        assert_eq!(s.get(id).map(|p| p.name.as_str()), Some("b"));
        let g = s.generation();
        assert!(s.remove(id));
        assert!(!s.remove(id));
        assert!(s.is_empty());
        assert_eq!(s.generation(), g + 1);
        assert_eq!(
            ConsumerStore::load_from(&MemoryStore::default())
                .unwrap()
                .len(),
            0
        );
    }
}
