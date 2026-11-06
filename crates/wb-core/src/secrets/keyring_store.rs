//! [`KeyringStore`]: the OS keychain through the keyring ecosystem (`keyring-core` plus the
//! platform store; macOS uses the login keychain via `apple-native-keyring-store`).
//!
//! The platform store is built on first use, never at construction, so building a `KeyringStore`
//! touches nothing. Tests pass `keyring_core::mock::Store` to [`KeyringStore::with_backend`] and
//! never reach the real keychain.

use std::sync::{Arc, OnceLock};

use keyring_core::{CredentialStore, Entry, Error};

use super::{Backend, SERVICE, Secret, SecretError, SecretKind, SecretStore, account};
use crate::TargetId;

pub struct KeyringStore {
    service: String,
    backend: OnceLock<Result<Arc<CredentialStore>, SecretError>>,
}

impl Default for KeyringStore {
    fn default() -> Self {
        Self::new()
    }
}

impl KeyringStore {
    /// The platform keychain under [`SERVICE`].
    pub fn new() -> Self {
        Self::with_service(SERVICE)
    }

    /// The platform keychain under another service name (the ignored round-trip test).
    pub fn with_service(service: &str) -> Self {
        Self {
            service: service.to_owned(),
            backend: OnceLock::new(),
        }
    }

    /// A given credential store, e.g. `keyring_core::mock::Store` in tests.
    pub fn with_backend(service: &str, backend: Arc<CredentialStore>) -> Self {
        let cell = OnceLock::new();
        let _ = cell.set(Ok(backend));
        Self {
            service: service.to_owned(),
            backend: cell,
        }
    }

    pub fn service(&self) -> &str {
        &self.service
    }

    fn entry(&self, id: &TargetId, kind: SecretKind) -> Result<Entry, SecretError> {
        let backend = self
            .backend
            .get_or_init(platform::store)
            .as_ref()
            .map_err(Clone::clone)?;
        backend
            .build(&self.service, &account(id, kind), None)
            .map_err(map_err)
    }
}

impl SecretStore for KeyringStore {
    fn get(&self, id: &TargetId, kind: SecretKind) -> Result<Option<Secret>, SecretError> {
        match self.entry(id, kind)?.get_password() {
            Ok(v) => Ok(Some(Secret::new(v))),
            Err(Error::NoEntry) => Ok(None),
            Err(e) => Err(map_err(e)),
        }
    }

    fn set(&self, id: &TargetId, kind: SecretKind, value: &Secret) -> Result<(), SecretError> {
        self.entry(id, kind)?
            .set_password(value.expose())
            .map_err(map_err)
    }

    fn delete(&self, id: &TargetId, kind: SecretKind) -> Result<(), SecretError> {
        match self.entry(id, kind)?.delete_credential() {
            Ok(()) | Err(Error::NoEntry) => Ok(()),
            Err(e) => Err(map_err(e)),
        }
    }

    fn backend(&self) -> Backend {
        Backend::Keychain
    }
}

/// Maps a keyring error. Variants that carry stored bytes (`BadEncoding`, `BadDataFormat`) or
/// entries (`Ambiguous`) are described without them, so no secret reaches a message.
fn map_err(e: Error) -> SecretError {
    match e {
        Error::NoStorageAccess(_) => SecretError::Denied,
        Error::NoDefaultStore => SecretError::Unavailable("no credential store".into()),
        Error::NotSupportedByStore(m) => SecretError::Unavailable(m),
        Error::PlatformFailure(p) => SecretError::Other(p.to_string()),
        Error::BadEncoding(_) => SecretError::Other("the stored value is not UTF-8".into()),
        Error::BadDataFormat(_, _) => SecretError::Other("the stored value is malformed".into()),
        Error::BadStoreFormat(m) => SecretError::Other(format!("bad store format: {m}")),
        Error::TooLong(attr, limit) => SecretError::Other(format!("{attr} is longer than {limit}")),
        Error::Invalid(param, why) => SecretError::Other(format!("invalid {param}: {why}")),
        Error::Ambiguous(_) => SecretError::Other("more than one entry matches".into()),
        Error::NoEntry => SecretError::Other("no entry".into()),
        // `Error` is non-exhaustive; a new variant may carry stored bytes, so don't print it.
        _ => SecretError::Other("unrecognised keyring error".into()),
    }
}

/// The one place that knows which credential store each platform has (D-09).
mod platform {
    use super::*;

    #[cfg(target_os = "macos")]
    pub fn store() -> Result<Arc<CredentialStore>, SecretError> {
        let store: Arc<CredentialStore> =
            apple_native_keyring_store::keychain::Store::new().map_err(map_err)?;
        Ok(store)
    }

    #[cfg(not(target_os = "macos"))]
    pub fn store() -> Result<Arc<CredentialStore>, SecretError> {
        Err(SecretError::Unavailable(
            "no keychain support on this platform yet".into(),
        ))
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use keyring_core::api::CredentialStoreApi;
    use keyring_core::mock;
    use uuid::Uuid;

    const TEST_SERVICE: &str = "com.clickhouse.workbench.test";

    fn id(n: u128) -> TargetId {
        TargetId::Remote {
            id: Uuid::from_u128(n),
        }
    }

    fn mocked() -> (KeyringStore, Arc<mock::Store>) {
        let backend = mock::Store::new().unwrap();
        (
            KeyringStore::with_backend(SERVICE, backend.clone()),
            backend,
        )
    }

    #[test]
    fn round_trip_on_the_mock_store() {
        let (store, _) = mocked();
        let t = id(1);
        assert_eq!(store.get(&t, SecretKind::Password), Ok(None));
        store
            .set(&t, SecretKind::Password, &Secret::from("mock-pass"))
            .unwrap();
        assert_eq!(
            store
                .get(&t, SecretKind::Password)
                .unwrap()
                .unwrap()
                .expose(),
            "mock-pass"
        );
        assert_eq!(store.get(&t, SecretKind::Username), Ok(None));
        store.delete(&t, SecretKind::Password).unwrap();
        assert_eq!(store.get(&t, SecretKind::Password), Ok(None));
        // Deleting a missing entry is fine.
        store.delete(&t, SecretKind::Password).unwrap();
        assert_eq!(store.backend(), Backend::Keychain);
    }

    #[test]
    fn entries_use_the_service_and_account() {
        let (store, backend) = mocked();
        let t = id(2);
        store
            .set(&t, SecretKind::Password, &Secret::from("acct-pass"))
            .unwrap();
        let entry = backend
            .build(SERVICE, &account(&t, SecretKind::Password), None)
            .unwrap();
        assert_eq!(entry.get_password().unwrap(), "acct-pass");
    }

    fn fail_next(backend: &mock::Store, t: &TargetId, err: Error) {
        let entry = backend
            .build(SERVICE, &account(t, SecretKind::Password), None)
            .unwrap();
        let cred: &mock::Cred = entry.as_any().downcast_ref().unwrap();
        cred.set_error(err);
    }

    #[test]
    fn keyring_errors_map_without_leaking_values() {
        let (store, backend) = mocked();
        let t = id(3);
        fail_next(&backend, &t, Error::NoStorageAccess("locked".into()));
        assert_eq!(
            store.get(&t, SecretKind::Password),
            Err(SecretError::Denied)
        );

        fail_next(
            &backend,
            &t,
            Error::BadEncoding(b"wb-sentinel-secret".to_vec()),
        );
        let e = store.get(&t, SecretKind::Password).unwrap_err();
        assert!(
            !format!("{e} {e:?}").contains("wb-sentinel-secret"),
            "{e:?}"
        );

        fail_next(&backend, &t, Error::PlatformFailure("disk".into()));
        assert!(matches!(
            store.set(&t, SecretKind::Password, &Secret::from("x")),
            Err(SecretError::Other(_))
        ));

        fail_next(&backend, &t, Error::NotSupportedByStore("nope".into()));
        assert!(matches!(
            store.delete(&t, SecretKind::Password),
            Err(SecretError::Unavailable(_))
        ));
        // The error is cleared after one call.
        assert_eq!(store.get(&t, SecretKind::Password), Ok(None));
    }

    #[test]
    fn construction_touches_no_keychain() {
        let store = KeyringStore::new();
        assert_eq!(store.service(), SERVICE);
        assert!(store.backend.get().is_none());
    }

    /// Run by a person on macOS (not in automated runs, which never touch the login keychain):
    /// `cargo test -p wb-core keychain_round_trip -- --ignored`. macOS may show a prompt.
    #[test]
    #[ignore = "touches the real login keychain; run by a person on macOS"]
    fn keychain_round_trip() {
        let store = KeyringStore::with_service(TEST_SERVICE);
        let t = id(0xC0FFEE);
        store
            .set(&t, SecretKind::Password, &Secret::from("wb-keychain-test"))
            .unwrap();
        assert_eq!(
            store
                .get(&t, SecretKind::Password)
                .unwrap()
                .unwrap()
                .expose(),
            "wb-keychain-test"
        );
        store.delete(&t, SecretKind::Password).unwrap();
        assert_eq!(store.get(&t, SecretKind::Password), Ok(None));
    }
}
