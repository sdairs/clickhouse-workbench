//! WB-020's state table: [`pg_status`] (in `wb_core::map`, which maps the list) and what a row
//! says ([`row_detail`]). A replica the app can't place under its primary says
//! "replica · primary unknown".

use wb_core::{Status, Target};

pub use wb_core::map::pg_status;

/// States on their way somewhere: rows spin, the org's list runs every 10 s and an open page
/// polls every 5 s.
pub const TRANSITIONAL: &[&str] = &[
    "creating",
    "restarting",
    "restoring_backup",
    "finalizing_restore",
    "replaying_wal",
    "deleting",
];

/// The detail of a running replica without a recorded primary (under the "Read replicas"
/// header, which already says it is a replica).
pub const PRIMARY_UNKNOWN: &str = "primary unknown";

/// The service's `state` as chctl printed it (empty when missing).
pub fn state(t: &Target) -> &str {
    t.facts.cloud_state.as_deref().unwrap_or("")
}

/// Whether `t` is in a transitional state.
pub fn transitional(t: &Target) -> bool {
    TRANSITIONAL.contains(&state(t))
}

/// Whether `t` is a read replica (`isPrimary: false`).
pub fn is_replica(t: &Target) -> bool {
    t.facts.primary == Some(false)
}

/// The detail column of WB-020's table. A Postgres `creating` reads "provisioning", the word
/// ClickHouse services and 02-ux use for the same state.
pub fn row_detail(t: &Target) -> String {
    let (_, d) = pg_status(state(t), t.version.as_deref());
    same_word(&d).to_owned()
}

/// The shared word for a Postgres state that ClickHouse services name differently.
pub fn same_word(state: &str) -> &str {
    match state {
        "creating" => "provisioning",
        other => other,
    }
}

/// [`row_detail`] for a replica: under its primary, `replica · <detail>`; in the "Read replicas"
/// group, [`PRIMARY_UNKNOWN`] while it runs (its state otherwise).
pub fn replica_detail(t: &Target, linked: bool) -> String {
    let d = row_detail(t);
    match (linked, t.status) {
        (true, _) if d.is_empty() => "replica".to_owned(),
        (true, _) => format!("replica · {d}"),
        (false, Status::Running) => PRIMARY_UNKNOWN.to_owned(),
        (false, _) => d,
    }
}
