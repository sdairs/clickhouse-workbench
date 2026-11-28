//! Source 4: DDL from each running ClickHouse target's `system.query_log` (local and remote:
//! `system.query_log`; Cloud: `clusterAllReplicas('default', system.query_log)`), only over
//! `HttpDirect` and never on an idle Cloud service ([`super::super::poller`] decides).
//!
//! [`ddl_sql`] is WB-046's statement with two changes for correctness across server time zones:
//! the watermark is a `DateTime64(6, 'UTC')` literal, `event_date` is compared with the day before
//! the watermark's UTC date (`event_date` is in the server's zone), and the row also carries
//! `toUnixTimestamp64Micro(event_time_microseconds) AS event_us` so its time never depends on the
//! zone the server formats in. `is_initial_query = 1` keeps one row per statement across replicas
//! and `ON CLUSTER` fan-out; `log_queries = 0` keeps the poll itself out of the log.
//!
//! Failures: `ACCESS_DENIED` (497), `UNKNOWN_TABLE` (60: the log is off) or an unreachable target
//! become a per-target source chip and a 5 min backoff, never a toast ([`failure`]).

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

use crate::TargetId;
use crate::activity::{
    ActivityKind, HealthState, Outcome, SourceBatch, SourceHealth, SourceKind, SourceRecord, Ts,
    parse_time, utc_micros,
};

/// Rows one read keeps at most.
pub const LIMIT: usize = 2000;
/// The tag on the request (`/* chwb:activity */`).
pub const TAG: &str = "activity";
/// ClickHouse's codes the chip explains.
pub const ACCESS_DENIED: i32 = 497;
pub const UNKNOWN_TABLE: i32 = 60;

/// One `query_log` row as the DDL read selects it. Numbers may arrive quoted (64-bit) or not.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct QueryLogRow {
    #[serde(default)]
    pub event_time_microseconds: String,
    #[serde(default, deserialize_with = "lenient_i64")]
    pub event_us: Option<i64>,
    #[serde(default)]
    pub query_id: String,
    #[serde(default)]
    pub query_kind: String,
    /// `QueryFinish`, `ExceptionBeforeStart`, `ExceptionWhileProcessing`.
    #[serde(default, rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub user: String,
    #[serde(default)]
    pub current_database: String,
    #[serde(default)]
    pub databases: Vec<String>,
    #[serde(default)]
    pub tables: Vec<String>,
    #[serde(default)]
    pub query: String,
    #[serde(default, deserialize_with = "lenient_i64")]
    pub exception_code: Option<i64>,
    #[serde(default)]
    pub exception: String,
    /// 1 TCP (native), 2 HTTP, 3 gRPC, 4 MySQL, 5 PostgreSQL, …
    #[serde(default, deserialize_with = "lenient_i64")]
    pub interface: Option<i64>,
    #[serde(default)]
    pub client_name: String,
    #[serde(default)]
    pub client_hostname: String,
    #[serde(default)]
    pub os_user: String,
    #[serde(default)]
    pub http_user_agent: String,
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub log_comment: String,
    #[serde(default)]
    pub initial_query_id: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn lenient_i64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_u64().and_then(|u| i64::try_from(u).ok())),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    })
}

/// A DDL row and the target it was read from.
#[derive(Clone, Debug, PartialEq)]
pub struct DdlRow {
    pub target: TargetId,
    pub row: QueryLogRow,
}

impl QueryLogRow {
    /// When the statement finished: `event_us`, else the formatted time read as UTC.
    pub fn at(&self) -> Ts {
        self.event_us
            .or_else(|| parse_time(&self.event_time_microseconds))
            .unwrap_or(0)
    }

    /// One of the app's own statements (WB-024's marker): never an event.
    pub fn is_app_internal(&self) -> bool {
        self.query.trim_start().starts_with("/* chwb:")
    }

    pub fn failed(&self) -> bool {
        self.kind.starts_with("Exception") || self.exception_code.is_some_and(|c| c != 0)
    }

    pub fn kind(&self) -> ActivityKind {
        match self.query_kind.as_str() {
            "Grant" | "Revoke" => ActivityKind::Auth,
            _ => ActivityKind::Ddl,
        }
    }

    pub fn outcome(&self) -> Outcome {
        if self.failed() {
            Outcome::Failed {
                code: self.exception_code.map(|c| format!("Code {c}")),
            }
        } else {
            Outcome::Ok
        }
    }

    /// The statement as prose ("created analytics.events_hourly"), never a cut statement
    /// (FU-17); the inspector shows the whole SQL.
    pub fn summary(&self) -> String {
        crate::activity::summary::ddl(&self.query, &self.current_database, &self.query_kind)
    }

    /// [`Self::summary`] in the form this row's outcome asks for ("couldn't create …: Code 57").
    pub fn summary_text(&self) -> String {
        crate::activity::summary::text(
            &crate::activity::summary::ddl_phrase(
                &self.query,
                &self.current_database,
                &self.query_kind,
            ),
            &self.outcome(),
        )
    }

    /// Native protocol (`clickhouse-client`, `clickhousectl local client`).
    pub fn native(&self) -> bool {
        self.interface == Some(1)
    }
}

/// The health strip's name for `t`'s DDL.
pub fn name(t: &TargetId) -> String {
    format!("ddl-{}", t.key())
}

/// The DDL read past `since` for a Cloud target (`clusterAllReplicas`) or any other.
pub fn ddl_sql(cloud: bool, since: Ts, include_failed: bool) -> String {
    let table = if cloud {
        "clusterAllReplicas('default', system.query_log)"
    } else {
        "system.query_log"
    };
    let since = format!("toDateTime64('{}', 6, 'UTC')", utc_micros(since));
    let types = if include_failed {
        "type IN ('QueryFinish', 'ExceptionBeforeStart', 'ExceptionWhileProcessing')"
    } else {
        "type = 'QueryFinish'"
    };
    format!(
        "SELECT event_time_microseconds, toUnixTimestamp64Micro(event_time_microseconds) AS event_us, \
query_id, query_kind, type, user, current_database, databases, tables, query,
       exception_code, exception, interface, client_name, client_hostname, os_user, http_user_agent,
       toString(address) AS address, log_comment, initial_query_id
FROM {table}
WHERE event_date >= toDate({since}) - 1 AND event_time_microseconds > {since}
  AND {types}
  AND query_kind IN ('Create', 'Drop', 'Alter', 'Rename', 'Undrop', 'Grant', 'Revoke')
  AND is_initial_query = 1
ORDER BY event_time_microseconds
LIMIT {LIMIT}
SETTINGS log_queries = 0, max_execution_time = 5, max_threads = 2"
    )
}

/// The records of one read on `target` (the app's own statements dropped).
pub fn records(target: &TargetId, rows: Vec<QueryLogRow>) -> Vec<SourceRecord> {
    rows.into_iter()
        .filter(|r| !r.is_app_internal() && !r.query_id.is_empty())
        .map(|row| {
            SourceRecord::Ddl(DdlRow {
                target: target.clone(),
                row,
            })
        })
        .collect()
}

/// What a failed read says on the chip: `(code, message)` from ClickHouse's code (or none for a
/// transport failure) and its message.
pub fn failure(target_name: &str, code: Option<i32>, message: &str) -> (String, String) {
    match code {
        Some(ACCESS_DENIED) => (
            "497".to_owned(),
            format!("DDL history unavailable on {target_name}: no access to system.query_log"),
        ),
        Some(UNKNOWN_TABLE) => (
            "60".to_owned(),
            format!("DDL history unavailable on {target_name}: system.query_log is off"),
        ),
        Some(c) => (
            c.to_string(),
            format!(
                "DDL history unavailable on {target_name}: {}",
                message.lines().next().unwrap_or_default()
            ),
        ),
        None => (
            "unreachable".to_owned(),
            format!(
                "DDL history unavailable on {target_name}: {}",
                message.lines().next().unwrap_or_default()
            ),
        ),
    }
}

/// The batch for one landed read.
pub fn batch(
    target: &TargetId,
    target_name: &str,
    result: Result<Vec<QueryLogRow>, (String, String)>,
    now: Ts,
) -> SourceBatch {
    let label = format!("DDL · {target_name}");
    match result {
        Ok(rows) => SourceBatch {
            records: records(target, rows),
            health: Some(SourceHealth {
                name: name(target),
                kind: SourceKind::QueryLog,
                label,
                state: HealthState::Ok,
                last_fetched: Some(now),
            }),
            replace: None,
        },
        Err((code, message)) => SourceBatch {
            records: Vec::new(),
            health: Some(SourceHealth {
                name: name(target),
                kind: SourceKind::QueryLog,
                label,
                state: HealthState::Error {
                    code,
                    message,
                    held: false,
                },
                last_fetched: None,
            }),
            replace: None,
        },
    }
}

/// A source chip for a target not read now (idle, stopped, no password).
pub fn skipped(target: &TargetId, target_name: &str, why: HealthState) -> SourceHealth {
    SourceHealth {
        name: name(target),
        kind: SourceKind::QueryLog,
        label: format!("DDL · {target_name}"),
        state: why,
        last_fetched: None,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    pub const FIXTURE: &str = include_str!("../../../../../fixtures/query/query-log-ddl.json");

    #[test]
    fn sql_per_target_kind_with_the_watermark_literal() {
        let since = parse_time("2026-11-06T12:04:51.123456Z").unwrap();
        let local = ddl_sql(false, since, false);
        assert!(local.contains("\nFROM system.query_log\n"));
        assert!(local.contains(
            "event_time_microseconds > toDateTime64('2026-11-06 12:04:51.123456', 6, 'UTC')"
        ));
        assert!(local.contains(
            "event_date >= toDate(toDateTime64('2026-11-06 12:04:51.123456', 6, 'UTC')) - 1"
        ));
        assert!(local.contains("AND type = 'QueryFinish'\n"));
        assert!(local.contains("AND is_initial_query = 1"));
        assert!(local.contains(
            "LIMIT 2000\nSETTINGS log_queries = 0, max_execution_time = 5, max_threads = 2"
        ));
        let cloud = ddl_sql(true, since, true);
        assert!(cloud.contains("FROM clusterAllReplicas('default', system.query_log)"));
        assert!(cloud.contains(
            "type IN ('QueryFinish', 'ExceptionBeforeStart', 'ExceptionWhileProcessing')"
        ));
        assert_eq!(
            local.replace(
                "FROM system.query_log",
                "FROM clusterAllReplicas('default', system.query_log)"
            ),
            ddl_sql(true, since, false)
        );
    }

    #[test]
    fn decodes_the_fixture() {
        let rows: Vec<QueryLogRow> = serde_json::from_str(FIXTURE).unwrap();
        assert_eq!(rows.len(), 8);
        let create = &rows[0];
        assert_eq!(create.query_kind, "Create");
        assert!(create.native());
        assert_eq!(
            create.at(),
            parse_time("2026-11-06 12:04:12.345678").unwrap()
        );
        assert_eq!(create.at(), create.event_us.unwrap());
        assert_eq!(create.databases, ["analytics"]);
        assert!(rows[2].failed());
        assert_eq!(
            rows[2].outcome(),
            Outcome::Failed {
                code: Some("Code 10".into())
            }
        );
        assert!(rows[4].is_app_internal());
        assert_eq!(rows[5].kind(), ActivityKind::Auth);
        assert_eq!(rows[7].summary(), "truncated analytics.staging_events");
        let t = TargetId::Remote {
            id: uuid::Uuid::nil(),
        };
        assert_eq!(records(&t, rows).len(), 7, "the chwb row is dropped");
        // Quoted 64-bit numbers and missing fields.
        let r: QueryLogRow = serde_json::from_str(
            r#"{"query_id":"q","event_us":"1793448252345678","interface":"1"}"#,
        )
        .unwrap();
        assert_eq!(r.event_us, Some(1_793_448_252_345_678));
        assert!(r.native());
    }

    #[test]
    fn failures_name_the_cause() {
        assert_eq!(failure("prod-eu", Some(497), "x").0, "497");
        assert!(
            failure("prod-eu", Some(497), "x")
                .1
                .contains("no access to system.query_log")
        );
        assert!(failure("p", Some(60), "x").1.contains("is off"));
        assert_eq!(failure("p", None, "connection refused").0, "unreachable");
    }
}
