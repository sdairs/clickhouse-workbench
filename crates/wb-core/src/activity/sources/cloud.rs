//! Source 3: ClickHouse Cloud organization activity, `cloud activity list --org-id O --from-date D
//! --to-date D --json`. Dates are whole UTC days and `--to-date` is exclusive (checked read-only
//! on chctl 0.5.1), so the app asks from the watermark's UTC date up to *tomorrow* and keeps only
//! entries with `createdAt` after the watermark.
//!
//! Kinds: `service_*`, `postgres_action`, `backup_*` → lifecycle; `user_*`, `key_*`, `openapi_key_*`,
//! `organization_member_*`, `*role*` → auth; the rest → other. Unknown types are shown verbatim.

use std::path::Path;
use std::time::Duration;

use wb_chctl::models::activity::Activity;
use wb_chctl::{ChctlError, Invocation};

use crate::TargetId;
use crate::activity::{
    ActivityKind, DAY, HealthState, SourceBatch, SourceError, SourceHealth, SourceKind,
    SourceRecord, Ts, Watermark, parse_time, utc_date,
};

/// How long one list may take.
pub const TIMEOUT: Duration = Duration::from_secs(30);
/// The permission the key needs.
pub const PERMISSION: &str = "control-plane:organization:view-activities";

/// One Cloud activity entry and the org it was read from.
#[derive(Clone, Debug, PartialEq)]
pub struct CloudActivity {
    pub org: String,
    pub activity: Activity,
}

impl CloudActivity {
    pub fn at(&self) -> Ts {
        self.activity
            .created_at
            .as_deref()
            .and_then(parse_time)
            .unwrap_or(0)
    }

    /// The service it touched, as a target (a ClickHouse service; Postgres for `postgres_action`).
    pub fn target(&self) -> Option<TargetId> {
        let id = self.activity.service_id.clone()?;
        let org = self
            .activity
            .organization_id
            .clone()
            .unwrap_or_else(|| self.org.clone());
        Some(if self.activity.kind() == "postgres_action" {
            TargetId::CloudPostgres { org, id }
        } else {
            TargetId::CloudService { org, id }
        })
    }

    pub fn kind(&self) -> ActivityKind {
        kind_of(self.activity.kind())
    }
}

/// The health strip's name for `org`'s activity.
pub fn name(org: &str) -> String {
    format!("cloud-{org}")
}

pub fn kind_of(t: &str) -> ActivityKind {
    if t.starts_with("service_") || t == "postgres_action" || t.starts_with("backup_") {
        ActivityKind::Lifecycle
    } else if t.starts_with("user_")
        || t.starts_with("key_")
        || t.starts_with("openapi_key")
        || t.starts_with("organization_member_")
        || t.starts_with("organization_invite_")
        || t.contains("role")
    {
        ActivityKind::Auth
    } else {
        ActivityKind::Other
    }
}

/// "started", "stopped", "woke", … for the common lifecycle types; the type with spaces otherwise.
pub fn verb(t: &str) -> String {
    let known = match t {
        "service_create" => "created",
        "service_start" => "started",
        "service_stop" => "stopped",
        "service_awaken" => "woke",
        "service_idle" => "went idle",
        "service_running" => "is running",
        "service_partially_running" => "is partially running",
        "service_delete" => "deleted",
        "service_update_name" => "renamed",
        "service_update_password" => "reset the password of",
        "service_update_ip_access_list" => "changed the IP access list of",
        "service_update_autoscaling_memory" => "changed memory scaling of",
        "service_update_autoscaling_replicas" => "changed replica scaling of",
        "service_update_autoscaling_idling" => "changed idling of",
        "service_upgrade" => "upgraded",
        "service_maintenance_start" => "started maintenance on",
        "service_maintenance_end" => "ended maintenance on",
        "user_login" => "signed in",
        "user_logout" => "signed out",
        "user_login_failed" => "failed to sign in",
        "key_create" => "created an API key",
        "key_delete" => "deleted an API key",
        "openapi_key_update" => "updated an API key",
        "postgres_action" => "changed Postgres",
        _ => "",
    };
    if known.is_empty() {
        t.to_owned()
    } else {
        known.to_owned()
    }
}

/// `cloud activity list` for `org` from `since`'s UTC date to tomorrow (`--to-date` is exclusive).
pub fn list_invocation(org: &str, since: Ts, now: Ts, cwd: Option<&Path>) -> Invocation {
    let inv = Invocation::new([
        "cloud".to_owned(),
        "activity".to_owned(),
        "list".to_owned(),
        "--org-id".to_owned(),
        org.to_owned(),
        "--from-date".to_owned(),
        utc_date(since),
        "--to-date".to_owned(),
        utc_date(now + DAY),
    ])
    .json()
    .timeout(TIMEOUT)
    .label("Read Cloud activity");
    match cwd {
        Some(d) => inv.cwd(d),
        None => inv,
    }
}

/// `cloud activity get ID` (the inspector's "Refresh record").
pub fn get_invocation(org: &str, id: &str, cwd: Option<&Path>) -> Invocation {
    let inv = Invocation::new(["cloud", "activity", "get", id, "--org-id", org])
        .json()
        .timeout(TIMEOUT)
        .label("Read a Cloud activity entry");
    match cwd {
        Some(d) => inv.cwd(d),
        None => inv,
    }
}

/// The records after `watermark` from a list's stdout.
pub fn records(
    org: &str,
    stdout: &str,
    watermark: Watermark,
) -> Result<Vec<SourceRecord>, ChctlError> {
    let list: Vec<Activity> = wb_chctl::decode(stdout)?;
    Ok(list
        .into_iter()
        .filter(|a| a.id.is_some())
        .map(|a| CloudActivity {
            org: org.to_owned(),
            activity: a,
        })
        .filter(|c| c.at() > watermark)
        .map(SourceRecord::Cloud)
        .collect())
}

/// A failed list as the source sees it: exit 4 holds the org until auth changes.
pub fn error(e: &ChctlError) -> SourceError {
    let message = wb_chctl::notice::strip(&e.to_string()).trim().to_owned();
    match e {
        ChctlError::AuthRequired { code, .. } => SourceError {
            code: if code.is_empty() {
                "exit 4".to_owned()
            } else {
                format!("exit 4 · {code}")
            },
            message: format!("{message} (the key needs {PERMISSION})"),
            auth: true,
        },
        other => SourceError {
            code: other.code().unwrap_or("error").to_owned(),
            message,
            auth: false,
        },
    }
}

/// The batch for one landed list.
pub fn batch(
    org: &str,
    org_name: &str,
    result: Result<Vec<SourceRecord>, SourceError>,
    now: Ts,
) -> SourceBatch {
    let label = format!("Cloud activity · {org_name}");
    match result {
        Ok(records) => SourceBatch {
            records,
            health: Some(SourceHealth {
                name: name(org),
                kind: SourceKind::Cloud,
                label,
                state: HealthState::Ok,
                last_fetched: Some(now),
            }),
            replace: None,
        },
        Err(e) => SourceBatch {
            records: Vec::new(),
            health: Some(SourceHealth {
                name: name(org),
                kind: SourceKind::Cloud,
                label,
                state: HealthState::Error {
                    code: e.code,
                    message: e.message,
                    held: e.auth,
                },
                last_fetched: None,
            }),
            replace: None,
        },
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const LIST: &str = include_str!("../../../../../fixtures/chctl/cloud-activity-list.json");

    #[test]
    fn list_invocation_asks_up_to_tomorrow() {
        let since = parse_time("2026-11-01T10:00:00Z").unwrap();
        let now = parse_time("2026-11-06T23:59:00Z").unwrap();
        let inv = list_invocation("O", since, now, None);
        assert_eq!(
            inv.args,
            [
                "cloud",
                "activity",
                "list",
                "--org-id",
                "O",
                "--from-date",
                "2026-11-01",
                "--to-date",
                "2026-11-07",
                "--json"
            ]
        );
        assert!(!inv.mutating);
    }

    #[test]
    fn records_after_the_watermark_and_kinds() {
        let all = records("O", LIST, 0).unwrap();
        assert_eq!(all.len(), 8);
        let wm = parse_time("2026-11-06T00:00:00Z").unwrap();
        let recent = records("O", LIST, wm).unwrap();
        assert_eq!(recent.len(), 3);
        assert_eq!(kind_of("service_start"), ActivityKind::Lifecycle);
        assert_eq!(kind_of("backup_delete"), ActivityKind::Lifecycle);
        assert_eq!(kind_of("user_login"), ActivityKind::Auth);
        assert_eq!(
            kind_of("organization_member_update_roles"),
            ActivityKind::Auth
        );
        assert_eq!(kind_of("role_update"), ActivityKind::Auth);
        assert_eq!(kind_of("service_teleport"), ActivityKind::Lifecycle);
        assert_eq!(kind_of("udf_create"), ActivityKind::Other);
        assert_eq!(verb("service_teleport"), "service_teleport");
    }

    #[test]
    fn exit_4_holds_and_other_errors_back_off() {
        let e = error(&ChctlError::AuthRequired {
            code: "auth_required".into(),
            message: "Forbidden".into(),
        });
        assert!(e.auth);
        assert_eq!(e.code, "exit 4 · auth_required");
        assert!(e.message.contains(PERMISSION));
        let e = error(&ChctlError::Timeout);
        assert!(!e.auth);
    }
}
