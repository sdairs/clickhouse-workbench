//! `cloud org list --json`: a bare array of organizations.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Org {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn decodes_fixture() {
        let orgs: Vec<Org> = crate::decode(include_str!(
            "../../../../fixtures/chctl/cloud-org-list.json"
        ))
        .expect("decode");
        assert_eq!(orgs.len(), 1);
        assert_eq!(orgs[0].id, "00000000-0000-4000-8000-000000000001");
        assert_eq!(orgs[0].name, "Acme Example");
        assert!(orgs[0].extra.contains_key("createdAt"));
    }
}
