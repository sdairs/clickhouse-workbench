//! Secrets the app holds (WB-048): remote passwords and Cloud service passwords the user pastes or
//! gets from `reset-password` / `create`.
//!
//! They live in the OS keychain ([`KeyringStore`]) under service [`SERVICE`] and account
//! [`account`] (`password/<TargetId::key()>`), never in the app's files, logs or the context
//! bridge. Headless runs, tests and `WB_SECRETS=memory` use [`MemoryStore`] and never touch the
//! keychain. Every password loaded or saved is registered with the [`Redactor`] so it can't leave
//! memory in clear through an output path. User names are not secret and are never registered.
//!
//! All [`SecretStore`] calls block (the keychain may show a prompt); callers run them off the UI
//! thread, e.g. with [`CachedSecrets::get_async`].

mod keyring_store;
mod memory;
pub mod redact;

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};

pub use keyring_store::KeyringStore;
pub use memory::MemoryStore;
pub use redact::{RedactingWriter, Redactor};
pub use wb_chctl::Secret;

use crate::TargetId;

/// The keychain service every entry is filed under.
pub const SERVICE: &str = "com.clickhouse.workbench";

/// The environment variable that forces the in-memory store (`WB_SECRETS=memory`).
pub const ENV_VAR: &str = "WB_SECRETS";

/// What a keychain entry holds for a target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SecretKind {
    /// The ClickHouse or Postgres user's password.
    Password,
    /// The user name. Not secret, but stored beside the password for remotes.
    Username,
}

impl SecretKind {
    pub const ALL: [SecretKind; 2] = [SecretKind::Password, SecretKind::Username];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::Username => "username",
        }
    }
}

/// Why a store call failed. A missing entry is not an error (`Ok(None)`). Messages never contain a
/// secret value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SecretError {
    /// No usable store on this machine or platform.
    Unavailable(String),
    /// The keychain refused access (locked, read-only, or access not granted).
    Denied,
    Other(String),
}

impl fmt::Display for SecretError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(m) => write!(f, "keychain unavailable: {m}"),
            Self::Denied => f.write_str("keychain access denied"),
            Self::Other(m) => write!(f, "keychain error: {m}"),
        }
    }
}

impl std::error::Error for SecretError {}

/// Which backend a store writes to, so the UI can say "Saved in Keychain" only when it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Keychain,
    Memory,
}

/// A place secrets are kept. Calls block; run them off the UI thread.
pub trait SecretStore: Send + Sync {
    /// `Ok(None)` when there is no entry.
    fn get(&self, id: &TargetId, kind: SecretKind) -> Result<Option<Secret>, SecretError>;
    fn set(&self, id: &TargetId, kind: SecretKind, value: &Secret) -> Result<(), SecretError>;
    /// Deleting a missing entry is `Ok(())`.
    fn delete(&self, id: &TargetId, kind: SecretKind) -> Result<(), SecretError>;
    fn backend(&self) -> Backend;
}

/// The keychain account for a target's secret: `<kind>/<TargetId::key()>`, e.g.
/// `password/remote:00000000-0000-0000-0000-000000000001`. One entry per (kind, target), never
/// keyed by user name, so two remotes with the same user never collide. A remote's `secret_ref`
/// is this string, never the value.
pub fn account(id: &TargetId, kind: SecretKind) -> String {
    format!("{}/{}", kind.as_str(), id.key())
}

/// The store for this run: [`MemoryStore`] when `headless` or `WB_SECRETS=memory`, else the
/// keychain.
pub fn store_from_env(headless: bool) -> Arc<dyn SecretStore> {
    let env = std::env::var(ENV_VAR).ok();
    store_for(headless, env.as_deref(), || Arc::new(KeyringStore::new()))
}

/// [`store_from_env`] with the environment value and the keychain constructor passed in, so a test
/// can prove the keychain is never built for a headless run.
pub fn store_for(
    headless: bool,
    env: Option<&str>,
    keychain: impl FnOnce() -> Arc<dyn SecretStore>,
) -> Arc<dyn SecretStore> {
    if headless || env == Some("memory") {
        Arc::new(MemoryStore::new())
    } else {
        keychain()
    }
}

/// A store plus the session cache: a secret is read from the store on first use, then served from
/// memory (as a zeroizing [`Secret`]). Every [`SecretKind::Password`] read or written is
/// registered with the redactor; a delete forgets it unless another cached entry still holds the
/// same value. User names are not secret and are never registered (redacting `default` would
/// mangle every message about the default user or database).
///
/// `wb_query::conn::SecretSource` is implemented for this type in `wb-query` (the trait's crate).
/// A cache miss reads the keychain, so callers stay off the UI thread.
pub struct CachedSecrets {
    store: Arc<dyn SecretStore>,
    cache: Mutex<HashMap<String, Secret>>,
    redactor: &'static Redactor,
}

impl CachedSecrets {
    pub fn new(store: Arc<dyn SecretStore>) -> Self {
        Self::with_redactor(store, Redactor::global())
    }

    /// For tests that must not share the global redactor.
    pub fn with_redactor(store: Arc<dyn SecretStore>, redactor: &'static Redactor) -> Self {
        Self {
            store,
            cache: Mutex::new(HashMap::new()),
            redactor,
        }
    }

    pub fn store(&self) -> &Arc<dyn SecretStore> {
        &self.store
    }

    fn cache(&self) -> MutexGuard<'_, HashMap<String, Secret>> {
        self.cache.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The cached value, else the store's (then cached). Blocks on a miss.
    pub fn get(&self, id: &TargetId, kind: SecretKind) -> Result<Option<Secret>, SecretError> {
        let key = account(id, kind);
        if let Some(s) = self.cache().get(&key) {
            return Ok(Some(s.clone()));
        }
        let loaded = self.store.get(id, kind)?;
        if let Some(s) = &loaded {
            if kind == SecretKind::Password {
                self.redactor.register(s);
            }
            self.cache().insert(key, s.clone());
        }
        Ok(loaded)
    }

    /// Saves to the store, then caches. Nothing is cached when the store fails.
    pub fn set(&self, id: &TargetId, kind: SecretKind, value: Secret) -> Result<(), SecretError> {
        if kind == SecretKind::Password {
            self.redactor.register(&value);
        }
        self.store.set(id, kind, &value)?;
        self.cache().insert(account(id, kind), value);
        Ok(())
    }

    /// "Forget password", or the target was removed: deletes the entry and the cached value.
    pub fn delete(&self, id: &TargetId, kind: SecretKind) -> Result<(), SecretError> {
        self.store.delete(id, kind)?;
        if kind != SecretKind::Password {
            self.cache().remove(&account(id, kind));
            return Ok(());
        }
        let mut cache = self.cache();
        if let Some(old) = cache.remove(&account(id, kind)) {
            // Another target may share the password; keep redacting it while that one is loaded.
            let still_held = cache
                .iter()
                .any(|(k, v)| k.starts_with("password/") && *v == old);
            if !still_held {
                self.redactor.forget(&old);
            }
        }
        Ok(())
    }

    /// Deletes every kind of entry for a removed target.
    pub fn delete_target(&self, id: &TargetId) -> Result<(), SecretError> {
        for kind in SecretKind::ALL {
            self.delete(id, kind)?;
        }
        Ok(())
    }

    /// Drops the cached values for `id`, so the next `get` reads the store again. The values stay
    /// registered with the redactor: they may already be in text the app holds.
    pub fn invalidate(&self, id: &TargetId) {
        let mut cache = self.cache();
        for kind in SecretKind::ALL {
            cache.remove(&account(id, kind));
        }
    }

    /// [`get`](Self::get) on Tokio's blocking pool, for callers on the runtime.
    pub async fn get_async(
        self: &Arc<Self>,
        id: TargetId,
        kind: SecretKind,
    ) -> Result<Option<Secret>, SecretError> {
        let this = Arc::clone(self);
        tokio::task::spawn_blocking(move || this.get(&id, kind))
            .await
            .map_err(|e| SecretError::Other(format!("secret lookup task failed: {e}")))?
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use uuid::Uuid;

    fn remote(n: u128) -> TargetId {
        TargetId::Remote {
            id: Uuid::from_u128(n),
        }
    }

    fn leaked() -> &'static Redactor {
        Box::leak(Box::new(Redactor::new()))
    }

    #[test]
    fn account_format_per_target_variant() {
        let cases = [
            (
                TargetId::LocalClickHouse {
                    project: "/work/acme".into(),
                    name: "default".into(),
                },
                "password/local-clickhouse:%2Fwork%2Facme:default",
            ),
            (
                TargetId::LocalPostgres {
                    project: "/work/acme".into(),
                    key: "default-pg17".into(),
                },
                "password/local-postgres:%2Fwork%2Facme:default-pg17",
            ),
            (
                TargetId::CloudService {
                    org: "org-1".into(),
                    id: "svc-1".into(),
                },
                "password/cloud-service:org-1:svc-1",
            ),
            (
                TargetId::CloudPostgres {
                    org: "org-1".into(),
                    id: "pg-1".into(),
                },
                "password/cloud-postgres:org-1:pg-1",
            ),
            (
                remote(1),
                "password/remote:00000000-0000-0000-0000-000000000001",
            ),
        ];
        for (id, want) in cases {
            assert_eq!(account(&id, SecretKind::Password), want);
            // The account is `<kind>/` plus a key that never contains `/`.
            let user = account(&id, SecretKind::Username);
            assert_eq!(user, want.replacen("password/", "username/", 1));
            assert_eq!(user.matches('/').count(), 1, "{user}");
        }
    }

    /// A keychain stand-in that counts every call, to prove headless runs never reach it.
    #[derive(Default)]
    struct Counting(AtomicUsize);

    impl SecretStore for Counting {
        fn get(&self, _: &TargetId, _: SecretKind) -> Result<Option<Secret>, SecretError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(None)
        }
        fn set(&self, _: &TargetId, _: SecretKind, _: &Secret) -> Result<(), SecretError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn delete(&self, _: &TargetId, _: SecretKind) -> Result<(), SecretError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn backend(&self) -> Backend {
            Backend::Keychain
        }
    }

    #[test]
    fn headless_and_env_memory_never_build_or_call_the_keychain() {
        let built = AtomicUsize::new(0);
        let calls = Arc::new(Counting::default());
        for (headless, env) in [
            (true, None),
            (true, Some("keychain")),
            (false, Some("memory")),
        ] {
            let store = store_for(headless, env, || {
                built.fetch_add(1, Ordering::SeqCst);
                calls.clone()
            });
            assert_eq!(store.backend(), Backend::Memory, "{headless} {env:?}");
            let id = remote(2);
            store
                .set(&id, SecretKind::Password, &Secret::from("hunter22"))
                .unwrap();
            assert!(store.get(&id, SecretKind::Password).unwrap().is_some());
            store.delete(&id, SecretKind::Password).unwrap();
        }
        assert_eq!(built.load(Ordering::SeqCst), 0);
        assert_eq!(calls.0.load(Ordering::SeqCst), 0);

        let store = store_for(false, None, || {
            built.fetch_add(1, Ordering::SeqCst);
            calls.clone()
        });
        assert_eq!(store.backend(), Backend::Keychain);
        assert_eq!(built.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn store_from_env_headless_is_memory() {
        assert_eq!(store_from_env(true).backend(), Backend::Memory);
    }

    #[test]
    fn cached_reads_the_store_once_and_registers_with_the_redactor() {
        let counting = Arc::new(Counting::default());
        let mem = Arc::new(MemoryStore::new());
        let id = remote(3);
        mem.set(&id, SecretKind::Password, &Secret::from("cached-pass-1"))
            .unwrap();
        let red = leaked();
        let cached = CachedSecrets::with_redactor(mem.clone(), red);
        assert_eq!(
            cached
                .get(&id, SecretKind::Password)
                .unwrap()
                .unwrap()
                .expose(),
            "cached-pass-1"
        );
        assert_eq!(red.redact("x cached-pass-1 y"), "x <redacted> y");

        // A second read is served from the cache, even after the store changes underneath.
        mem.set(&id, SecretKind::Password, &Secret::from("changed-pass-2"))
            .unwrap();
        assert_eq!(
            cached
                .get(&id, SecretKind::Password)
                .unwrap()
                .unwrap()
                .expose(),
            "cached-pass-1"
        );
        cached.invalidate(&id);
        assert_eq!(
            cached
                .get(&id, SecretKind::Password)
                .unwrap()
                .unwrap()
                .expose(),
            "changed-pass-2"
        );
        // Invalidate keeps the old value registered.
        assert_eq!(red.redact("cached-pass-1"), "<redacted>");

        cached.delete(&id, SecretKind::Password).unwrap();
        assert_eq!(cached.get(&id, SecretKind::Password).unwrap(), None);
        assert_eq!(red.redact("changed-pass-2"), "changed-pass-2");

        // A miss is not cached.
        let cached = CachedSecrets::with_redactor(counting.clone(), leaked());
        assert_eq!(cached.get(&id, SecretKind::Username).unwrap(), None);
        assert_eq!(cached.get(&id, SecretKind::Username).unwrap(), None);
        assert_eq!(counting.0.load(Ordering::SeqCst), 2);
    }

    struct Failing;

    impl SecretStore for Failing {
        fn get(&self, _: &TargetId, _: SecretKind) -> Result<Option<Secret>, SecretError> {
            Err(SecretError::Denied)
        }
        fn set(&self, _: &TargetId, _: SecretKind, _: &Secret) -> Result<(), SecretError> {
            Err(SecretError::Unavailable("no keychain".into()))
        }
        fn delete(&self, _: &TargetId, _: SecretKind) -> Result<(), SecretError> {
            Err(SecretError::Other("boom".into()))
        }
        fn backend(&self) -> Backend {
            Backend::Keychain
        }
    }

    #[test]
    fn store_errors_surface_and_nothing_is_cached() {
        let cached = CachedSecrets::with_redactor(Arc::new(Failing), leaked());
        let id = remote(4);
        assert_eq!(
            cached.get(&id, SecretKind::Password),
            Err(SecretError::Denied)
        );
        assert!(matches!(
            cached.set(&id, SecretKind::Password, Secret::from("never-cached")),
            Err(SecretError::Unavailable(_))
        ));
        assert_eq!(
            cached.get(&id, SecretKind::Password),
            Err(SecretError::Denied)
        );
        assert!(cached.delete_target(&id).is_err());
    }

    #[test]
    fn delete_target_removes_both_kinds() {
        let mem = Arc::new(MemoryStore::new());
        let cached = CachedSecrets::with_redactor(mem.clone(), leaked());
        let id = remote(5);
        cached
            .set(&id, SecretKind::Username, Secret::from("default"))
            .unwrap();
        cached
            .set(&id, SecretKind::Password, Secret::from("pw-123456"))
            .unwrap();
        cached.delete_target(&id).unwrap();
        for kind in SecretKind::ALL {
            assert_eq!(mem.get(&id, kind).unwrap(), None);
            assert_eq!(cached.get(&id, kind).unwrap(), None);
        }
    }

    #[test]
    fn usernames_are_never_redacted() {
        let mem = Arc::new(MemoryStore::new());
        let red = leaked();
        let cached = CachedSecrets::with_redactor(mem.clone(), red);
        let id = remote(7);
        cached
            .set(&id, SecretKind::Username, Secret::from("default"))
            .unwrap();
        assert_eq!(red.redact("user default"), "user default");
        mem.set(&remote(8), SecretKind::Username, &Secret::from("analyst"))
            .unwrap();
        cached.get(&remote(8), SecretKind::Username).unwrap();
        assert_eq!(red.redact("user analyst"), "user analyst");
    }

    #[test]
    fn deleting_one_target_keeps_a_shared_password_redacted() {
        let mem = Arc::new(MemoryStore::new());
        let red = leaked();
        let cached = CachedSecrets::with_redactor(mem, red);
        let (a, b) = (remote(9), remote(10));
        for id in [&a, &b] {
            cached
                .set(id, SecretKind::Password, Secret::from("shared-pass-1"))
                .unwrap();
        }
        cached.delete_target(&a).unwrap();
        assert_eq!(
            red.redact("b still uses shared-pass-1"),
            "b still uses <redacted>"
        );
        cached.delete_target(&b).unwrap();
        assert_eq!(red.redact("shared-pass-1"), "shared-pass-1");
    }

    #[tokio::test]
    async fn get_async_runs_on_the_blocking_pool() {
        let mem = Arc::new(MemoryStore::new());
        let id = remote(6);
        mem.set(&id, SecretKind::Password, &Secret::from("async-pass"))
            .unwrap();
        let cached = Arc::new(CachedSecrets::with_redactor(mem, leaked()));
        let got = cached.get_async(id, SecretKind::Password).await.unwrap();
        assert_eq!(got.unwrap().expose(), "async-pass");
    }

    #[test]
    fn secret_error_messages_name_the_failure() {
        assert!(SecretError::Denied.to_string().contains("denied"));
        assert!(
            SecretError::Unavailable("x".into())
                .to_string()
                .contains('x')
        );
    }
}
