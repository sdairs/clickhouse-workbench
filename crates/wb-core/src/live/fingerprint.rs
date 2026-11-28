//! Per-database schema fingerprinting with strict D-20 production safety (WB-047, D-20).
//!
//! Automatic background fingerprinting runs ONLY on running, non-prod local ClickHouse targets
//! (plus explicitly opted-in non-prod Cloud/Remote targets over `HttpDirect`), never on `prod`
//! targets, never on idle/stopped/non-running services, and never through `ChctlQueryApi`.
//! All fingerprint queries carry bounded `SETTINGS log_queries = 0, max_execution_time = 5, max_threads = 2`.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::model::{AppTime, Engine, EnvTag, Location, Status, Target};
use crate::target_id::TargetId;

/// Maximum table count for which the secondary column fingerprint query runs (WB-047).
pub const COLUMN_FINGERPRINT_MAX_TABLES: u64 = 5_000;

/// Automatic fingerprint cadence for local ClickHouse targets (seconds).
pub const FINGERPRINT_LOCAL_SECS: f64 = 10.0;
/// Automatic fingerprint cadence for opted-in non-prod remote ClickHouse targets (seconds).
pub const FINGERPRINT_REMOTE_SECS: f64 = 10.0;
/// Automatic fingerprint cadence for opted-in non-prod Cloud ClickHouse targets (seconds).
pub const FINGERPRINT_CLOUD_SECS: f64 = 30.0;
/// Initial failure backoff for fingerprint queries (30 s; WB-047).
pub const FINGERPRINT_BACKOFF_MIN_SECS: f64 = 30.0;
/// Maximum failure backoff for fingerprint queries (5 min; WB-047).
pub const FINGERPRINT_BACKOFF_MAX_SECS: f64 = 300.0;

/// Bounded per-database table fingerprint query (WB-047, D-20).
pub const TABLES_FINGERPRINT_SQL: &str = "\
SELECT database, count() AS tables, toUnixTimestamp(max(metadata_modification_time)) AS mtime, \
groupBitXor(cityHash64(name, uuid, engine)) AS h \
FROM system.tables \
WHERE database NOT IN ('system', 'INFORMATION_SCHEMA', 'information_schema') \
GROUP BY database \
SETTINGS log_queries = 0, max_execution_time = 5, max_threads = 2";

/// Bounded per-database column fingerprint query, run when total tables <= 5 000 (WB-047, D-20).
pub const COLUMNS_FINGERPRINT_SQL: &str = "\
SELECT database, groupBitXor(cityHash64(table, name, type, position)) AS h \
FROM system.columns \
WHERE database NOT IN ('system', 'INFORMATION_SCHEMA', 'information_schema') \
GROUP BY database \
SETTINGS log_queries = 0, max_execution_time = 5, max_threads = 2";

/// One decoded row from [`TABLES_FINGERPRINT_SQL`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct TableFingerprintRow {
    #[serde(default)]
    pub database: String,
    #[serde(default, deserialize_with = "lenient_u64")]
    pub tables: u64,
    #[serde(default, deserialize_with = "lenient_i64")]
    pub mtime: i64,
    #[serde(default, deserialize_with = "lenient_u64")]
    pub h: u64,
}

/// One decoded row from [`COLUMNS_FINGERPRINT_SQL`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct ColumnFingerprintRow {
    #[serde(default)]
    pub database: String,
    #[serde(default, deserialize_with = "lenient_u64")]
    pub h: u64,
}

fn lenient_u64<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Number(n) => n.as_u64().unwrap_or(0),
        Value::String(s) => s.trim().parse().unwrap_or(0),
        _ => 0,
    })
}

fn lenient_i64<'de, D: Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_u64().and_then(|u| i64::try_from(u).ok()))
            .unwrap_or(0),
        Value::String(s) => s.trim().parse().unwrap_or(0),
        _ => 0,
    })
}

/// Per-database schema fingerprint for one ClickHouse target.
///
/// `per_db` maps database name -> `(table_count, table_hash, max_mtime)`.
/// `columns_per_db` maps database name -> column hash (when total tables <= 5 000).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SchemaFingerprint {
    pub per_db: BTreeMap<String, (u64, u64, i64)>,
    pub columns_per_db: BTreeMap<String, u64>,
}

impl SchemaFingerprint {
    pub fn from_tables(rows: &[TableFingerprintRow]) -> Self {
        let per_db = rows
            .iter()
            .filter(|r| !r.database.is_empty())
            .map(|r| (r.database.clone(), (r.tables, r.h, r.mtime)))
            .collect();
        Self {
            per_db,
            columns_per_db: BTreeMap::new(),
        }
    }

    pub fn with_columns(mut self, rows: &[ColumnFingerprintRow]) -> Self {
        self.columns_per_db = rows
            .iter()
            .filter(|r| !r.database.is_empty())
            .map(|r| (r.database.clone(), r.h))
            .collect();
        self
    }

    pub fn total_tables(&self) -> u64 {
        self.per_db.values().map(|(count, _, _)| *count).sum()
    }

    pub fn should_fetch_columns(&self) -> bool {
        self.total_tables() <= COLUMN_FINGERPRINT_MAX_TABLES
    }
}

/// Returns the sorted list of database names whose table or column fingerprint changed between
/// `old` and `new` (including created, dropped, renamed, or altered databases/tables/columns).
pub fn diff(old: &SchemaFingerprint, new: &SchemaFingerprint) -> Vec<String> {
    let mut changed = BTreeSet::new();
    for (db, val) in &old.per_db {
        if new.per_db.get(db) != Some(val) {
            changed.insert(db.clone());
        }
    }
    for (db, val) in &new.per_db {
        if old.per_db.get(db) != Some(val) {
            changed.insert(db.clone());
        }
    }
    for (db, val) in &old.columns_per_db {
        if new.columns_per_db.get(db) != Some(val) {
            changed.insert(db.clone());
        }
    }
    for (db, val) in &new.columns_per_db {
        if old.columns_per_db.get(db) != Some(val) {
            changed.insert(db.clone());
        }
    }
    changed.into_iter().collect()
}

/// Strict D-20 gate for automatic background schema fingerprinting.
///
/// - Always returns `false` for non-ClickHouse targets.
/// - Always returns `false` for non-running targets (never wakes idle Cloud services).
/// - Always returns `false` for `prod`-tagged targets (via explicit `env_tag`, `target.env`, or
///   Cloud resource `env` tag).
/// - Defaults to `true` ONLY for running non-prod `Location::Local` ClickHouse targets.
/// - Allows running non-prod `Location::Cloud` / `Location::Remote` targets only when
///   `allow_non_prod_cloud` is explicitly enabled.
pub fn is_eligible_for_auto_fingerprint(
    target: &Target,
    env_tag: Option<&EnvTag>,
    allow_non_prod_cloud: bool,
) -> bool {
    if target.kind != Engine::ClickHouse || target.status != Status::Running {
        return false;
    }
    let effective_env = env_tag
        .cloned()
        .or_else(|| target.env.clone())
        .or_else(|| crate::env_tags::cloud_tag(target));
    if effective_env.as_ref().is_some_and(EnvTag::is_prod) {
        return false;
    }
    match target.location {
        Location::Local { .. } => true,
        Location::Cloud { .. } | Location::Remote { .. } => allow_non_prod_cloud,
    }
}

#[derive(Clone, Debug, Default)]
struct TargetSlot {
    last: Option<SchemaFingerprint>,
    failures: u32,
    next_due: Option<AppTime>,
}

/// Tracks recorded schema fingerprint baselines and exponential failure backoff (30 s -> 5 min)
/// per target. The first fingerprint for a target only records a baseline and emits nothing.
#[derive(Clone, Debug, Default)]
pub struct FingerprintTracker {
    slots: BTreeMap<TargetId, TargetSlot>,
}

impl FingerprintTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a newly fetched fingerprint. Returns `Vec::new()` on the first baseline read, and
    /// [`diff`] on subsequent reads. Resets failure backoff.
    pub fn record(
        &mut self,
        target: TargetId,
        fp: SchemaFingerprint,
        now: AppTime,
        cadence_secs: f64,
    ) -> Vec<String> {
        let slot = self.slots.entry(target).or_default();
        let changed = match &slot.last {
            Some(old) => diff(old, &fp),
            None => Vec::new(),
        };
        slot.last = Some(fp);
        slot.failures = 0;
        slot.next_due = Some(now + cadence_secs);
        changed
    }

    /// Records a failed fingerprint query and backs off exponentially from 30 s to 5 min.
    pub fn record_failure(&mut self, target: &TargetId, now: AppTime) -> AppTime {
        let slot = self.slots.entry(target.clone()).or_default();
        let exp = i32::try_from(slot.failures.min(10)).unwrap_or(10);
        let delay =
            (FINGERPRINT_BACKOFF_MIN_SECS * 2f64.powi(exp)).min(FINGERPRINT_BACKOFF_MAX_SECS);
        slot.failures = slot.failures.saturating_add(1);
        let next = now + delay;
        slot.next_due = Some(next);
        next
    }

    pub fn is_due(&self, target: &TargetId, now: AppTime) -> bool {
        self.slots
            .get(target)
            .and_then(|s| s.next_due)
            .is_none_or(|due| now >= due)
    }

    pub fn get(&self, target: &TargetId) -> Option<&SchemaFingerprint> {
        self.slots.get(target).and_then(|s| s.last.as_ref())
    }

    pub fn remove(&mut self, target: &TargetId) {
        self.slots.remove(target);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::path::PathBuf;

    use uuid::Uuid;

    use super::*;
    use crate::model::{Source, TargetFacts};

    fn make_target(location: Location, status: Status, env: Option<EnvTag>) -> Target {
        let id = match &location {
            Location::Local { project } => TargetId::LocalClickHouse {
                project: project.clone(),
                name: "default".into(),
            },
            Location::Cloud { .. } => TargetId::CloudService {
                org: "org-1".into(),
                id: "svc-1".into(),
            },
            Location::Remote { .. } => TargetId::Remote { id: Uuid::nil() },
        };
        Target {
            id,
            display_name: "t".into(),
            kind: Engine::ClickHouse,
            location,
            env,
            status,
            version: None,
            endpoints: Vec::new(),
            facts: TargetFacts::default(),
            last_refreshed: 0.0,
            source: Source::LocalClickHouseList,
        }
    }

    #[test]
    fn sql_constants_carry_bounded_d20_settings() {
        for sql in [TABLES_FINGERPRINT_SQL, COLUMNS_FINGERPRINT_SQL] {
            assert!(
                sql.contains("SETTINGS log_queries = 0, max_execution_time = 5, max_threads = 2"),
                "{sql}"
            );
            assert!(sql.contains("'system'"), "{sql}");
        }
    }

    #[test]
    fn diff_detects_created_dropped_renamed_and_altered_databases_and_baseline_emits_nothing() {
        let base = SchemaFingerprint::from_tables(&[
            TableFingerprintRow {
                database: "analytics".into(),
                tables: 3,
                mtime: 100,
                h: 111,
            },
            TableFingerprintRow {
                database: "default".into(),
                tables: 1,
                mtime: 50,
                h: 222,
            },
        ])
        .with_columns(&[
            ColumnFingerprintRow {
                database: "analytics".into(),
                h: 1000,
            },
            ColumnFingerprintRow {
                database: "default".into(),
                h: 2000,
            },
        ]);

        // First observation records baseline and emits nothing.
        let mut tracker = FingerprintTracker::new();
        let tid = TargetId::LocalClickHouse {
            project: PathBuf::from("/fixture/acme"),
            name: "default".into(),
        };
        assert!(
            tracker
                .record(tid.clone(), base.clone(), 0.0, 10.0)
                .is_empty()
        );

        // Identical fingerprint emits nothing.
        assert!(diff(&base, &base).is_empty());

        // Created database.
        let mut created = base.clone();
        created.per_db.insert("new_db".into(), (1, 333, 200));
        assert_eq!(diff(&base, &created), vec!["new_db"]);

        // Dropped database.
        let mut dropped = base.clone();
        dropped.per_db.remove("default");
        dropped.columns_per_db.remove("default");
        assert_eq!(diff(&base, &dropped), vec!["default"]);

        // Renamed table (same count, changed table hash).
        let mut renamed = base.clone();
        renamed.per_db.insert("analytics".into(), (3, 999, 100));
        assert_eq!(diff(&base, &renamed), vec!["analytics"]);

        // Altered column even when system.tables mtime/hash didn't move (Shared/Replicated).
        let mut altered_col = base.clone();
        altered_col.columns_per_db.insert("analytics".into(), 1001);
        assert_eq!(diff(&base, &altered_col), vec!["analytics"]);
        assert_eq!(
            tracker.record(tid.clone(), altered_col, 10.0, 10.0),
            vec!["analytics"]
        );

        // Failure backoff: 30 s -> 60 s -> 120 s -> 240 s -> 300 s cap.
        let delays: Vec<f64> = (0..5)
            .map(|_| tracker.record_failure(&tid, 100.0) - 100.0)
            .collect();
        assert_eq!(delays, vec![30.0, 60.0, 120.0, 240.0, 300.0]);
    }

    #[test]
    fn d20_eligibility_blocks_prod_and_non_running_and_defaults_to_local_only() {
        let local = Location::Local {
            project: PathBuf::from("/fixture/acme"),
        };
        let cloud = Location::Cloud {
            provider: "aws".into(),
            region: "us-east-1".into(),
        };
        let remote = Location::Remote {
            group: "staging".into(),
        };

        // Running non-prod Local: eligible by default.
        let local_dev = make_target(local.clone(), Status::Running, Some(EnvTag::Dev));
        assert!(is_eligible_for_auto_fingerprint(&local_dev, None, false));
        assert!(is_eligible_for_auto_fingerprint(
            &local_dev,
            Some(&EnvTag::Dev),
            false
        ));

        // Prod-tagged Local: NEVER eligible, even with opt-in true!
        assert!(!is_eligible_for_auto_fingerprint(
            &local_dev,
            Some(&EnvTag::Prod),
            true
        ));
        let local_prod = make_target(local.clone(), Status::Running, Some(EnvTag::Prod));
        assert!(!is_eligible_for_auto_fingerprint(&local_prod, None, true));

        // Non-running Local/Cloud: NEVER eligible.
        for st in [
            Status::Stopped,
            Status::Idle,
            Status::Starting,
            Status::Awaking,
            Status::Provisioning,
            Status::Stopping,
            Status::Unreachable,
            Status::Unknown,
        ] {
            let t = make_target(local.clone(), st, Some(EnvTag::Dev));
            assert!(!is_eligible_for_auto_fingerprint(&t, None, true), "{st:?}");
            let c = make_target(cloud.clone(), st, Some(EnvTag::Staging));
            assert!(!is_eligible_for_auto_fingerprint(&c, None, true), "{st:?}");
        }

        // Running non-prod Cloud/Remote: false by default, true only when opted in.
        let cloud_staging = make_target(cloud.clone(), Status::Running, Some(EnvTag::Staging));
        assert!(!is_eligible_for_auto_fingerprint(
            &cloud_staging,
            None,
            false
        ));
        assert!(is_eligible_for_auto_fingerprint(&cloud_staging, None, true));

        let remote_staging = make_target(remote, Status::Running, Some(EnvTag::Staging));
        assert!(!is_eligible_for_auto_fingerprint(
            &remote_staging,
            None,
            false
        ));
        assert!(is_eligible_for_auto_fingerprint(
            &remote_staging,
            None,
            true
        ));

        // Running prod Cloud (explicit tag OR Cloud resource tag): NEVER eligible even when opted in.
        let cloud_prod = make_target(cloud.clone(), Status::Running, Some(EnvTag::Prod));
        assert!(!is_eligible_for_auto_fingerprint(&cloud_prod, None, true));

        let mut cloud_resource_prod = make_target(cloud, Status::Running, None);
        cloud_resource_prod
            .facts
            .cloud_tags
            .push(("env".into(), "production".into()));
        assert!(!is_eligible_for_auto_fingerprint(
            &cloud_resource_prod,
            None,
            true
        ));

        // Postgres target: NEVER eligible.
        let mut pg = make_target(local, Status::Running, Some(EnvTag::Dev));
        pg.kind = Engine::Postgres;
        assert!(!is_eligible_for_auto_fingerprint(&pg, None, true));
    }

    #[test]
    fn decodes_quoted_clickhouse_64bit_numbers() {
        let rows: Vec<TableFingerprintRow> = serde_json::from_str(
            r#"[{"database":"analytics","tables":"12","mtime":"1793448252","h":"18446744073709551615"}]"#,
        )
        .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].tables, 12);
        assert_eq!(rows[0].mtime, 1_793_448_252);
        assert_eq!(rows[0].h, u64::MAX);
    }
}
