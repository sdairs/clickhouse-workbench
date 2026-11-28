//! `cloud use [--org-id ID | --org NAME | --clear] --json` (clickhousectl 0.6.1): the project's
//! pinned Cloud organization stored in `.clickhouse/context.json`.
//!
//! - `cloud use --json`: shows the current pin (`org` and `api_url` are `null` when unset).
//! - `cloud use --org-id ID --json` / `cloud use --org NAME --json`: verifies and pins the org,
//!   returning the saved `org`, `api_url` and `path`.
//! - `cloud use --clear --json`: removes the org pin, returning `org: null`, `api_url: null`,
//!   `path` and `cleared: true|false`.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::invocation::Invocation;

/// The organization pinned in a project's `.clickhouse/context.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PinnedOrg {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl PinnedOrg {
    /// The organization's name when recorded, else its id.
    pub fn display_name(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.id)
    }

    /// Human label matching clickhousectl's `name (id)` or `id` format.
    pub fn label(&self) -> String {
        match &self.name {
            Some(name) => format!("{name} ({})", self.id),
            None => self.id.clone(),
        }
    }
}

/// Output of `clickhousectl cloud use --json` (show pin, pin an org, or `--clear`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CloudUse {
    #[serde(default)]
    pub org: Option<PinnedOrg>,
    #[serde(default)]
    pub api_url: Option<String>,
    #[serde(default)]
    pub path: String,
    /// Present only for `cloud use --clear --json`: whether an existing pin was removed.
    #[serde(default)]
    pub cleared: Option<bool>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl CloudUse {
    /// Whether an organization is currently pinned.
    pub fn is_pinned(&self) -> bool {
        self.org.is_some()
    }

    /// Whether `--clear` removed an existing pin.
    pub fn was_cleared(&self) -> bool {
        self.cleared == Some(true)
    }
}

fn finish(args: &[&str], project_dir: Option<PathBuf>, label: String) -> Invocation {
    let inv = Invocation::new(args.iter().copied()).json().label(label);
    match project_dir {
        Some(dir) => inv.project_dir(dir),
        None => inv,
    }
}

/// `clickhousectl cloud use --json`: show the project's pinned Cloud organization.
pub fn show(project_dir: Option<PathBuf>) -> Invocation {
    let label = "Read Cloud organization pin".to_owned();
    finish(&["cloud", "use"], project_dir, label)
}

/// `clickhousectl cloud use --org-id <ID> --json`: pin an organization by id.
pub fn pin_org_id(org_id: &str, project_dir: Option<PathBuf>) -> Invocation {
    let label = "Pin Cloud organization".to_owned();
    finish(&["cloud", "use", "--org-id", org_id], project_dir, label).mutating()
}

/// `clickhousectl cloud use --org <NAME> --json`: pin an organization by exact name.
pub fn pin_org_name(org_name: &str, project_dir: Option<PathBuf>) -> Invocation {
    let label = format!("Pin Cloud organization “{org_name}”");
    finish(&["cloud", "use", "--org", org_name], project_dir, label).mutating()
}

/// `clickhousectl cloud use --clear --json`: remove the project's organization pin.
pub fn clear(project_dir: Option<PathBuf>) -> Invocation {
    let label = "Clear Cloud organization pin".to_owned();
    finish(&["cloud", "use", "--clear"], project_dir, label).mutating()
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::invocation::PROJECT_DIR_ENV;

    #[test]
    fn decodes_pinned_fixture() {
        let u: CloudUse = crate::decode(include_str!(
            "../../../../fixtures/chctl/cloud-use.pinned.json"
        ))
        .expect("decode");
        assert!(u.is_pinned());
        assert!(!u.was_cleared());
        assert_eq!(u.cleared, None);
        assert_eq!(
            u.api_url.as_deref(),
            Some("https://api.clickhouse.cloud/v1")
        );
        assert_eq!(u.path, ".clickhouse/context.json");
        let org = u.org.expect("pinned org");
        assert_eq!(org.id, "00000000-0000-4000-8000-000000000001");
        assert_eq!(org.name.as_deref(), Some("Acme Example"));
        assert_eq!(org.display_name(), "Acme Example");
        assert_eq!(
            org.label(),
            "Acme Example (00000000-0000-4000-8000-000000000001)"
        );
    }

    #[test]
    fn decodes_unset_and_cleared_fixtures() {
        let unset: CloudUse = crate::decode(include_str!(
            "../../../../fixtures/chctl/cloud-use.unset.json"
        ))
        .expect("decode");
        assert!(!unset.is_pinned());
        assert!(!unset.was_cleared());
        assert_eq!(unset.org, None);
        assert_eq!(unset.api_url, None);
        assert_eq!(unset.path, ".clickhouse/context.json");
        assert_eq!(unset.cleared, None);

        let cleared: CloudUse = crate::decode(include_str!(
            "../../../../fixtures/chctl/cloud-use.cleared.json"
        ))
        .expect("decode");
        assert!(!cleared.is_pinned());
        assert!(cleared.was_cleared());
        assert_eq!(cleared.cleared, Some(true));
        assert_eq!(cleared.path, ".clickhouse/context.json");
    }

    #[test]
    fn tolerates_id_only_org_cleared_false_and_future_fields() {
        let raw = concat!(
            r#"{"org":{"id":"org-1"},"api_url":"https://api.clickhouse.cloud/v1","#,
            r#""path":".clickhouse/context.json","service":{"id":"svc-1"}}"#,
        );
        let id_only: CloudUse = crate::decode(raw).expect("decode");
        let org = id_only.org.as_ref().expect("org");
        assert_eq!(org.name, None);
        assert_eq!(org.display_name(), "org-1");
        assert_eq!(org.label(), "org-1");
        assert!(id_only.extra.contains_key("service"));

        let raw = concat!(
            r#"{"org":null,"api_url":null,"path":".clickhouse/context.json","#,
            r#""cleared":false}"#,
        );
        let not_cleared: CloudUse = crate::decode(raw).expect("decode");
        assert!(!not_cleared.is_pinned());
        assert!(!not_cleared.was_cleared());
        assert_eq!(not_cleared.cleared, Some(false));
    }

    #[test]
    fn invocation_builders_set_args_and_project_dir() {
        let dir = PathBuf::from("/fixture/acme");
        let s = show(Some(dir.clone()));
        assert_eq!(s.args, ["cloud", "use", "--json"]);
        assert!(!s.mutating);
        assert_eq!(s.cwd, None);
        assert_eq!(s.env.len(), 1);
        assert_eq!(s.env[0].0, PROJECT_DIR_ENV);
        assert_eq!(s.env[0].1, "/fixture/acme");

        let by_id = pin_org_id("org-1", Some(dir.clone()));
        assert_eq!(by_id.args, ["cloud", "use", "--org-id", "org-1", "--json"]);
        assert!(by_id.mutating);
        assert!(by_id.is_cloud());

        let by_name = pin_org_name("Acme Example", None);
        assert_eq!(
            by_name.args,
            ["cloud", "use", "--org", "Acme Example", "--json"]
        );
        assert!(by_name.mutating);
        assert!(by_name.env.is_empty());

        let clr = clear(Some(dir));
        assert_eq!(clr.args, ["cloud", "use", "--clear", "--json"]);
        assert!(clr.mutating);
    }
}
