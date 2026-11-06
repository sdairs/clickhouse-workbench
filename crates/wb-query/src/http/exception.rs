//! Error mapping for `HttpDirect`: non-2xx responses and connection failures.
//!
//! A non-2xx status takes its code from `X-ClickHouse-Exception-Code` (else from the body), never
//! from the status alone. Code 516, or HTTP 401/403 without a ClickHouse code, is
//! [`QueryError::Auth`]. Code 394 (`QUERY_WAS_CANCELLED`) is `Cancelled`. Connection failures are
//! [`QueryError::Connect`] with a [`ConnectHint`] read from the error's type, never its text.

use std::error::Error as _;

use crate::error::{ConnectHint, Phase, QueryError, ServerError, parse_exception_body};
use crate::transport::ServerHeaders;

/// `AUTHENTICATION_FAILED`.
pub const AUTHENTICATION_FAILED: i32 = 516;
/// `READONLY`: a setting refused by a `readonly=1` profile, or a write refused by `readonly`.
pub const READONLY: i32 = 164;
/// `QUERY_WAS_CANCELLED`.
pub const QUERY_WAS_CANCELLED: i32 = 394;
/// `SESSION_NOT_FOUND`.
pub const SESSION_NOT_FOUND: i32 = 372;
/// `SESSION_IS_LOCKED`.
pub const SESSION_IS_LOCKED: i32 = 373;

/// Which kind of endpoint a connection error came from (for the hint).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Site {
    Local,
    Cloud,
    Remote,
}

/// The error for a non-2xx response with this status, headers and body.
pub fn status_error(status: u16, headers: &ServerHeaders, body: &str) -> QueryError {
    let parsed = parse_exception_body(body, headers.exception_tag.as_deref());
    let code = headers
        .exception_code
        .or_else(|| parsed.as_ref().map(|e| e.code));
    let message = || {
        parsed
            .as_ref()
            .map_or_else(|| body.trim().to_owned(), |e| e.message.clone())
    };
    match code {
        Some(AUTHENTICATION_FAILED) => QueryError::Auth { message: message() },
        None if status == 401 || status == 403 => QueryError::Auth { message: message() },
        Some(QUERY_WAS_CANCELLED) => QueryError::Cancelled {
            may_complete: false,
        },
        _ => {
            let code = code.unwrap_or(0);
            let e = match parsed {
                Some(e) => ServerError { code, ..e },
                None => ServerError {
                    code,
                    name: None,
                    message: if body.trim().is_empty() {
                        format!("HTTP {status}")
                    } else {
                        body.trim().to_owned()
                    },
                    position: None,
                    during: Phase::BeforeRows,
                    raw: body.trim().to_owned(),
                },
            };
            QueryError::Server(ServerError {
                during: Phase::BeforeRows,
                ..e
            })
        }
    }
}

/// The server code of an error, if it is a server error.
pub fn code(e: &QueryError) -> Option<i32> {
    match e {
        QueryError::Server(s) => Some(s.code),
        _ => None,
    }
}

/// Map a failed request (no response head) to `Connect` / `Timeout`.
pub fn transport_error(e: &reqwest::Error, site: Site) -> QueryError {
    let message = message(e);
    if is_untrusted_cert(e) {
        return QueryError::Connect {
            message,
            hint: ConnectHint::TlsUntrusted,
        };
    }
    if e.is_connect() || e.is_timeout() {
        let hint = match (site, io_kind(e), e.is_timeout()) {
            (Site::Local, Some(std::io::ErrorKind::ConnectionRefused), _) => {
                ConnectHint::LocalNotListening
            }
            (Site::Cloud, Some(std::io::ErrorKind::TimedOut), _) | (Site::Cloud, _, true) => {
                ConnectHint::CloudIpAccessList
            }
            _ => ConnectHint::None,
        };
        if e.is_timeout() && !e.is_connect() {
            return QueryError::Timeout;
        }
        return QueryError::Connect { message, hint };
    }
    QueryError::Connect {
        message,
        hint: ConnectHint::None,
    }
}

/// The error's message without the URL (it holds a hostname), ending with the root cause.
fn message(e: &reqwest::Error) -> String {
    let mut cause = None;
    let mut src = e.source();
    while let Some(s) = src {
        cause = Some(s.to_string());
        src = s.source();
    }
    let head = if e.is_connect() {
        "connection failed"
    } else if e.is_timeout() {
        "timed out"
    } else if e.is_body() {
        "response body failed"
    } else {
        "request failed"
    };
    match cause {
        Some(cause) => format!("{head}: {cause}"),
        None => head.to_owned(),
    }
}

fn io_kind(e: &reqwest::Error) -> Option<std::io::ErrorKind> {
    let mut src = e.source();
    while let Some(s) = src {
        if let Some(io) = s.downcast_ref::<std::io::Error>() {
            return Some(io.kind());
        }
        src = s.source();
    }
    None
}

fn is_untrusted_cert(e: &reqwest::Error) -> bool {
    let mut src = e.source();
    while let Some(s) = src {
        if let Some(r) = s.downcast_ref::<rustls::Error>() {
            return matches!(
                r,
                rustls::Error::InvalidCertificate(_) | rustls::Error::NoCertificatesPresented
            );
        }
        if let Some(io) = s.downcast_ref::<std::io::Error>()
            && let Some(r) = io.get_ref().and_then(|i| i.downcast_ref::<rustls::Error>())
        {
            return matches!(r, rustls::Error::InvalidCertificate(_));
        }
        src = s.source();
    }
    false
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design
mod tests {
    use super::*;

    fn headers(code: Option<i32>) -> ServerHeaders {
        ServerHeaders {
            exception_code: code,
            ..ServerHeaders::default()
        }
    }

    #[test]
    fn code_comes_from_the_header_then_the_body() {
        let body = "Code: 60. DB::Exception: Unknown table expression identifier 't'. (UNKNOWN_TABLE) (version 26.9.1.1312 (official build))\n";
        let QueryError::Server(e) = status_error(404, &headers(Some(60)), body) else {
            panic!("server error");
        };
        assert_eq!((e.code, e.name.as_deref()), (60, Some("UNKNOWN_TABLE")));
        assert_eq!(e.during, Phase::BeforeRows);
        let QueryError::Server(e) = status_error(500, &headers(None), body) else {
            panic!("server error");
        };
        assert_eq!(e.code, 60);
        let QueryError::Server(e) = status_error(502, &headers(None), "Bad Gateway") else {
            panic!("server error");
        };
        assert_eq!((e.code, e.message.as_str()), (0, "Bad Gateway"));
    }

    #[test]
    fn auth_and_cancel() {
        let body = "Code: 516. DB::Exception: default: Authentication failed. (AUTHENTICATION_FAILED) (version 26.9.1.1312 (official build))";
        assert!(matches!(
            status_error(401, &headers(Some(516)), body),
            QueryError::Auth { .. }
        ));
        assert!(matches!(
            status_error(403, &headers(None), "Forbidden"),
            QueryError::Auth { .. }
        ));
        // A ClickHouse code decides, not the status.
        assert!(matches!(
            status_error(
                403,
                &headers(Some(497)),
                "Code: 497. DB::Exception: x. (ACCESS_DENIED)"
            ),
            QueryError::Server(_)
        ));
        assert_eq!(
            status_error(500, &headers(Some(394)), ""),
            QueryError::Cancelled {
                may_complete: false
            }
        );
    }
}
