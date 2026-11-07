//! ClickHouse Cloud organization activity (WB-046's timeline), from chctl 0.5.0's `Activity`
//! (`clickhouse-cloud-api`'s `models/activity.rs`, camelCase):
//!
//! - `cloud activity list --org-id O --from-date D --to-date D --json`: a bare JSON array, oldest
//!   first. Dates are whole UTC days and `--to-date` is **exclusive** (from = to returns nothing;
//!   checked read-only on 2026-11-07), so the app asks up to tomorrow (UTC) and filters on
//!   `createdAt` itself. Needs `control-plane:organization:view-activities`.
//! - `cloud activity get ID --org-id O --json`: one `Activity` (the inspector's "Refresh record").
//!
//! `type`, `actorType` and `keyUpdateType` are open vocabularies: unknown values decode and are
//! shown verbatim. Every field is optional (a system entry has no IP or user agent).

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

/// One activity entry.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Activity {
    #[serde(default)]
    pub id: Option<String>,
    /// `service_start`, `user_login`, `key_create`, … (kept as the string the API sent).
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
    /// RFC 3339 (`2026-11-05T03:18:12Z`).
    #[serde(default, rename = "createdAt")]
    pub created_at: Option<String>,
    #[serde(default, rename = "actorType")]
    pub actor_type: Option<ActorType>,
    /// A user or key id; `system` for Cloud's own entries.
    #[serde(default, rename = "actorId")]
    pub actor_id: Option<String>,
    /// A user's email or name, a key's name, `internal/system`.
    #[serde(default, rename = "actorDetails")]
    pub actor_details: Option<String>,
    #[serde(default, rename = "actorIpAddress")]
    pub actor_ip_address: Option<String>,
    #[serde(default, rename = "userAgent")]
    pub user_agent: Option<String>,
    #[serde(default, rename = "serviceId")]
    pub service_id: Option<String>,
    #[serde(default, rename = "organizationId")]
    pub organization_id: Option<String>,
    #[serde(default, rename = "targetResourceIds")]
    pub target_resource_ids: Option<Vec<String>>,
    #[serde(default, rename = "keyUpdateType")]
    pub key_update_type: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Who acted: `user`, `support`, `system`, `api`, or a value this build doesn't know.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActorType {
    User,
    Support,
    System,
    Api,
    Unknown(String),
}

impl ActorType {
    pub fn as_str(&self) -> &str {
        match self {
            ActorType::User => "user",
            ActorType::Support => "support",
            ActorType::System => "system",
            ActorType::Api => "api",
            ActorType::Unknown(s) => s,
        }
    }

    pub fn parse(s: &str) -> ActorType {
        match s {
            "user" => ActorType::User,
            "support" => ActorType::Support,
            "system" => ActorType::System,
            "api" => ActorType::Api,
            other => ActorType::Unknown(other.to_owned()),
        }
    }
}

impl Serialize for ActorType {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ActorType {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(ActorType::parse(&String::deserialize(d)?))
    }
}

impl Activity {
    pub fn kind(&self) -> &str {
        self.kind.as_deref().unwrap_or("")
    }
}

/// `cloud activity list --json`.
pub type ActivityList = Vec<Activity>;

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design
mod tests {
    use super::*;

    #[test]
    fn decodes_the_list_fixture() {
        let l: ActivityList = crate::decode(include_str!(
            "../../../../fixtures/chctl/cloud-activity-list.json"
        ))
        .unwrap();
        assert!(l.len() >= 6);
        let types: Vec<&ActorType> = l.iter().filter_map(|a| a.actor_type.as_ref()).collect();
        for want in [
            ActorType::User,
            ActorType::Api,
            ActorType::System,
            ActorType::Support,
        ] {
            assert!(types.contains(&&want), "no {want:?} entry");
        }
        let agent = l
            .iter()
            .find(|a| {
                a.user_agent
                    .as_deref()
                    .is_some_and(|u| u.contains("(agent=claude-code)"))
            })
            .expect("an entry from chctl under an agent");
        assert_eq!(agent.actor_type, Some(ActorType::Api));
        assert!(agent.created_at.as_deref().unwrap().ends_with('Z'));
        // The fixture's unknown type is kept verbatim.
        assert!(l.iter().any(|a| a.kind() == "service_teleport"));
    }

    #[test]
    fn unknown_values_and_missing_fields_decode() {
        let l: ActivityList = crate::decode(
            r#"[{"id":"a","type":"brand_new_thing","actorType":"robot","createdAt":"2026-11-06T12:00:00.5Z","future":1},{}]"#,
        )
        .unwrap();
        assert_eq!(l[0].kind(), "brand_new_thing");
        assert_eq!(l[0].actor_type, Some(ActorType::Unknown("robot".into())));
        assert_eq!(l[0].extra.get("future"), Some(&Value::from(1)));
        assert_eq!(l[1], Activity::default());
        assert_eq!(l[1].kind(), "");
        // Round trip keeps the wire names.
        let back = serde_json::to_value(&l[0]).unwrap();
        assert_eq!(back["actorType"], "robot");
        assert_eq!(back["type"], "brand_new_thing");
    }
}
