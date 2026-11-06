//! [`MemoryStore`]: secrets in a map, for tests, headless runs and `WB_SECRETS=memory`. Nothing is
//! persisted; values are [`Secret`]s, so they are zeroized when replaced, deleted or dropped.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

use super::{Backend, Secret, SecretError, SecretKind, SecretStore, account};
use crate::TargetId;

#[derive(Default)]
pub struct MemoryStore {
    entries: Mutex<HashMap<String, Secret>>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn entries(&self) -> MutexGuard<'_, HashMap<String, Secret>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// How many entries are held (tests).
    pub fn len(&self) -> usize {
        self.entries().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl SecretStore for MemoryStore {
    fn get(&self, id: &TargetId, kind: SecretKind) -> Result<Option<Secret>, SecretError> {
        Ok(self.entries().get(&account(id, kind)).cloned())
    }

    fn set(&self, id: &TargetId, kind: SecretKind, value: &Secret) -> Result<(), SecretError> {
        self.entries().insert(account(id, kind), value.clone());
        Ok(())
    }

    fn delete(&self, id: &TargetId, kind: SecretKind) -> Result<(), SecretError> {
        self.entries().remove(&account(id, kind));
        Ok(())
    }

    fn backend(&self) -> Backend {
        Backend::Memory
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn ids() -> Vec<TargetId> {
        vec![
            TargetId::LocalClickHouse {
                project: "/work/acme".into(),
                name: "default".into(),
            },
            TargetId::LocalPostgres {
                project: "/work/acme".into(),
                key: "default-pg17".into(),
            },
            TargetId::CloudService {
                org: "org-1".into(),
                id: "svc-1".into(),
            },
            TargetId::CloudPostgres {
                org: "org-1".into(),
                id: "svc-1".into(),
            },
            TargetId::Remote {
                id: Uuid::from_u128(9),
            },
        ]
    }

    #[test]
    fn set_get_delete_round_trip() {
        let store = MemoryStore::new();
        let id = &ids()[4];
        store
            .set(id, SecretKind::Password, &Secret::from("hunter22"))
            .unwrap();
        let got = store.get(id, SecretKind::Password).unwrap().unwrap();
        assert_eq!(got.expose(), "hunter22");
        store
            .set(id, SecretKind::Password, &Secret::from("replaced"))
            .unwrap();
        assert_eq!(
            store
                .get(id, SecretKind::Password)
                .unwrap()
                .unwrap()
                .expose(),
            "replaced"
        );
        store.delete(id, SecretKind::Password).unwrap();
        assert_eq!(store.get(id, SecretKind::Password).unwrap(), None);
        assert!(store.is_empty());
    }

    #[test]
    fn missing_is_none_and_deleting_missing_is_ok() {
        let store = MemoryStore::new();
        for id in ids() {
            for kind in SecretKind::ALL {
                assert_eq!(store.get(&id, kind), Ok(None));
                assert_eq!(store.delete(&id, kind), Ok(()));
            }
        }
    }

    #[test]
    fn one_entry_per_kind_and_target() {
        let store = MemoryStore::new();
        for (i, id) in ids().iter().enumerate() {
            for kind in SecretKind::ALL {
                let v = format!("{}-{i}", kind.as_str());
                store.set(id, kind, &Secret::from(v)).unwrap();
            }
        }
        // Cloud service and Cloud Postgres share org and id but not an account.
        assert_eq!(store.len(), ids().len() * 2);
        for (i, id) in ids().iter().enumerate() {
            let pw = store.get(id, SecretKind::Password).unwrap().unwrap();
            assert_eq!(pw.expose(), format!("password-{i}"));
            let user = store.get(id, SecretKind::Username).unwrap().unwrap();
            assert_eq!(user.expose(), format!("username-{i}"));
        }
        assert_eq!(store.backend(), Backend::Memory);
    }
}
