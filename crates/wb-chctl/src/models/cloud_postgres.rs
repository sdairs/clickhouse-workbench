//! `cloud postgres list --org-id O --json` (a bare array of the Cloud API's
//! `PostgresServiceListItem`), `cloud postgres get|create|restart|delete ID --org-id O --json`
//! (one `PostgresService`) and `cloud postgres reset-password ID --generate --org-id O --json`
//! (`{ password }`), design/03-chctl-contract.md (WB-020).
//!
//! - `state` stays a string: WB-020's table maps it, and unknown values are shown verbatim
//!   (contract rule 5). `postgresVersion` is a string enum (`"18"`, `"17"`); a number is
//!   accepted too.
//! - `isPrimary: false` is a read replica. The API reports no link from a replica to its primary.
//! - `password` and `connectionString` (create only; the connection string embeds the password)
//!   decode straight into [`Secret`]s, so `Debug` and logs show `•••`. There is no `Serialize`.

use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};

use super::cloud_services::Tag;
use crate::secret::Secret;

/// One entry of `cloud postgres list`.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostgresListItem {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// `creating`, `restarting`, `running`, `replaying_wal`, `restoring_backup`,
    /// `finalizing_restore`, `unavailable`, `stopped`, `deleting`, or something newer; empty when
    /// missing.
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub region: String,
    #[serde(default)]
    pub size: Option<String>,
    #[serde(default, deserialize_with = "string_or_number")]
    pub postgres_version: Option<String>,
    /// `none`, `async` or `sync`.
    #[serde(default)]
    pub ha_type: Option<String>,
    #[serde(default)]
    pub is_primary: Option<bool>,
    #[serde(default, deserialize_with = "null_vec")]
    pub tags: Vec<Tag>,
    /// RFC 3339, as the API sends it.
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// `cloud postgres get` (and the objects `create`, `restart` and `delete` print).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostgresService {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub region: String,
    #[serde(default)]
    pub hostname: Option<String>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default, deserialize_with = "string_or_number")]
    pub postgres_version: Option<String>,
    #[serde(default)]
    pub size: Option<String>,
    /// GB.
    #[serde(default)]
    pub storage_size: Option<i64>,
    #[serde(default)]
    pub ha_type: Option<String>,
    #[serde(default)]
    pub is_primary: Option<bool>,
    /// IPv4 rules only (the API leaves IPv6 out).
    #[serde(default, deserialize_with = "null_vec")]
    pub ip_access_list: Vec<PostgresIpRule>,
    #[serde(default)]
    pub earliest_restore_time: Option<String>,
    #[serde(default, deserialize_with = "null_vec")]
    pub tags: Vec<Tag>,
    #[serde(default)]
    pub created_at: Option<String>,
    /// Only from `create`: shown once.
    #[serde(default, deserialize_with = "secret_opt")]
    pub password: Option<Secret>,
    /// Only from `create`; embeds the password, so it is a secret too.
    #[serde(default, deserialize_with = "secret_opt")]
    pub connection_string: Option<Secret>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// `ipAccessList[]`: an IPv4 address or CIDR, the ports (`5432`, `6432` or `5432..6432`) and
/// what it is for.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostgresIpRule {
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub port_range: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// `cloud postgres reset-password … --generate --json`: the new password, shown once.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct PostgresPassword {
    #[serde(default, deserialize_with = "secret_opt")]
    pub password: Option<Secret>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn secret_opt<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Secret>, D::Error> {
    Ok(Option::<String>::deserialize(d)?.map(Secret::new))
}

fn null_vec<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Vec<T>, D::Error> {
    Ok(Option::<Vec<T>>::deserialize(d)?.unwrap_or_default())
}

fn string_or_number<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(match Option::<Value>::deserialize(d)? {
        Some(Value::String(s)) => Some(s),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    })
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        let p = crate::fake::fixtures_dir().join("chctl").join(name);
        std::fs::read_to_string(p).expect("read fixture")
    }

    #[test]
    fn decodes_the_mixed_list() {
        let l: Vec<PostgresListItem> =
            crate::decode(&fixture("cloud-postgres-list.mixed.json")).expect("decode");
        let rows: Vec<_> = l
            .iter()
            .map(|p| (p.name.as_str(), p.state.as_str(), p.is_primary))
            .collect();
        assert_eq!(
            rows,
            [
                ("pg-prod", "running", Some(true)),
                ("pg-prod-replica", "running", Some(false)),
                ("pg-new", "creating", Some(true)),
                ("pg-odd", "hibernating", Some(true)),
            ]
        );
        assert_eq!(l[0].postgres_version.as_deref(), Some("17"));
        assert_eq!(l[0].size.as_deref(), Some("c6gd.xlarge"));
        assert_eq!(l[0].ha_type.as_deref(), Some("async"));
        assert_eq!(
            (l[0].tags[0].key.as_str(), l[0].tags[0].value.as_str()),
            ("env", "prod")
        );
        assert_eq!(l[0].provider, "aws");
    }

    #[test]
    fn decodes_the_running_get() {
        let s: PostgresService =
            crate::decode(&fixture("cloud-postgres-get.running.json")).expect("decode");
        assert_eq!(s.name, "pg-prod");
        assert_eq!(s.state, "running");
        assert_eq!(
            s.hostname.as_deref(),
            Some("pg-prod.us-east-1.aws.example.invalid")
        );
        assert_eq!(s.username.as_deref(), Some("postgres"));
        assert_eq!(s.storage_size, Some(100));
        assert_eq!(s.ip_access_list.len(), 2);
        assert_eq!(s.ip_access_list[0].port_range.as_deref(), Some("5432"));
        assert_eq!(s.ip_access_list[1].source, "198.51.100.7/32");
        assert!(s.earliest_restore_time.is_some());
        assert!(s.password.is_none() && s.connection_string.is_none());
    }

    #[test]
    fn the_create_answer_keeps_its_secrets_masked() {
        let s: PostgresService =
            crate::decode(&fixture("cloud-postgres-create.json")).expect("decode");
        assert_eq!(s.state, "creating");
        let pw = s.password.as_ref().expect("password");
        let cs = s.connection_string.as_ref().expect("connection string");
        assert!(cs.expose().starts_with("postgresql://"));
        let dbg = format!("{s:?}");
        assert!(
            !dbg.contains(pw.expose()) && !dbg.contains("postgresql://"),
            "{dbg}"
        );
        let r: PostgresPassword =
            crate::decode(&fixture("cloud-postgres-reset-password.json")).expect("decode");
        assert!(r.password.is_some_and(|p| !p.expose().is_empty()));
    }

    #[test]
    fn missing_and_odd_fields_still_decode() {
        let s: PostgresService =
            crate::decode(r#"{"id":"x","postgresVersion":17,"tags":null,"ipAccessList":null}"#)
                .expect("decode");
        assert_eq!(s.postgres_version.as_deref(), Some("17"));
        assert!(s.tags.is_empty() && s.ip_access_list.is_empty() && s.state.is_empty());
        let l: Vec<PostgresListItem> = crate::decode(r#"[{"id":"y","x":1}]"#).expect("decode");
        assert_eq!(l[0].extra["x"], 1);
        for f in [
            "cloud-postgres-get.creating.json",
            "cloud-postgres-get.restarting.json",
        ] {
            let _: PostgresService = crate::decode(&fixture(f)).expect(f);
        }
    }
}
