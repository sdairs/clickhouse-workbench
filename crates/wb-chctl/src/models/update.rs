//! `clickhousectl update [--check] --json`: `{current_version, latest_version, action}`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UpdateReport {
    pub current_version: String,
    #[serde(default)]
    pub latest_version: Option<String>,
    pub action: UpdateAction,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// `action`; unknown values are kept verbatim (contract rule 5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateAction {
    UpToDate,
    UpdateAvailable,
    Updated,
    Unknown(String),
}

impl UpdateAction {
    pub fn as_str(&self) -> &str {
        match self {
            Self::UpToDate => "up_to_date",
            Self::UpdateAvailable => "update_available",
            Self::Updated => "updated",
            Self::Unknown(s) => s,
        }
    }
}

impl Serialize for UpdateAction {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for UpdateAction {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Ok(match s.as_str() {
            "up_to_date" => Self::UpToDate,
            "update_available" => Self::UpdateAvailable,
            "updated" => Self::Updated,
            _ => Self::Unknown(s),
        })
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn decodes_fixtures() {
        let up: UpdateReport = crate::decode(include_str!(
            "../../../../fixtures/chctl/update.up-to-date.json"
        ))
        .expect("decode");
        assert_eq!(up.action, UpdateAction::UpToDate);
        assert_eq!(up.current_version, "0.5.0");
        let avail: UpdateReport = crate::decode(include_str!(
            "../../../../fixtures/chctl/update.update-available.json"
        ))
        .expect("decode");
        assert_eq!(avail.action, UpdateAction::UpdateAvailable);
        assert_eq!(avail.latest_version.as_deref(), Some("0.5.1"));
    }

    #[test]
    fn tolerates_unknown_action_and_fields() {
        let r: UpdateReport =
            crate::decode(r#"{"current_version":"0.5.0","action":"rolled_back","new_field":1}"#)
                .expect("decode");
        assert_eq!(r.action, UpdateAction::Unknown("rolled_back".into()));
        assert_eq!(r.extra["new_field"], 1);
    }
}
