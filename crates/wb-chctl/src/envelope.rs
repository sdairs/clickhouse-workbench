//! chctl's JSON error envelope on stderr: `{"error":{"code","message",…}}`.
//!
//! chctl pretty-prints it, and debug or progress lines can precede it, so stderr as a whole is not
//! one JSON document. Branch on `code` only, never on message text.

use serde_json::Value;

/// The `error` object of an envelope.
#[derive(Clone, Debug, PartialEq)]
pub struct ErrorEnvelope {
    pub code: String,
    pub message: String,
    pub details: Option<String>,
    pub command: Option<String>,
    pub guidance: Vec<Guidance>,
    pub project_scope: Option<Value>,
}

/// One recovery hint. A `command` renders as a button only if it is on the app's safe-read allowlist.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Guidance {
    pub action: Option<String>,
    pub message: Option<String>,
    pub command: Option<String>,
}

fn str_field(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(str::to_owned)
}

impl ErrorEnvelope {
    /// Reads an envelope from the whole `{"error":{…}}` object (or the inner `error` object).
    /// `None` unless `code` and `message` are strings.
    pub fn from_raw(raw: &Value) -> Option<Self> {
        let err = match raw.get("error") {
            Some(e) if e.is_object() => e,
            _ => raw,
        };
        let code = str_field(err, "code")?;
        let message = str_field(err, "message")?;
        let guidance = err
            .get("guidance")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter(|g| g.is_object())
                    .map(|g| Guidance {
                        action: str_field(g, "action"),
                        message: str_field(g, "message"),
                        command: str_field(g, "command"),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(Self {
            code,
            message,
            details: str_field(err, "details"),
            command: str_field(err, "command"),
            guidance,
            project_scope: err.get("project_scope").filter(|v| !v.is_null()).cloned(),
        })
    }

    /// The last envelope in `stderr` and the whole JSON object it came from.
    ///
    /// Candidates are single lines that parse as an envelope, and balanced `{…}` blocks that open
    /// at the start of a line (pretty-printed output); the one that ends last wins.
    pub fn parse_stderr(stderr: &str) -> Option<(Self, Value)> {
        let mut best: Option<(usize, Self, Value)> = None;
        let mut consider = |end: usize, text: &str| {
            if best.as_ref().is_some_and(|(e, _, _)| *e >= end) {
                return;
            }
            let Ok(value) = serde_json::from_str::<Value>(text) else {
                return;
            };
            if !value.get("error").is_some_and(Value::is_object) {
                return;
            }
            if let Some(env) = Self::from_raw(&value) {
                best = Some((end, env, value));
            }
        };

        let mut line_start = 0;
        for line in stderr.split_inclusive('\n') {
            let trimmed = line.trim_start();
            let open = line_start + (line.len() - trimmed.len());
            if trimmed.starts_with('{') {
                let line_end = line_start + line.trim_end().len();
                consider(line_end, &stderr[open..line_end]);
                if let Some(close) = balanced_end(stderr, open) {
                    consider(close + 1, &stderr[open..=close]);
                }
            }
            line_start += line.len();
        }
        best.map(|(_, env, value)| (env, value))
    }
}

/// Index of the `}` closing the `{` at `open`, skipping braces inside JSON strings.
fn balanced_end(s: &str, open: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 0usize;
    let mut in_str = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate().skip(open) {
        if in_str {
            match b {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => in_str = false,
                _ => {}
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'{' => depth += 1,
            b'}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        let path = format!(
            "{}/../../fixtures/chctl/errors/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    #[test]
    fn envelope_alone() {
        let (env, raw) =
            ErrorEnvelope::parse_stderr(r#"{"error":{"code":"server_not_found","message":"m"}}"#)
                .expect("envelope");
        assert_eq!(env.code, "server_not_found");
        assert_eq!(env.message, "m");
        assert_eq!(env.details, None);
        assert!(env.guidance.is_empty());
        assert_eq!(raw["error"]["code"], "server_not_found");
    }

    #[test]
    fn debug_lines_then_envelope() {
        let s = "DEBUG resolving {project}\nprogress: 50%\n{\"error\":{\"code\":\"io\",\"message\":\"m\",\"details\":\"d\"}}\n";
        let (env, _) = ErrorEnvelope::parse_stderr(s).expect("envelope");
        assert_eq!(env.code, "io");
        assert_eq!(env.details.as_deref(), Some("d"));
    }

    #[test]
    fn pretty_printed_envelope_from_chctl() {
        // Real 0.5.0 shape: `local clickhouse dotenv nope --json` in an empty project.
        let (env, raw) =
            ErrorEnvelope::parse_stderr(&fixture("server-not-found.stderr")).expect("envelope");
        assert_eq!(env.code, "server_not_found");
        assert_eq!(
            env.command.as_deref(),
            Some("clickhousectl local clickhouse list")
        );
        assert!(raw["error"].is_object());
    }

    #[test]
    fn no_envelope() {
        assert!(ErrorEnvelope::parse_stderr("").is_none());
        assert!(ErrorEnvelope::parse_stderr("error: something broke\n").is_none());
        assert!(ErrorEnvelope::parse_stderr("{\"not\":\"an envelope\"}\n").is_none());
        assert!(
            ErrorEnvelope::parse_stderr("{\"error\":{\"code\":1,\"message\":\"m\"}}").is_none()
        );
        assert!(ErrorEnvelope::parse_stderr("{ unbalanced\n").is_none());
    }

    #[test]
    fn two_envelopes_last_wins() {
        let single = "{\"error\":{\"code\":\"first\",\"message\":\"a\"}}\n{\"error\":{\"code\":\"second\",\"message\":\"b\"}}\n";
        assert_eq!(
            ErrorEnvelope::parse_stderr(single)
                .expect("envelope")
                .0
                .code,
            "second"
        );
        let mixed = "{\"error\":{\"code\":\"first\",\"message\":\"a\"}}\n{\n  \"error\": {\n    \"code\": \"second\",\n    \"message\": \"b }\"\n  }\n}\n";
        assert_eq!(
            ErrorEnvelope::parse_stderr(mixed).expect("envelope").0.code,
            "second"
        );
        let pretty_then_single = "{\n  \"error\": {\"code\": \"first\", \"message\": \"a\"}\n}\n{\"error\":{\"code\":\"second\",\"message\":\"b\"}}";
        assert_eq!(
            ErrorEnvelope::parse_stderr(pretty_then_single)
                .expect("envelope")
                .0
                .code,
            "second"
        );
    }

    #[test]
    fn guidance_and_project_scope() {
        let (env, raw) =
            ErrorEnvelope::parse_stderr(&fixture("server-not-found-in-project.stderr"))
                .expect("envelope");
        assert_eq!(env.code, "server_not_found");
        assert_eq!(env.guidance.len(), 3);
        assert_eq!(
            env.guidance[0].action.as_deref(),
            Some("return_to_project_root")
        );
        assert_eq!(
            env.guidance[2].command.as_deref(),
            Some("clickhousectl local server list --global")
        );
        let scope = env.project_scope.expect("project_scope");
        assert_eq!(scope["kind"], "exact_current_project");
        // `raw` keeps everything, including fields the envelope type doesn't name.
        assert_eq!(raw["error"]["server"]["name"], "dev");
    }
}
