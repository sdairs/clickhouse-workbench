//! ClickHouse version management (WB-014): `local which`, `local list [--remote]`, `local install`,
//! `local use` and `local remove`, all with `--json` (design/03-chctl-contract.md).
//!
//! Installed versions are exact build strings (`26.9.1.1312`, the form `local remove` needs);
//! `--remote` lists minors (`26.10`) with an `installed` flag and no channel or size. Install,
//! use and remove print one small object each. `version_already_installed`, `version_is_default`,
//! `server_running` and `invalid_version` come back as error envelopes, not here.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// `local which --json`: the default version and its binary.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Which {
    pub version: String,
    #[serde(default)]
    pub binary_path: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// `local list --json`: installed versions, newest first.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct InstalledVersions {
    #[serde(default)]
    pub versions: Vec<InstalledVersion>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct InstalledVersion {
    /// The exact build string.
    pub version: String,
    #[serde(default)]
    pub default: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl InstalledVersions {
    /// The `default: true` entry, if any.
    pub fn default_version(&self) -> Option<&str> {
        self.versions
            .iter()
            .find(|v| v.default)
            .map(|v| v.version.as_str())
    }

    /// Whether `spec` is installed: an exact string, or a minor (`26.10`) some build belongs to.
    /// Channels (`latest`, `stable`, `lts`) are never "known installed".
    pub fn has(&self, spec: &str) -> bool {
        self.versions
            .iter()
            .any(|v| v.version == spec || belongs_to(&v.version, spec))
    }
}

/// `local list --remote --json`: downloadable minor versions.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AvailableVersions {
    #[serde(default)]
    pub versions: Vec<AvailableVersion>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AvailableVersion {
    /// A minor version, `26.10`.
    pub version: String,
    #[serde(default)]
    pub installed: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// `local install V --json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct InstallOutcome {
    /// The exact build installed (or reused).
    pub version: String,
    /// The first install became the default.
    #[serde(default)]
    pub set_as_default: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// `local use V --json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UseOutcome {
    /// The exact build that is now the default.
    pub version: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// `local remove V --json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RemoveOutcome {
    pub version: String,
    /// It was the default: `--force` cleared the default and the `~/.local/bin/clickhouse` link.
    #[serde(default)]
    pub was_default: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// The minor of an exact build: `26.9.1.1312` → `26.9`. Anything with fewer than two dots
/// (a minor, a channel) comes back whole.
pub fn short_version(exact: &str) -> &str {
    match exact.match_indices('.').nth(1) {
        Some((i, _)) => &exact[..i],
        None => exact,
    }
}

/// Whether exact build `exact` belongs to minor `minor` (`26.9.1.585` to `26.9`, not to `26.90`).
pub fn belongs_to(exact: &str, minor: &str) -> bool {
    exact
        .strip_prefix(minor)
        .is_some_and(|rest| rest.starts_with('.'))
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    fn read(name: &str) -> String {
        let path = crate::fake::fixtures_dir().join("chctl").join(name);
        std::fs::read_to_string(&path).expect("read fixture")
    }

    #[test]
    fn decodes_which() {
        let w: Which = crate::decode(&read("local-which.json")).expect("decode");
        assert_eq!(w.version, "26.9.1.1312");
        assert!(
            w.binary_path
                .ends_with("/.clickhouse/versions/26.9.1.1312/clickhouse")
        );
    }

    #[test]
    fn decodes_installed_list() {
        let l: InstalledVersions = crate::decode(&read("local-list.json")).expect("decode");
        assert_eq!(l.versions.len(), 25);
        assert_eq!(l.default_version(), Some("26.9.1.1312"));
        assert_eq!(l.versions.iter().filter(|v| v.default).count(), 1);
        assert!(l.has("26.8.1.1760") && l.has("26.8") && !l.has("26.10"));
        assert!(!l.has("26.9.1.5") && !l.has("stable"));
        let after: InstalledVersions =
            crate::decode(&read("local-list.after-install.json")).expect("decode");
        assert_eq!(after.versions[0].version, "26.10.1.1023");
        assert!(after.has("26.10"));
    }

    #[test]
    fn decodes_remote_list() {
        let l: AvailableVersions = crate::decode(&read("local-list-remote.json")).expect("decode");
        assert_eq!(l.versions[0].version, "26.10");
        assert!(!l.versions[0].installed);
        assert!(
            l.versions
                .iter()
                .any(|v| v.version == "26.9" && v.installed)
        );
    }

    #[test]
    fn decodes_install_use_remove() {
        let i: InstallOutcome = crate::decode(&read("local-install.json")).expect("decode");
        assert_eq!(
            (i.version.as_str(), i.set_as_default),
            ("26.10.1.1023", false)
        );
        let u: UseOutcome = crate::decode(&read("local-use.json")).expect("decode");
        assert_eq!(u.version, "26.10.1.1023");
        let r: RemoveOutcome = crate::decode(&read("local-remove.json")).expect("decode");
        assert_eq!((r.version.as_str(), r.was_default), ("26.8.1.1760", false));
    }

    #[test]
    fn tolerates_unknown_fields_and_missing_optionals() {
        let i: InstallOutcome =
            crate::decode(r#"{"version":"25.12.9.61","size_bytes":3}"#).expect("decode");
        assert!(!i.set_as_default);
        assert_eq!(i.extra["size_bytes"], 3);
        let l: InstalledVersions = crate::decode("{}").expect("decode");
        assert!(l.versions.is_empty() && l.default_version().is_none());
    }

    #[test]
    fn short_version_keeps_the_minor() {
        assert_eq!(short_version("26.9.1.1312"), "26.9");
        assert_eq!(short_version("25.12.9.61"), "25.12");
        assert_eq!(short_version("26.10"), "26.10");
        assert_eq!(short_version("latest"), "latest");
        assert_eq!(short_version(""), "");
    }

    #[test]
    fn belongs_to_is_a_whole_component_prefix() {
        assert!(belongs_to("26.9.1.585", "26.9"));
        assert!(!belongs_to("26.90.1.1", "26.9"));
        assert!(!belongs_to("26.9", "26.9"));
    }
}
