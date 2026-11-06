//! Evaluating a [`Check`] on a getter's JSON, and sorting a poll's errors into "keep polling" and
//! "stop" (WB-010 situation table). Branches on `error.code` and the error variant only, never on
//! message text (contract rule 4).

use serde_json::Value;
use wb_chctl::ChctlError;

use super::spec::{Check, NotFound};

/// chctl codes a poll rides out with backoff (Cloud `transport`, `timeout`, `rate_limited`,
/// `http_5xx`).
pub const TRANSIENT_CODES: [&str; 4] = ["transport", "timeout", "rate_limited", "http_5xx"];
/// chctl's code for a getter whose resource is gone.
pub const NOT_FOUND: &str = "resource_not_found";

/// What one poll's JSON says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The value is in `done` (or the resource is gone and that is the goal).
    Done(String),
    /// The value is in `failed` (or the resource is gone and that fails).
    Failed(String),
    /// Anything else: poll again. Carries the value seen, `None` when the pointer is missing.
    Pending(Option<String>),
}

/// The value a pointer names, as text: strings as they are, other JSON values by their JSON.
fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// What `c` says about `json`.
pub fn evaluate(c: &Check, json: &Value) -> Verdict {
    let base = match &c.select {
        None => Some(json),
        Some(sel) => json
            .pointer(&sel.array_pointer)
            .and_then(Value::as_array)
            .and_then(|items| {
                items
                    .iter()
                    .find(|e| e.get(&sel.key).map(text).as_deref() == Some(sel.equals.as_str()))
            }),
    };
    let Some(base) = base else {
        return not_found(c);
    };
    let Some(value) = base.pointer(&c.pointer).map(text) else {
        return Verdict::Pending(None);
    };
    if c.done.contains(&value) {
        Verdict::Done(value)
    } else if c.failed.contains(&value) {
        Verdict::Failed(value)
    } else {
        Verdict::Pending(Some(value))
    }
}

/// The resource is gone: done or failed, per the check.
pub fn not_found(c: &Check) -> Verdict {
    let gone = "not found".to_owned();
    match c.not_found {
        NotFound::Done => Verdict::Done(gone),
        NotFound::Failed => Verdict::Failed(gone),
    }
}

/// How a failed poll is handled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PollError {
    /// Keep polling with backoff; this many in a row gives `Unknown`.
    Transient(String),
    /// The getter's resource is gone.
    NotFound,
    /// Credentials missing or rejected (exit 4).
    Auth,
    /// Anything else: stop, state unknown.
    Other(String),
}

/// Sorts a poll's error.
pub fn classify(e: &ChctlError) -> PollError {
    match e {
        ChctlError::Runtime { code, .. } if TRANSIENT_CODES.contains(&code.as_str()) => {
            PollError::Transient(code.clone())
        }
        ChctlError::Runtime { code, .. } if code == NOT_FOUND => PollError::NotFound,
        ChctlError::Timeout => PollError::Transient("timeout".to_owned()),
        ChctlError::Crashed { .. } => PollError::Transient("crashed".to_owned()),
        ChctlError::AuthRequired { .. } => PollError::Auth,
        other => PollError::Other(crate::inventory::error_code(other)),
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use serde_json::json;

    use super::super::spec::Select;
    use super::*;

    #[test]
    fn state_checks() {
        let c = Check::state(&["running"], &["failed"]);
        assert_eq!(
            evaluate(&c, &json!({"state": "running"})),
            Verdict::Done("running".into())
        );
        assert_eq!(
            evaluate(&c, &json!({"state": "failed"})),
            Verdict::Failed("failed".into())
        );
        assert_eq!(
            evaluate(&c, &json!({"state": "starting"})),
            Verdict::Pending(Some("starting".into()))
        );
        assert_eq!(evaluate(&c, &json!({})), Verdict::Pending(None));
    }

    #[test]
    fn select_picks_by_name_and_missing_follows_not_found() {
        let mut c = Check {
            pointer: "/running".into(),
            done: vec!["true".into()],
            select: Some(Select {
                array_pointer: "/servers".into(),
                key: "name".into(),
                equals: "dev".into(),
            }),
            ..Check::default()
        };
        let list = json!({"servers": [{"name": "default", "running": false}, {"name": "dev", "running": true}]});
        assert_eq!(evaluate(&c, &list), Verdict::Done("true".into()));
        let gone = json!({"servers": [{"name": "default", "running": true}]});
        assert!(matches!(evaluate(&c, &gone), Verdict::Failed(_)));
        c.not_found = NotFound::Done;
        assert!(matches!(evaluate(&c, &gone), Verdict::Done(_)));
    }

    #[test]
    fn errors_sort_by_code_and_variant() {
        let rt = |code: &str| ChctlError::Runtime {
            code: code.into(),
            message: "m".into(),
            details: None,
            raw: Value::Null,
        };
        for code in TRANSIENT_CODES {
            assert_eq!(classify(&rt(code)), PollError::Transient(code.into()));
        }
        assert_eq!(classify(&rt(NOT_FOUND)), PollError::NotFound);
        assert_eq!(
            classify(&ChctlError::Timeout),
            PollError::Transient("timeout".into())
        );
        assert!(matches!(classify(&rt("http_4xx")), PollError::Other(_)));
        let auth = ChctlError::AuthRequired {
            code: "auth_required".into(),
            message: String::new(),
        };
        assert_eq!(classify(&auth), PollError::Auth);
    }
}
