//! The Cloud service lifecycle commands' own outputs (WB-019, design/03-chctl-contract.md):
//!
//! - `cloud service start|stop|wake|scale|update ID --org-id O --json` print the `Service` object
//!   as accepted ([`super::cloud_services::Service`]).
//! - `cloud service delete ID --org-id O --json` prints the API's delete payload,
//!   `{ status?, requestId? }`, decoded loosely ([`DeleteResponse`]).
//! - `cloud service reset-password ID --org-id O --json` prints `{ password? }`
//!   ([`PasswordReset`]): the generated password, shown once.
//!
//! The password decodes straight into a [`Secret`] and there is no `Serialize`, so it can't be
//! written back out or shown by `Debug`.

use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};

use crate::secret::Secret;

/// What `cloud service reset-password --json` prints.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct PasswordReset {
    /// Absent only with `--new-password-hash`, which the app never passes.
    #[serde(default, deserialize_with = "secret_opt")]
    pub password: Option<Secret>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// What `cloud service delete --json` prints: whatever the API sent, kept loosely.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteResponse {
    #[serde(default)]
    pub status: Option<i64>,
    #[serde(default)]
    pub request_id: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn secret_opt<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Secret>, D::Error> {
    Ok(Option::<String>::deserialize(d)?.map(Secret::new))
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::models::cloud_services::{CloudState, Service};

    fn fixture(name: &str) -> String {
        let p = crate::fake::fixtures_dir().join("chctl").join(name);
        std::fs::read_to_string(p).expect("read fixture")
    }

    #[test]
    fn the_reset_fixture_decodes_to_a_masked_password() {
        let r: PasswordReset =
            crate::decode(&fixture("cloud-service-reset-password.json")).expect("decode");
        let pw = r.password.as_ref().expect("password");
        assert!(!pw.expose().is_empty());
        assert!(!format!("{r:?}").contains(pw.expose()));
        let none: PasswordReset = crate::decode("{}").expect("decode");
        assert!(none.password.is_none());
    }

    #[test]
    fn the_delete_fixture_decodes_loosely() {
        let d: DeleteResponse =
            crate::decode(&fixture("cloud-service-delete.json")).expect("decode");
        assert_eq!(d.status, Some(200));
        assert!(d.request_id.is_some());
        let empty: DeleteResponse = crate::decode("{\"later\": 1}").expect("decode");
        assert_eq!(empty.status, None);
        assert!(empty.extra.contains_key("later"));
    }

    #[test]
    fn every_lifecycle_fixture_decodes_as_a_service() {
        for (name, state) in [
            ("cloud-service-start.json", CloudState::Starting),
            ("cloud-service-stop.json", CloudState::Stopping),
            ("cloud-service-stop.analytics.json", CloudState::Stopping),
            ("cloud-service-wake.json", CloudState::Awaking),
            ("cloud-service-scale.json", CloudState::Running),
            ("cloud-service-update.json", CloudState::Idle),
            ("cloud-service-get.stopping.json", CloudState::Stopping),
            ("cloud-service-get.awaking.json", CloudState::Awaking),
            ("cloud-service-get.scaled.json", CloudState::Running),
            (
                "cloud-service-get.analytics-stopping.json",
                CloudState::Stopping,
            ),
            (
                "cloud-service-get.analytics-stopped.json",
                CloudState::Stopped,
            ),
        ] {
            let s: Service =
                crate::decode(&fixture(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(s.state, state, "{name}");
            assert!(!s.id.is_empty(), "{name}");
        }
        let scaled: Service = crate::decode(&fixture("cloud-service-get.scaled.json")).unwrap();
        assert_eq!(scaled.min_replica_memory_gb, Some(32.0));
        assert_eq!(scaled.max_replica_memory_gb, Some(32.0));
        let updated: Service = crate::decode(&fixture("cloud-service-update.json")).unwrap();
        assert!(
            updated
                .ip_access_list
                .iter()
                .any(|e| e.source == "198.51.100.0/24")
        );
    }
}
