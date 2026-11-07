//! A Cloud service's configured ClickHouse settings (WB-039's Settings tab), from chctl 0.5.0's
//! `ServiceClickhouseSettingsList`:
//!
//! - `cloud service settings list <SERVICE_ID> --org-id <ORG> --json`: `{settings?[]{name?,
//!   value?}}`. Values are strings or integers in the published contract (decimals such as
//!   `mark_cache_ram_ratio` are strings); anything else is kept as JSON. Read-only
//!   (`control-plane:service:view`).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// `cloud service settings list --json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ServiceSettingsList {
    /// Absent when the API returned none.
    #[serde(default)]
    pub settings: Option<Vec<ServiceSetting>>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// One configured setting.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ServiceSetting {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub value: Option<Value>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl ServiceSetting {
    /// The value as text: a string as is, a number or anything else as its JSON.
    pub fn value_text(&self) -> String {
        match &self.value {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) => s.clone(),
            Some(v) => v.to_string(),
        }
    }
}

impl ServiceSettingsList {
    /// `(name, value)` for every named setting, in the order chctl printed them.
    pub fn pairs(&self) -> Vec<(String, String)> {
        self.settings
            .iter()
            .flatten()
            .filter_map(|s| Some((s.name.clone()?, s.value_text())))
            .collect()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design
mod tests {
    use super::*;

    #[test]
    fn decodes_settings_list_fixture() {
        let l: ServiceSettingsList = crate::decode(include_str!(
            "../../../../fixtures/chctl/cloud-service-settings-list.json"
        ))
        .unwrap();
        let p = l.pairs();
        assert_eq!(p.len(), 4);
        assert_eq!(p[0], ("async_insert".to_owned(), "1".to_owned()));
        // Integers keep their type in the model and read as plain digits.
        assert_eq!(
            l.settings.as_ref().unwrap()[2].value,
            Some(Value::from(17_179_869_184_u64))
        );
        assert_eq!(p[2].1, "17179869184");
        assert_eq!(p[3].1, "0.25");
        let empty: ServiceSettingsList = crate::decode("{}").unwrap();
        assert!(empty.pairs().is_empty());
        let odd: ServiceSettingsList =
            crate::decode(r#"{"settings":[{"value":1},{"name":"x","value":null}],"next":1}"#)
                .unwrap();
        assert_eq!(odd.pairs(), vec![("x".to_owned(), String::new())]);
        assert!(odd.extra.contains_key("next"));
    }
}
