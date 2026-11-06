//! `cloud service create … --json` (`{ password?, service? }`, the Cloud API's
//! `ServicePostResponse`) and `cloud service profile list --region R --org-id O --json` (a bare
//! array of `{ profile?, cpuCores?, memoryGi? }`), design/03-chctl-contract.md.
//!
//! The one-time password decodes straight into a [`Secret`]: it is never a plain `String` field,
//! so `Debug` and logs show `•••`. There is no `Serialize`, so it can't be written back out.

use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};

use super::cloud_services::Service;
use crate::secret::Secret;

/// What `cloud service create --json` prints.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct ServiceCreated {
    /// Shown once; absent when the API left it out (chctl then says to reset it).
    #[serde(default, deserialize_with = "secret_opt")]
    pub password: Option<Secret>,
    #[serde(default)]
    pub service: Option<Service>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// One instance profile (enterprise and BYOC organizations only).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceProfile {
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub cpu_cores: Option<f64>,
    #[serde(default)]
    pub memory_gi: Option<f64>,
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
    use crate::models::cloud_services::CloudState;

    fn fixture(name: &str) -> String {
        let p = crate::fake::fixtures_dir().join("chctl").join(name);
        std::fs::read_to_string(p).expect("read fixture")
    }

    #[test]
    fn decodes_the_create_fixture_with_a_masked_password() {
        let c: ServiceCreated =
            crate::decode(&fixture("cloud-service-create.provisioning.json")).expect("decode");
        let pw = c.password.as_ref().expect("password");
        assert!(!pw.expose().is_empty());
        assert!(
            !format!("{c:?}").contains(pw.expose()),
            "Debug shows the password"
        );
        let svc = c.service.expect("service");
        assert_eq!(svc.name, "analytics-staging");
        assert_eq!(svc.state, CloudState::Provisioning);
        assert_eq!(
            (svc.provider.as_str(), svc.region.as_str()),
            ("aws", "eu-west-1")
        );
        assert_eq!(svc.num_replicas, Some(2));
        assert_eq!(svc.idle_timeout_minutes, Some(15.0));
        assert_eq!(svc.ip_access_list[0].source, "203.0.113.0/24");
        let https = svc.endpoints.iter().find(|e| e.protocol == "https");
        assert_eq!(https.and_then(|e| e.username.as_deref()), Some("default"));
    }

    #[test]
    fn a_create_without_password_or_service_still_decodes() {
        let c: ServiceCreated = crate::decode("{}").expect("decode");
        assert!(c.password.is_none() && c.service.is_none());
        let c: ServiceCreated = crate::decode(r#"{"password": null, "x": 1}"#).expect("decode");
        assert!(c.password.is_none());
        assert_eq!(c.extra["x"], 1);
    }

    #[test]
    fn decodes_the_profile_fixtures() {
        let p: Vec<ServiceProfile> =
            crate::decode(&fixture("cloud-service-profile-list.json")).expect("decode");
        let names: Vec<_> = p.iter().filter_map(|p| p.profile.as_deref()).collect();
        assert_eq!(names, ["v1-default", "v1-highmem-xs"]);
        assert_eq!((p[0].cpu_cores, p[0].memory_gi), (Some(4.0), Some(16.0)));
        let empty: Vec<ServiceProfile> =
            crate::decode(&fixture("cloud-service-profile-list.empty.json")).expect("decode");
        assert!(empty.is_empty());
    }
}
