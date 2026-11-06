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
    // WB-017: the Service page's Overview.
    /// `vertical` or `horizontal` today; kept as a string.
    #[serde(default)]
    pub autoscaling_mode: Option<String>,
    #[serde(default)]
    pub current_scaling: Option<CurrentScaling>,
    /// Shown only as "Scaling schedule set"; kept raw.
    #[serde(default)]
    pub scaling_schedule: Option<Value>,
    #[serde(default)]
    pub ip_access_list: Vec<IpAccessEntry>,
    #[serde(default)]
    pub private_endpoint_ids: Vec<String>,
    #[serde(default)]
    pub data_warehouse_id: Option<String>,
    #[serde(default)]
    pub is_primary: Option<bool>,
    #[serde(default)]
    pub release_channel: Option<String>,
    /// RFC 3339, as the API sends it.
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub byoc_id: Option<String>,
    #[serde(default)]
    pub has_transparent_data_encryption: Option<bool>,
    #[serde(default)]
    pub compliance_type: Option<String>,
    #[serde(default)]
    pub tags: Vec<Tag>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// `ipAccessList[]`: a CIDR (`0.0.0.0/0` is open to all) and what it is for.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct IpAccessEntry {
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// `currentScaling`: what the service runs at now, when it differs from its settings.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CurrentScaling {
    #[serde(default)]
    pub effective_autoscaling_mode: Option<String>,
    #[serde(default)]
    pub effective_min_replicas: Option<i64>,
    #[serde(default)]
    pub effective_max_replicas: Option<i64>,
    #[serde(default)]
    pub effective_min_replica_memory_gb: Option<f64>,
    #[serde(default)]
    pub effective_max_replica_memory_gb: Option<f64>,
    #[serde(default)]
    pub effective_idle_scaling: Option<bool>,
    #[serde(default)]
    pub effective_idle_timeout_minutes: Option<f64>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// `tags[]`: a Cloud resource tag. A tag with no `value` has an empty one.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Tag {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub value: String,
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
        assert_eq!(a.ip_access_list[0].source, "0.0.0.0/0");
        assert!(!a.extra.contains_key("ipAccessList"));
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
    fn running_get_decodes_the_overview_fields() {
        let s = get("running");
        assert_eq!(s.ip_access_list.len(), 1);
        assert_eq!(s.ip_access_list[0].source, "0.0.0.0/0");
        assert_eq!(s.ip_access_list[0].description.as_deref(), Some("Anywhere"));
        assert_eq!(s.created_at.as_deref(), Some("2026-01-01T00:00:00Z"));
        assert_eq!(
            (s.is_primary, s.release_channel.as_deref()),
            (Some(true), Some("default"))
        );
        assert_eq!(
            s.data_warehouse_id.as_deref(),
            Some("00000000-0000-4000-8000-000000000004")
        );
        assert!(s.private_endpoint_ids.is_empty() && s.tags.is_empty());
        for k in [
            "ipAccessList",
            "createdAt",
            "isPrimary",
            "tags",
            "dataWarehouseId",
        ] {
            assert!(!s.extra.contains_key(k), "{k} is declared");
        }
    }

    #[test]
    fn prod_eu_get_decodes_every_added_field() {
        let s = get("prod-eu");
        assert_eq!(s.autoscaling_mode.as_deref(), Some("vertical"));
        let cs = s.current_scaling.as_ref().expect("currentScaling");
        assert_eq!(
            (
                cs.effective_min_replicas,
                cs.effective_max_replica_memory_gb
            ),
            (Some(3), Some(32.0))
        );
        assert!(s.scaling_schedule.is_some());
        assert_eq!(s.private_endpoint_ids.len(), 2);
        assert_eq!(s.byoc_id, None);
        assert_eq!(s.has_transparent_data_encryption, Some(true));
        assert_eq!(s.compliance_type.as_deref(), Some("hipaa"));
        let tags: Vec<_> = s
            .tags
            .iter()
            .map(|t| (t.key.as_str(), t.value.as_str()))
            .collect();
        assert_eq!(tags, [("env", "prod"), ("team", "data")]);
        let protos: Vec<_> = s.endpoints.iter().map(|e| e.protocol.as_str()).collect();
        assert_eq!(protos, ["https", "nativesecure", "mysql"]);
    }

    #[test]
    fn mixed_list_decodes_with_an_unknown_state_and_a_secondary() {
        let list: Vec<Service> = crate::decode(include_str!(
            "../../../../fixtures/chctl/cloud-service-list.mixed.json"
        ))
        .expect("decode");
        let states: Vec<_> = list.iter().map(|s| s.state.as_str()).collect();
        assert_eq!(
            states,
            [
                "running",
                "running",
                "idle",
                "stopped",
                "provisioning",
                "hibernating"
            ]
        );
        assert_eq!(list[5].state, CloudState::Other("hibernating".into()));
        let reader = &list[1];
        assert_eq!(
            (reader.is_primary, reader.is_readonly),
            (Some(false), Some(true))
        );
        assert_eq!(reader.data_warehouse_id, list[0].data_warehouse_id);
        let empty: Vec<Service> = crate::decode(include_str!(
            "../../../../fixtures/chctl/cloud-service-list.empty.json"
        ))
        .expect("decode");
        assert!(empty.is_empty());
    }

    #[test]
    fn awaking_get_decodes() {
        assert_eq!(get("awaking").state, CloudState::Awaking);
        assert_eq!(get("staging-idle").state, CloudState::Idle);
        assert_eq!(get("staging-running").state, CloudState::Running);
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
