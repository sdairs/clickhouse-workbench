//! The lineage metrics SQL (WB-038 "Data and commands"), pure. `m` is the window in minutes.

pub const PROBE_TABLES: &str =
    "SELECT name FROM system.tables WHERE database = 'system' AND name IN
  ('part_log', 'query_views_log', 'kafka_consumers', 's3queue_metadata_cache', 's3_queue_settings',
   'azure_queue_metadata_cache', 'azure_queue_settings')";

pub const PROBE_SETTING: &str = "SELECT value FROM system.settings WHERE name = 'log_query_views'";

/// `system.<table>`, or on Cloud `clusterAllReplicas('default', system.<table>)`.
pub fn sys(cloud: bool, table: &str) -> String {
    if cloud {
        format!("clusterAllReplicas('default', system.{table})")
    } else {
        format!("system.{table}")
    }
}

pub fn parts(cloud: bool, m: u32) -> String {
    format!(
        "SELECT database, table, sum(rows) AS rows, sum(size_in_bytes) AS bytes, count() AS parts,
       countIf(error != 0) AS failed_parts, max(event_time) AS last_insert
FROM {}
WHERE event_date >= toDate(now() - toIntervalMinute({m})) AND event_time >= now() - toIntervalMinute({m})
  AND event_type = 'NewPart'
GROUP BY database, table",
        sys(cloud, "part_log")
    )
}

pub fn views(cloud: bool, m: u32) -> String {
    format!(
        "SELECT view_name, toString(view_type) AS view_type, view_target, count() AS runs,
       sum(read_rows) AS read_rows, sum(written_rows) AS written_rows, sum(written_bytes) AS written_bytes,
       quantile(0.95)(view_duration_ms) AS p95_ms,
       countIf(status IN ('ExceptionBeforeStart', 'ExceptionWhileProcessing')) AS errors,
       argMaxIf(exception, event_time, exception != '') AS last_exception, max(event_time) AS last_run
FROM {}
WHERE event_date >= toDate(now() - toIntervalMinute({m})) AND event_time >= now() - toIntervalMinute({m})
GROUP BY view_name, view_type, view_target",
        sys(cloud, "query_views_log")
    )
}

pub fn kafka(cloud: bool) -> String {
    format!(
        "SELECT database, table, consumer_id, num_messages_read, num_commits, last_poll_time, last_commit_time,
       is_currently_used, length(exceptions.text) AS exception_count, exceptions.text[-1] AS last_exception
FROM {}",
        sys(cloud, "kafka_consumers")
    )
}

/// Files an S3Queue (or AzureQueue) table finished in the window, joined to their table by
/// keeper path.
pub fn queue(cloud: bool, m: u32, azure: bool) -> String {
    let (cache, settings) = if azure {
        ("azure_queue_metadata_cache", "azure_queue_settings")
    } else {
        ("s3queue_metadata_cache", "s3_queue_settings")
    };
    format!(
        "SELECT s.database, s.table, c.file_name, c.rows_processed, toString(c.status) AS status, c.processing_end_time, c.exception
FROM {} AS c
INNER JOIN (SELECT DISTINCT database, table, value AS keeper_path FROM {} WHERE name = 'keeper_path') AS s
  ON c.zookeeper_path = s.keeper_path
WHERE c.processing_end_time >= now() - toIntervalMinute({m})",
        sys(cloud, cache),
        sys(cloud, settings)
    )
}

pub fn refreshes(cloud: bool) -> String {
    format!(
        "SELECT database, view, toString(status) AS status, last_success_duration_ms, written_rows,
       toString(next_refresh_time) AS next_refresh_time, exception
FROM {}",
        sys(cloud, "view_refreshes")
    )
}

pub fn dictionaries(cloud: bool) -> String {
    format!(
        "SELECT database, name, toString(status) AS status, toString(loading_start_time) AS last_update,
       loading_duration, last_exception
FROM {}",
        sys(cloud, "dictionaries")
    )
}

/// Every metric read for a window, in the order a sample runs them.
#[cfg_attr(not(test), allow(dead_code))]
pub fn all(cloud: bool, m: u32) -> Vec<String> {
    vec![
        parts(cloud, m),
        views(cloud, m),
        kafka(cloud),
        queue(cloud, m, false),
        queue(cloud, m, true),
        refreshes(cloud),
        dictionaries(cloud),
    ]
}

/// The read behind a basis, for the inspector's command section.
pub fn of(basis: wb_lineage::MetricBasis, cloud: bool, m: u32) -> Option<String> {
    use wb_lineage::MetricBasis as B;
    Some(match basis {
        B::ViewsLog => views(cloud, m),
        B::PartLog => parts(cloud, m),
        B::KafkaDelta => kafka(cloud),
        B::QueueFiles => queue(cloud, m, false),
        B::Refresh => refreshes(cloud),
        B::Unavailable => return None,
    })
}
