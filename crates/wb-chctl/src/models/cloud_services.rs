//! `cloud service list --org-id O --json` (a bare array) and `cloud service get ID --org-id O
//! --json` (one object): the Cloud API's `Service`, camelCase (design/03-chctl-contract.md).
//!
//! There is no `tier`: chctl builds the Cloud API library without `deprecated-fields`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Service {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub state: CloudState,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub region: String,
    #[serde(default)]
    pub clickhouse_version: Option<String>,
    #[serde(default)]
    pub num_replicas: Option<i64>,
    #[serde(default)]
    pub min_replicas: Option<i64>,
    #[serde(default)]
    pub max_replicas: Option<i64>,
    #[serde(default)]
    pub replica_memory_gb: Option<f64>,
    #[serde(default)]
    pub min_replica_memory_gb: Option<f64>,
    #[serde(default)]
    pub max_replica_memory_gb: Option<f64>,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub idle_scaling: Option<bool>,
    #[serde(default)]
    pub idle_timeout_minutes: Option<f64>,
    #[serde(default)]
    pub is_readonly: Option<bool>,
    #[serde(default)]
    pub endpoints: Vec<ServiceEndpoint>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// `endpoints[]`: `protocol` is `https`, `nativesecure` or `mysql` today; kept as a string.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ServiceEndpoint {
    #[serde(default)]
    pub protocol: String,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// `state`; unknown values are kept verbatim (contract rule 5).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum CloudState {
    Starting,
    Stopping,
    Terminating,
    Softdeleting,
    Awaking,
    PartiallyRunning,
    Provisioning,
    Running,
    Stopped,
    Terminated,
    Softdeleted,
    Degraded,
    Failed,
    Idle,
    Other(String),
    /// `state` was missing.
    #[default]
    Missing,
}

impl CloudState {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Starting => "starting",
            Self::Stopping => "stopping",
            Self::Terminating => "terminating",
            Self::Softdeleting => "softdeleting",
            Self::Awaking => "awaking",
            Self::PartiallyRunning => "partially_running",
            Self::Provisioning => "provisioning",
            Self::Running => "running",
            Self::Stopped => "stopped",
            Self::Terminated => "terminated",
            Self::Softdeleted => "softdeleted",
            Self::Degraded => "degraded",
            Self::Failed => "failed",
            Self::Idle => "idle",
            Self::Other(s) => s,
            Self::Missing => "",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "starting" => Self::Starting,
            "stopping" => Self::Stopping,
            "terminating" => Self::Terminating,
            "softdeleting" => Self::Softdeleting,
            "awaking" => Self::Awaking,
            "partially_running" => Self::PartiallyRunning,
            "provisioning" => Self::Provisioning,
            "running" => Self::Running,
            "stopped" => Self::Stopped,
            "terminated" => Self::Terminated,
            "softdeleted" => Self::Softdeleted,
            "degraded" => Self::Degraded,
            "failed" => Self::Failed,
            "idle" => Self::Idle,
            other => Self::Other(other.to_owned()),
        }
    }
}

impl Serialize for CloudState {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for CloudState {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Self::parse(&String::deserialize(d)?))
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    fn get(variant: &str) -> Service {
        let path = crate::fake::fixtures_dir()
            .join("chctl")
            .join(format!("cloud-service-get.{variant}.json"));
        crate::decode(&std::fs::read_to_string(path).expect("read")).expect("decode")
    }

    #[test]
    fn decodes_list_fixture() {
        let list: Vec<Service> = crate::decode(include_str!(
            "../../../../fixtures/chctl/cloud-service-list.json"
        ))
        .expect("decode");
        let names: Vec<_> = list.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["analytics", "etl", "events"]);
        let a = &list[0];
        assert_eq!(a.state, CloudState::Running);
        assert_eq!(
            (a.provider.as_str(), a.region.as_str()),
            ("aws", "us-east-1")
        );
        assert_eq!(a.clickhouse_version.as_deref(), Some("25.10.1.6"));
        assert_eq!(
            (a.num_replicas, a.min_replicas, a.max_replicas),
            (Some(3), Some(3), Some(3))
        );
        assert_eq!(
            (a.min_replica_memory_gb, a.max_replica_memory_gb),
            (Some(8.0), Some(16.0))
        );
        assert_eq!(
            (a.idle_scaling, a.idle_timeout_minutes),
            (Some(true), Some(15.0))
        );
        assert_eq!(a.is_readonly, Some(false));
        assert_eq!(a.endpoints[0].protocol, "nativesecure");
        assert_eq!(a.endpoints[1].port, 8443);
        assert_eq!(a.endpoints[1].username.as_deref(), Some("default"));
        assert!(a.extra.contains_key("ipAccessList"));
        assert!(!a.extra.contains_key("tier"));
        assert_eq!(list[1].state, CloudState::Idle);
        assert_eq!(list[2].state, CloudState::Stopped);
    }

    #[test]
    fn decodes_get_fixtures() {
        for (variant, state) in [
            ("running", CloudState::Running),
            ("idle", CloudState::Idle),
            ("starting", CloudState::Starting),
            ("stopped", CloudState::Stopped),
        ] {
            assert_eq!(get(variant).state, state, "{variant}");
        }
    }

    #[test]
    fn unknown_state_and_fields_still_decode() {
        let s = get("unknown-state");
        assert_eq!(s.state, CloudState::Other("hibernating".into()));
        assert_eq!(s.extra["futureField"]["nested"], true);
        assert_eq!(s.endpoints.len(), 2);
    }

    #[test]
    fn every_known_state_round_trips() {
        for s in [
            "starting",
            "stopping",
            "terminating",
            "softdeleting",
            "awaking",
            "partially_running",
            "provisioning",
            "running",
            "stopped",
            "terminated",
            "softdeleted",
            "degraded",
            "failed",
            "idle",
        ] {
            let st = CloudState::parse(s);
            assert!(!matches!(st, CloudState::Other(_)), "{s}");
            assert_eq!(st.as_str(), s);
        }
    }
}
