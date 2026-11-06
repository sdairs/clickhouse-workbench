//! The HTTP request shape (pure): which URL parameters a [`QueryRequest`] is sent with.
//!
//! Always `POST /` with the SQL as the body, unmodified (so error positions map 1:1 to the
//! editor); credentials only in headers. Parameters, in order: `query_id`, `database`,
//! `default_format`, `session_id` + `session_timeout` (+ `session_check` once the session is
//! known), `param_<name>`, `wait_end_of_query=1` (statements that return no rows), `readonly=2`,
//! the [`PINNED`] output settings (`Format::Rows` only),
//! `cancel_http_readonly_queries_on_client_close=1`, `enable_http_compression=1` (non-local
//! endpoints), then the request's own `settings`, which replace a pinned value of the same name.
//!
//! With [`Plan::minimal`] (a `readonly=1` profile, where every changed setting fails with code
//! 164) only the HTTP-handler parameters are kept, plus `default_format` and the request's own
//! settings. `HttpDirect` turns it on only after a 164 *and* a minimal
//! `SELECT getSetting('readonly')` returning ≥ 1 (see `super::READONLY_CHECK_SQL`): a 164 alone
//! may be `readonly=2` refusing a write, which must keep `readonly=2`. A `readonly=1` user may still send `default_format`, `session_*` and
//! `wait_end_of_query` (checked on 26.6).

use crate::decode::WireFormat;
use crate::transport::{Format, QueryRequest};

/// Settings pinned on every `Format::Rows` request so decoding is the same on every server
/// version (raw exports get the server's own defaults).
pub const PINNED: [(&str, &str); 5] = [
    ("output_format_json_quote_denormals", "1"),
    ("output_format_json_validate_utf8", "1"),
    ("output_format_json_named_tuples_as_objects", "1"),
    ("output_format_decimal_trailing_zeros", "1"),
    ("date_time_output_format", "simple"),
];

/// How long an idle session is kept by the server, in seconds.
pub const SESSION_TIMEOUT: &str = "600";

/// What the request depends on beyond the [`QueryRequest`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    /// The row format to ask for (from the server's `Caps`).
    pub wire: WireFormat,
    /// Ask for a compressed response (non-local endpoints).
    pub compress: bool,
    /// The session already exists on the server (`session_check=1`).
    pub session_known: bool,
    /// No optional settings (a `readonly=1` profile).
    pub minimal: bool,
}

/// The URL parameters for `q`, in order. Values are raw (the caller URL-encodes them).
pub fn params(q: &QueryRequest, plan: &Plan) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut push = |k: &str, v: &str| out.push((k.to_owned(), v.to_owned()));
    push("query_id", &q.query_id);
    if let Some(db) = &q.database {
        push("database", db);
    }
    match &q.format {
        Format::Rows => push("default_format", plan.wire.name()),
        Format::Raw(f) => push("default_format", f),
    }
    if let Some(s) = &q.session {
        push("session_id", &s.0);
        push("session_timeout", SESSION_TIMEOUT);
        if plan.session_known {
            push("session_check", "1");
        }
    }
    for (k, v) in &q.params {
        push(&format!("param_{k}"), v);
    }
    if !q.kind.returns_rows() {
        // Not a setting: an HTTP-handler parameter, so it survives `minimal`.
        push("wait_end_of_query", "1");
    }
    if plan.minimal {
        set_all(&mut out, &q.settings);
        return out;
    }
    if q.readonly {
        push("readonly", "2");
    }
    if q.format == Format::Rows {
        for (k, v) in PINNED {
            push(k, v);
        }
    }
    push("cancel_http_readonly_queries_on_client_close", "1");
    if plan.compress {
        push("enable_http_compression", "1");
    }
    set_all(&mut out, &q.settings);
    out
}

/// Whether `params` asked for anything a `readonly=1` profile refuses beyond `minimal`.
pub fn has_optional(q: &QueryRequest, plan: &Plan) -> bool {
    !plan.minimal
        && params(q, plan).len()
            > params(
                q,
                &Plan {
                    minimal: true,
                    ..*plan
                },
            )
            .len()
}

fn set_all<'a>(
    out: &mut Vec<(String, String)>,
    settings: impl IntoIterator<Item = (&'a String, &'a String)>,
) {
    for (k, v) in settings {
        match out.iter_mut().find(|(n, _)| n == k) {
            Some(slot) => slot.1 = v.clone(),
            None => out.push((k.clone(), v.clone())),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::transport::SessionId;

    fn plan() -> Plan {
        Plan {
            wire: WireFormat::CompactWithProgress,
            compress: false,
            session_known: false,
            minimal: false,
        }
    }

    fn get<'a>(p: &'a [(String, String)], k: &str) -> Option<&'a str> {
        p.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str())
    }

    #[test]
    fn rows_request_pins_settings() {
        let mut q = QueryRequest::user("SELECT {n:UInt8}");
        q.params.insert("n".into(), "3".into());
        q.readonly = true;
        q.settings.insert("max_threads".into(), "1".into());
        q.settings
            .insert("date_time_output_format".into(), "iso".into());
        let p = params(&q, &plan());
        assert_eq!(p[0], ("query_id".into(), q.query_id.clone()));
        assert_eq!(
            get(&p, "default_format"),
            Some("JSONCompactEachRowWithProgress")
        );
        assert_eq!(get(&p, "param_n"), Some("3"));
        assert_eq!(get(&p, "readonly"), Some("2"));
        assert_eq!(get(&p, "output_format_json_quote_denormals"), Some("1"));
        assert_eq!(get(&p, "date_time_output_format"), Some("iso"));
        assert_eq!(
            p.iter()
                .filter(|(k, _)| k == "date_time_output_format")
                .count(),
            1
        );
        assert_eq!(get(&p, "max_threads"), Some("1"));
        assert_eq!(
            get(&p, "cancel_http_readonly_queries_on_client_close"),
            Some("1")
        );
        assert_eq!(get(&p, "wait_end_of_query"), None);
        assert_eq!(get(&p, "enable_http_compression"), None);
        assert_eq!(get(&p, "session_id"), None);
    }

    #[test]
    fn raw_writes_sessions_and_compression() {
        let mut q = QueryRequest::user("INSERT INTO t SELECT 1");
        q.format = Format::Raw("CSV".into());
        q.session = Some(SessionId("s1".into()));
        q.database = Some("db".into());
        let p = params(
            &q,
            &Plan {
                compress: true,
                session_known: true,
                ..plan()
            },
        );
        assert_eq!(get(&p, "default_format"), Some("CSV"));
        assert_eq!(get(&p, "database"), Some("db"));
        assert_eq!(get(&p, "output_format_json_quote_denormals"), None);
        assert_eq!(get(&p, "wait_end_of_query"), Some("1"));
        assert_eq!(get(&p, "enable_http_compression"), Some("1"));
        assert_eq!(get(&p, "session_id"), Some("s1"));
        assert_eq!(get(&p, "session_timeout"), Some("600"));
        assert_eq!(get(&p, "session_check"), Some("1"));
        assert_eq!(get(&p, "readonly"), None);
    }

    #[test]
    fn minimal_keeps_only_non_settings() {
        let mut q = QueryRequest::internal("SELECT 1", BTreeMap::new());
        q.session = Some(SessionId("s".into()));
        let full = plan();
        assert!(has_optional(&q, &full));
        let p = params(
            &q,
            &Plan {
                minimal: true,
                ..full
            },
        );
        let names: Vec<&str> = p.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            names,
            [
                "query_id",
                "default_format",
                "session_id",
                "session_timeout"
            ]
        );
        assert!(!has_optional(
            &q,
            &Plan {
                minimal: true,
                ..full
            }
        ));
    }
}
