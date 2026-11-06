//! The Query API endpoints that point at a Cloud service (WB-037's Connections tab), from chctl
//! 0.5.0's own types (`ServiceQueryAPIEndpoint`, `QueryApiEndpointListResponse`):
//!
//! - `cloud service query-endpoint get <SERVICE_ID> --org-id <ORG> --json`: one object, the
//!   service's Query API endpoint config: `id`, `roles`, `openApiKeys`, `allowedOrigins` (a
//!   string in the Cloud API, read as a list too).
//! - `cloud query-api-endpoint list <SERVICE_ID> --org-id <ORG> --json`: `{items[], pagination}`
//!   (a bare array is accepted too); each saved endpoint has `id`, `name`, `database`, `roles`,
//!   `allowedOrigins`, `url`, `ownerType`. The endpoint's SQL is not read.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// `cloud service query-endpoint get --json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceQueryEndpoint {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub roles: Vec<String>,
    #[serde(default)]
    pub open_api_keys: Vec<String>,
    /// A comma-separated string in the Cloud API; see [`ServiceQueryEndpoint::origins`].
    #[serde(default)]
    pub allowed_origins: Option<Value>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl ServiceQueryEndpoint {
    /// The allowed origins, from either a comma-separated string or a list.
    pub fn origins(&self) -> Vec<String> {
        origins(self.allowed_origins.as_ref())
    }
}

/// One saved endpoint of `cloud query-api-endpoint list --json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryApiEndpoint {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub database: Option<String>,
    #[serde(default)]
    pub roles: Vec<String>,
    #[serde(default)]
    pub allowed_origins: Option<Value>,
    #[serde(default)]
    pub url: Option<String>,
    /// `user` or `queryApiEndpoint`, kept as a string.
    #[serde(default)]
    pub owner_type: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl QueryApiEndpoint {
    pub fn origins(&self) -> Vec<String> {
        origins(self.allowed_origins.as_ref())
    }
}

/// `cloud query-api-endpoint list --json`: chctl's page, or a bare array.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum QueryApiEndpointList {
    Page {
        #[serde(default)]
        items: Vec<QueryApiEndpoint>,
        #[serde(default)]
        pagination: Option<Value>,
    },
    Bare(Vec<QueryApiEndpoint>),
}

impl QueryApiEndpointList {
    pub fn endpoints(&self) -> &[QueryApiEndpoint] {
        match self {
            QueryApiEndpointList::Page { items, .. } => items,
            QueryApiEndpointList::Bare(v) => v,
        }
    }

    /// The page holds fewer endpoints than the service has (`pagination.nextCursor`).
    pub fn has_more(&self) -> bool {
        matches!(self, QueryApiEndpointList::Page { pagination: Some(p), .. }
            if p.get("nextCursor").is_some_and(|c| !c.is_null()))
    }
}

fn origins(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::String(s)) => s
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect(),
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn decodes_service_endpoint_fixture() {
        let e: ServiceQueryEndpoint = crate::decode(include_str!(
            "../../../../fixtures/chctl/cloud-service-query-endpoint-get.json"
        ))
        .expect("decode");
        assert_eq!(
            e.id.as_deref(),
            Some("00000000-0000-4000-8000-0000000000e1")
        );
        assert_eq!(e.roles, vec!["sql_console_read_only"]);
        assert_eq!(e.open_api_keys.len(), 1);
        assert_eq!(e.origins(), vec!["https://dash.example.invalid"]);
    }

    #[test]
    fn decodes_endpoint_list_fixture_and_bare_arrays() {
        let l: QueryApiEndpointList = crate::decode(include_str!(
            "../../../../fixtures/chctl/cloud-query-api-endpoint-list.json"
        ))
        .expect("decode");
        let e = l.endpoints();
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].name, "daily totals");
        assert_eq!(e[0].database.as_deref(), Some("default"));
        assert_eq!(e[0].origins(), vec!["https://dash.example.invalid"]);
        assert_eq!(e[1].owner_type.as_deref(), Some("queryApiEndpoint"));
        assert_eq!(e[1].roles, vec!["reader", "analyst"]);
        assert!(!l.has_more());
        let bare: QueryApiEndpointList =
            crate::decode(r#"[{"name": "x", "allowedOrigins": "a, b"}]"#).expect("bare");
        assert_eq!(bare.endpoints()[0].origins(), vec!["a", "b"]);
    }
}
