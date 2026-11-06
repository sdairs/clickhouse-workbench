//! `ChctlError` and the exit-status mapping (design/01-architecture.md, contract rules).

use crate::envelope::ErrorEnvelope;
use crate::record::Outcome;
use crate::redact;

/// How a chctl invocation failed. Branch on the variant and `code`, never on message text.
#[derive(Debug, thiserror::Error)]
pub enum ChctlError {
    /// Exit 2: clap rejected the argv. A bug in the app.
    #[error("clickhousectl rejected the command line: {stderr}")]
    Usage { stderr: String },
    /// Exit 1 with chctl's envelope (or `code = "unparsed"` without one).
    #[error("{message}")]
    Runtime {
        code: String,
        message: String,
        details: Option<String>,
        raw: serde_json::Value,
    },
    /// Exit 3, or the invocation was dropped.
    #[error("cancelled")]
    Cancelled,
    /// Exit 4: credentials missing or rejected.
    #[error("{message}")]
    AuthRequired { code: String, message: String },
    #[error("could not start clickhousectl: {0}")]
    Spawn(std::io::Error),
    #[error("clickhousectl timed out")]
    Timeout,
    /// Exit 0, but stdout was not the expected JSON. `stdout` is truncated to [`DECODE_STDOUT_MAX`].
    #[error("could not read clickhousectl output: {err}")]
    Decode {
        stdout: String,
        err: serde_json::Error,
    },
    /// Any other exit status, or killed by a signal (`status = None`).
    #[error("clickhousectl exited unexpectedly ({status:?})")]
    Crashed {
        status: Option<i32>,
        stderr_tail: String,
    },
}

/// The most stdout a `Decode` error keeps.
pub const DECODE_STDOUT_MAX: usize = 64 * 1024;
/// The most stderr a `Crashed` error keeps (from the end).
pub const STDERR_TAIL_MAX: usize = 4 * 1024;
/// `Runtime.code` when exit 1 came without an envelope.
pub const UNPARSED: &str = "unparsed";
/// `AuthRequired.code` when exit 4 came without an envelope.
pub const AUTH_REQUIRED: &str = "auth_required";

impl ChctlError {
    /// The envelope's `code`, if this error has one.
    pub fn code(&self) -> Option<&str> {
        match self {
            Self::Runtime { code, .. } | Self::AuthRequired { code, .. } => Some(code),
            _ => None,
        }
    }

    /// The full envelope, for `guidance`, `command` and `project_scope`.
    pub fn envelope(&self) -> Option<ErrorEnvelope> {
        match self {
            Self::Runtime { raw, .. } => ErrorEnvelope::from_raw(raw),
            _ => None,
        }
    }

    /// A `Decode` error with `stdout` truncated.
    pub fn decode(stdout: &str, err: serde_json::Error) -> Self {
        Self::Decode {
            stdout: truncate(stdout, DECODE_STDOUT_MAX).to_owned(),
            err,
        }
    }

    /// The command-log outcome for this error.
    pub fn outcome(&self) -> Outcome {
        match self {
            Self::Usage { .. } => Outcome::Failed {
                exit: 2,
                code: None,
            },
            Self::Runtime { code, .. } => Outcome::Failed {
                exit: 1,
                code: Some(code.clone()),
            },
            Self::Cancelled => Outcome::Cancelled,
            Self::AuthRequired { code, .. } => Outcome::Failed {
                exit: 4,
                code: Some(code.clone()),
            },
            Self::Spawn(_) => Outcome::SpawnFailed,
            Self::Timeout => Outcome::TimedOut,
            Self::Decode { .. } => Outcome::Failed {
                exit: 0,
                code: Some("decode".to_owned()),
            },
            Self::Crashed { status, .. } => Outcome::Failed {
                exit: status.unwrap_or(-1),
                code: None,
            },
        }
    }
}

/// Maps a finished process to `Ok(())` or its error (the exit table in WB-004).
/// `code = None` means the process was killed by a signal.
pub fn map_exit(code: Option<i32>, stderr: &str) -> Result<(), ChctlError> {
    match code {
        Some(0) => Ok(()),
        Some(1) => Err(match ErrorEnvelope::parse_stderr(stderr) {
            Some((env, raw)) => ChctlError::Runtime {
                code: env.code,
                message: env.message,
                details: env.details,
                raw,
            },
            None => ChctlError::Runtime {
                code: UNPARSED.to_owned(),
                message: last_line(stderr),
                details: None,
                raw: serde_json::Value::Null,
            },
        }),
        Some(2) => {
            let stderr = redact::text(stderr);
            tracing::error!(%stderr, "clickhousectl usage error: the app built a bad command line");
            Err(ChctlError::Usage { stderr })
        }
        Some(3) => Err(ChctlError::Cancelled),
        Some(4) => Err(match ErrorEnvelope::parse_stderr(stderr) {
            Some((env, _)) => ChctlError::AuthRequired {
                code: env.code,
                message: env.message,
            },
            None => ChctlError::AuthRequired {
                code: AUTH_REQUIRED.to_owned(),
                message: last_line(stderr),
            },
        }),
        status => Err(ChctlError::Crashed {
            status,
            stderr_tail: redact::text(tail(stderr, STDERR_TAIL_MAX)),
        }),
    }
}

/// The last non-empty stderr line, redacted.
fn last_line(stderr: &str) -> String {
    redact::text(
        stderr
            .lines()
            .rev()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or(""),
    )
}

/// The first `max` bytes of `s`, cut at a char boundary.
pub(crate) fn truncate(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// The last `max` bytes of `s`, cut at a char boundary.
fn tail(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut start = s.len() - max;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn exit_one_without_envelope_is_unparsed_last_line() {
        match map_exit(Some(1), "first\nthe password=p failed\n\n") {
            Err(ChctlError::Runtime { code, message, .. }) => {
                assert_eq!(code, UNPARSED);
                assert_eq!(message, "the password=<redacted> failed");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn exit_four_defaults_code() {
        match map_exit(Some(4), "Not logged in\n") {
            Err(ChctlError::AuthRequired { code, message }) => {
                assert_eq!(code, AUTH_REQUIRED);
                assert_eq!(message, "Not logged in");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn truncation_respects_char_boundaries() {
        let s = "é".repeat(10);
        assert_eq!(truncate(&s, 3), "é");
        assert_eq!(tail(&s, 3), "é");
        assert_eq!(truncate("ab", 5), "ab");
    }
}
