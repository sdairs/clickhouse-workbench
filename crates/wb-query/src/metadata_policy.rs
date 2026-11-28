//! Data-plane production safety helpers for `system.*` introspection queries (D-20).
//!
//! Workbench must never generate background data-plane load on `prod`-tagged targets or wake idle
//! Cloud services simply from opening the app, expanding a project, or switching views.
//!
//! - [`MetadataPolicy::allow_background_probe`] gates automatic background introspection (such as
//!   `WB-047` schema fingerprinting): always disabled on `prod`, enabled on local non-prod targets,
//!   and opt-in only for non-prod Cloud/Remote targets.
//! - [`MetadataPolicy::bounded_settings_for`] returns a [`MetadataBudget`] with tight server-side
//!   resource limits (`log_queries = 0`, short `max_execution_time`, bounded `max_threads` and
//!   `max_result_rows`) for every explicit introspection query.

use wb_core::{EnvTag, Location};

use crate::transport::QueryRequest;

/// Bounded ClickHouse settings for `system.*` introspection and metadata queries (D-20).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MetadataBudget {
    /// Disable recording the introspection query in `system.query_log` (`0` = disabled).
    pub log_queries: u8,
    /// Maximum query execution time in seconds.
    pub max_execution_time: u64,
    /// Maximum worker threads used by the introspection query.
    pub max_threads: u64,
    /// Maximum number of rows returned by the introspection query.
    pub max_result_rows: u64,
}

impl MetadataBudget {
    /// Standard bounds for non-prod introspection queries (D-20).
    pub const STANDARD: Self = Self {
        log_queries: 0,
        max_execution_time: 5,
        max_threads: 2,
        max_result_rows: 50_000,
    };

    /// Tighter bounds enforced on `prod`-tagged targets (D-20).
    pub const PROD: Self = Self {
        log_queries: 0,
        max_execution_time: 3,
        max_threads: 1,
        max_result_rows: 50_000,
    };

    /// Inline `SETTINGS` clause for standard (non-prod) introspection queries.
    pub const DEFAULT_SETTINGS_CLAUSE: &str =
        "SETTINGS log_queries = 0, max_execution_time = 5, max_threads = 2";

    /// Inline `SETTINGS` clause for `prod`-tagged introspection queries.
    pub const PROD_SETTINGS_CLAUSE: &str =
        "SETTINGS log_queries = 0, max_execution_time = 3, max_threads = 1";

    /// ClickHouse HTTP query settings matching this budget.
    pub fn as_query_settings(&self) -> Vec<(String, String)> {
        vec![
            ("log_queries".to_owned(), self.log_queries.to_string()),
            (
                "max_execution_time".to_owned(),
                self.max_execution_time.to_string(),
            ),
            ("max_threads".to_owned(), self.max_threads.to_string()),
            (
                "max_result_rows".to_owned(),
                self.max_result_rows.to_string(),
            ),
        ]
    }

    /// Static SQL `SETTINGS` clause for transports that cannot send HTTP query settings (for
    /// example, `ChctlQueryApi`).
    ///
    /// Returns [`Self::PROD_SETTINGS_CLAUSE`] for tight prod-tier budgets (`max_execution_time <= 3`
    /// and `max_threads <= 1`), and [`Self::DEFAULT_SETTINGS_CLAUSE`] otherwise.
    pub const fn settings_clause(&self) -> &'static str {
        if self.max_execution_time <= 3 && self.max_threads <= 1 {
            Self::PROD_SETTINGS_CLAUSE
        } else {
            Self::DEFAULT_SETTINGS_CLAUSE
        }
    }

    /// Formats a SQL `SETTINGS` clause using the exact fields of this budget.
    pub fn format_settings_clause(&self) -> String {
        format!(
            "SETTINGS log_queries = {}, max_execution_time = {}, max_threads = {}",
            self.log_queries, self.max_execution_time, self.max_threads
        )
    }

    /// Applies this budget's settings onto `request` (replacing any prior value for the same keys).
    pub fn apply_to(&self, request: &mut QueryRequest) {
        for (key, value) in self.as_query_settings() {
            request.settings.insert(key, value);
        }
    }
}

impl Default for MetadataBudget {
    fn default() -> Self {
        Self::STANDARD
    }
}

/// D-20 data-plane production safety policy for background probes and introspection budgets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MetadataPolicy;

impl MetadataPolicy {
    /// Whether Workbench may run automatic background `system.*` probes (such as schema
    /// fingerprinting) against a target with the given `location` and `env_tag` (D-20).
    ///
    /// - Always returns `false` when `env_tag` is `Some(EnvTag::Prod)`, regardless of location or
    ///   opt-in flags.
    /// - Returns `true` for non-prod `Location::Local` targets.
    /// - Returns `true` for non-prod `Location::Cloud` and `Location::Remote` targets only when
    ///   `allow_non_prod_cloud` is explicitly `true`.
    pub fn allow_background_probe(
        location: Location,
        env_tag: Option<EnvTag>,
        allow_non_prod_cloud: bool,
    ) -> bool {
        if matches!(env_tag, Some(EnvTag::Prod)) {
            return false;
        }
        match location {
            Location::Local { .. } => true,
            Location::Cloud { .. } | Location::Remote { .. } => allow_non_prod_cloud,
        }
    }

    /// Returns the [`MetadataBudget`] to enforce on `system.*` introspection queries for a target
    /// with `env_tag` (D-20).
    ///
    /// `prod`-tagged targets receive tighter bounds (`max_execution_time = 3`, `max_threads = 1`,
    /// `log_queries = 0`); all other targets receive the standard budget (`max_execution_time = 5`,
    /// `max_threads = 2`, `log_queries = 0`).
    pub fn bounded_settings_for(env_tag: Option<EnvTag>) -> MetadataBudget {
        match env_tag {
            Some(EnvTag::Prod) => MetadataBudget::PROD,
            _ => MetadataBudget::STANDARD,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use super::*;

    fn local() -> Location {
        Location::Local {
            project: PathBuf::from("/workspace/demo"),
        }
    }

    fn cloud() -> Location {
        Location::Cloud {
            provider: "aws".into(),
            region: "us-east-1".into(),
        }
    }

    fn remote() -> Location {
        Location::Remote {
            group: "analytics".into(),
        }
    }

    #[test]
    fn default_metadata_budget_matches_d20_bounds() {
        let budget = MetadataBudget::default();
        assert_eq!(budget, MetadataBudget::STANDARD);
        assert_eq!(budget.log_queries, 0);
        assert_eq!(budget.max_execution_time, 5);
        assert_eq!(budget.max_threads, 2);
        assert_eq!(budget.max_result_rows, 50_000);
        assert_eq!(
            budget.as_query_settings(),
            vec![
                ("log_queries".to_owned(), "0".to_owned()),
                ("max_execution_time".to_owned(), "5".to_owned()),
                ("max_threads".to_owned(), "2".to_owned()),
                ("max_result_rows".to_owned(), "50000".to_owned()),
            ]
        );
        assert_eq!(
            budget.settings_clause(),
            "SETTINGS log_queries = 0, max_execution_time = 5, max_threads = 2"
        );
        assert_eq!(
            budget.format_settings_clause(),
            "SETTINGS log_queries = 0, max_execution_time = 5, max_threads = 2"
        );
    }

    #[test]
    fn budget_apply_to_inserts_all_settings() {
        let mut req = QueryRequest::internal("SELECT name FROM system.tables", BTreeMap::new());
        MetadataPolicy::bounded_settings_for(Some(EnvTag::Prod)).apply_to(&mut req);
        assert_eq!(
            req.settings.get("log_queries").map(String::as_str),
            Some("0")
        );
        assert_eq!(
            req.settings.get("max_execution_time").map(String::as_str),
            Some("3")
        );
        assert_eq!(
            req.settings.get("max_threads").map(String::as_str),
            Some("1")
        );
        assert_eq!(
            req.settings.get("max_result_rows").map(String::as_str),
            Some("50000")
        );
    }

    #[test]
    fn allow_background_probe_always_blocks_prod() {
        for allow_non_prod_cloud in [false, true] {
            assert!(!MetadataPolicy::allow_background_probe(
                local(),
                Some(EnvTag::Prod),
                allow_non_prod_cloud
            ));
            assert!(!MetadataPolicy::allow_background_probe(
                cloud(),
                Some(EnvTag::Prod),
                allow_non_prod_cloud
            ));
            assert!(!MetadataPolicy::allow_background_probe(
                remote(),
                Some(EnvTag::Prod),
                allow_non_prod_cloud
            ));
        }
    }

    #[test]
    fn allow_background_probe_permits_non_prod_local() {
        for tag in [
            None,
            Some(EnvTag::Dev),
            Some(EnvTag::Test),
            Some(EnvTag::Staging),
            Some(EnvTag::Custom("sandbox".into())),
        ] {
            assert!(MetadataPolicy::allow_background_probe(
                local(),
                tag.clone(),
                false
            ));
            assert!(MetadataPolicy::allow_background_probe(local(), tag, true));
        }
    }

    #[test]
    fn allow_background_probe_gates_non_prod_cloud_and_remote_on_opt_in() {
        for tag in [
            None,
            Some(EnvTag::Dev),
            Some(EnvTag::Test),
            Some(EnvTag::Staging),
            Some(EnvTag::Custom("qa".into())),
        ] {
            assert!(!MetadataPolicy::allow_background_probe(
                cloud(),
                tag.clone(),
                false
            ));
            assert!(MetadataPolicy::allow_background_probe(
                cloud(),
                tag.clone(),
                true
            ));
            assert!(!MetadataPolicy::allow_background_probe(
                remote(),
                tag.clone(),
                false
            ));
            assert!(MetadataPolicy::allow_background_probe(remote(), tag, true));
        }
    }

    #[test]
    fn bounded_settings_for_enforces_tighter_prod_bounds() {
        let prod = MetadataPolicy::bounded_settings_for(Some(EnvTag::Prod));
        assert_eq!(prod, MetadataBudget::PROD);
        assert_eq!(prod.log_queries, 0);
        assert_eq!(prod.max_execution_time, 3);
        assert_eq!(prod.max_threads, 1);
        assert_eq!(prod.max_result_rows, 50_000);
        assert_eq!(
            prod.as_query_settings(),
            vec![
                ("log_queries".to_owned(), "0".to_owned()),
                ("max_execution_time".to_owned(), "3".to_owned()),
                ("max_threads".to_owned(), "1".to_owned()),
                ("max_result_rows".to_owned(), "50000".to_owned()),
            ]
        );
        assert_eq!(
            prod.settings_clause(),
            "SETTINGS log_queries = 0, max_execution_time = 3, max_threads = 1"
        );
        assert_eq!(
            prod.format_settings_clause(),
            "SETTINGS log_queries = 0, max_execution_time = 3, max_threads = 1"
        );

        for tag in [
            None,
            Some(EnvTag::Dev),
            Some(EnvTag::Test),
            Some(EnvTag::Staging),
            Some(EnvTag::Custom("preview".into())),
        ] {
            let budget = MetadataPolicy::bounded_settings_for(tag);
            assert_eq!(budget, MetadataBudget::STANDARD);
            assert_eq!(
                budget.settings_clause(),
                "SETTINGS log_queries = 0, max_execution_time = 5, max_threads = 2"
            );
        }
    }
}
