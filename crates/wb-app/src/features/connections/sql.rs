//! The Connections tab's statements (WB-037 "Data and commands"), pure: Live from
//! `system.processes`, the `query_log` probe and the Last N hours aggregation, and the kill. On
//! Cloud the tables are read through `clusterAllReplicas('default', …)` and Live adds the replica.
//!
//! Every request is the app's own (`/* chwb:connections */`, WB-024's tag) and, where the
//! transport takes settings, also carries `log_comment = 'chwb:connections'`, so Live can hide
//! it. The kill is the statement WB-024 uses for cancel; over a transport without query
//! parameters (`ChctlQueryApi`) the id is inlined with `wb_query::lex::quote_string`.

use std::collections::BTreeMap;

use wb_query::cancel::{KillMode, kill_sql};
use wb_query::lex::quote_string;
use wb_query::transport::{Caps, QueryRequest};

/// The tag every request carries (`/* chwb:connections */`).
pub const TAG: &str = "connections";
/// The `log_comment` setting where the transport takes settings.
pub const LOG_COMMENT: &str = "chwb:connections";

/// Rows Live keeps.
pub const LIVE_LIMIT: usize = 500;
/// Groups Last N hours keeps.
pub const HISTORY_LIMIT: usize = 2000;

const LIVE_LOCAL: &str = "SELECT query_id, user, client_name, http_user_agent, interface, toString(address) AS address, client_hostname,
       elapsed, read_rows, read_bytes, memory_usage, query_kind, substring(query, 1, 4000) AS query,
       is_cancelled, current_database, Settings['log_comment'] AS log_comment
FROM system.processes
WHERE is_initial_query
ORDER BY elapsed DESC
LIMIT 500";

const LIVE_CLOUD: &str = "SELECT query_id, user, client_name, http_user_agent, interface, toString(address) AS address, client_hostname,
       elapsed, read_rows, read_bytes, memory_usage, query_kind, substring(query, 1, 4000) AS query,
       is_cancelled, current_database, Settings['log_comment'] AS log_comment, hostName() AS replica
FROM clusterAllReplicas('default', system.processes)
WHERE is_initial_query
ORDER BY elapsed DESC
LIMIT 500";

/// Whether `system.query_log` exists (it is off on some servers).
pub const PROBE_SQL: &str =
    "SELECT count() FROM system.tables WHERE database = 'system' AND name = 'query_log'";

const HISTORY: &str = "SELECT user, client_name, http_user_agent, interface, toString(initial_address) AS address, client_hostname,
       count() AS queries,
       countIf(type IN ('ExceptionBeforeStart', 'ExceptionWhileProcessing')) AS errors,
       sum(read_bytes) AS read_bytes, sum(written_rows) AS written_rows, sum(query_duration_ms) AS total_duration_ms,
       min(event_time) AS first_seen, max(event_time) AS last_seen,
       groupUniqArray(8)(query_kind) AS query_kinds,
       groupUniqArrayArray(20)(tables) AS tables
FROM {table}
WHERE event_date >= toDate(now() - toIntervalHour({h})) AND event_time >= now() - toIntervalHour({h})
  AND type != 'QueryStart' AND is_initial_query
  AND NOT startsWith(log_comment, 'chwb:') AND NOT startsWith(query, '/* chwb:')
GROUP BY user, client_name, http_user_agent, interface, address, client_hostname
ORDER BY last_seen DESC, queries DESC
LIMIT 2000";

/// The `system.processes` read.
pub fn live_sql(cloud: bool) -> &'static str {
    if cloud { LIVE_CLOUD } else { LIVE_LOCAL }
}

/// The Last N hours aggregation over the last `hours` hours.
pub fn history_sql(cloud: bool, hours: u32) -> String {
    let table = if cloud {
        "clusterAllReplicas('default', system.query_log)"
    } else {
        "system.query_log"
    };
    HISTORY
        .replace("{table}", table)
        .replace("{h}", &hours.to_string())
}

/// The kill statement: `KILL QUERY [ON CLUSTER default] WHERE query_id = … ASYNC`, with a
/// `{qid:String}` parameter, or the id inlined when the transport has no parameters.
pub fn kill_statement(
    cloud: bool,
    query_id: &str,
    params: bool,
) -> (String, BTreeMap<String, String>) {
    let sql = kill_sql(cloud, KillMode::Async);
    if params {
        (
            sql,
            BTreeMap::from([("qid".to_owned(), query_id.to_owned())]),
        )
    } else {
        (
            sql.replace("{qid:String}", &quote_string(query_id)),
            BTreeMap::new(),
        )
    }
}

/// An app read for `caps`: tagged, sessionless, read-only, with `log_comment` where settings
/// reach the server.
pub fn read_request(sql: impl Into<String>, caps: &Caps, max_rows: usize) -> QueryRequest {
    let mut q = QueryRequest::internal(sql, BTreeMap::new()).tag(TAG);
    q.max_rows = max_rows;
    if caps.settings {
        q.settings
            .insert("log_comment".to_owned(), LOG_COMMENT.to_owned());
    }
    q
}

/// The kill as a request: not read-only (a kill is not a read), tagged, the same transport.
pub fn kill_request(cloud: bool, query_id: &str, caps: &Caps) -> QueryRequest {
    let (sql, params) = kill_statement(cloud, query_id, caps.params);
    let mut q = QueryRequest::internal(sql, params).tag(TAG);
    q.readonly = false;
    if caps.settings {
        q.settings
            .insert("log_comment".to_owned(), LOG_COMMENT.to_owned());
    }
    q
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_statements_are_exact() {
        assert_eq!(
            live_sql(false),
            "SELECT query_id, user, client_name, http_user_agent, interface, toString(address) AS address, client_hostname,\n       elapsed, read_rows, read_bytes, memory_usage, query_kind, substring(query, 1, 4000) AS query,\n       is_cancelled, current_database, Settings['log_comment'] AS log_comment\nFROM system.processes\nWHERE is_initial_query\nORDER BY elapsed DESC\nLIMIT 500"
        );
        assert_eq!(
            live_sql(true),
            "SELECT query_id, user, client_name, http_user_agent, interface, toString(address) AS address, client_hostname,\n       elapsed, read_rows, read_bytes, memory_usage, query_kind, substring(query, 1, 4000) AS query,\n       is_cancelled, current_database, Settings['log_comment'] AS log_comment, hostName() AS replica\nFROM clusterAllReplicas('default', system.processes)\nWHERE is_initial_query\nORDER BY elapsed DESC\nLIMIT 500"
        );
    }

    #[test]
    fn history_statements_are_exact() {
        let body = |table: &str, h: &str| {
            format!(
                "SELECT user, client_name, http_user_agent, interface, toString(initial_address) AS address, client_hostname,\n       count() AS queries,\n       countIf(type IN ('ExceptionBeforeStart', 'ExceptionWhileProcessing')) AS errors,\n       sum(read_bytes) AS read_bytes, sum(written_rows) AS written_rows, sum(query_duration_ms) AS total_duration_ms,\n       min(event_time) AS first_seen, max(event_time) AS last_seen,\n       groupUniqArray(8)(query_kind) AS query_kinds,\n       groupUniqArrayArray(20)(tables) AS tables\nFROM {table}\nWHERE event_date >= toDate(now() - toIntervalHour({h})) AND event_time >= now() - toIntervalHour({h})\n  AND type != 'QueryStart' AND is_initial_query\n  AND NOT startsWith(log_comment, 'chwb:') AND NOT startsWith(query, '/* chwb:')\nGROUP BY user, client_name, http_user_agent, interface, address, client_hostname\nORDER BY last_seen DESC, queries DESC\nLIMIT 2000"
            )
        };
        assert_eq!(history_sql(false, 24), body("system.query_log", "24"));
        assert_eq!(
            history_sql(true, 168),
            body("clusterAllReplicas('default', system.query_log)", "168")
        );
        assert_eq!(
            PROBE_SQL,
            "SELECT count() FROM system.tables WHERE database = 'system' AND name = 'query_log'"
        );
    }

    #[test]
    fn kill_statements_quote_the_id() {
        let (sql, p) = kill_statement(false, "q-1", true);
        assert_eq!(sql, "KILL QUERY WHERE query_id = {qid:String} ASYNC");
        assert_eq!(p.get("qid").map(String::as_str), Some("q-1"));
        let (sql, p) = kill_statement(true, "q-1", true);
        assert_eq!(
            sql,
            "KILL QUERY ON CLUSTER default WHERE query_id = {qid:String} ASYNC"
        );
        assert_eq!(p.len(), 1);
        // Over the Query API (no parameters) the id is inlined, quotes and backslashes escaped.
        let (sql, p) = kill_statement(true, "it's\\x", false);
        assert_eq!(
            sql,
            "KILL QUERY ON CLUSTER default WHERE query_id = 'it\\'s\\\\x' ASYNC"
        );
        assert!(p.is_empty());
        let q = kill_request(true, "it's", &Caps::QUERY_API);
        assert!(!q.readonly);
        assert!(
            q.wire_sql()
                .starts_with("/* chwb:connections */ KILL QUERY")
        );
        assert!(q.settings.is_empty());
    }

    #[test]
    fn reads_carry_the_tag_and_log_comment_only_where_settings_reach() {
        let q = read_request(live_sql(false), &Caps::HTTP, LIVE_LIMIT);
        assert!(q.readonly && q.session.is_none());
        assert!(
            q.wire_sql()
                .starts_with("/* chwb:connections */ SELECT query_id")
        );
        assert_eq!(
            q.settings.get("log_comment").map(String::as_str),
            Some("chwb:connections")
        );
        let q = read_request(PROBE_SQL, &Caps::QUERY_API, 1);
        assert!(q.settings.is_empty());
    }
}
