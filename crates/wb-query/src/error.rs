//! Query errors and the ClickHouse exception parser.
//!
//! The server's text form is
//! `Code: 62. DB::Exception: <message>. (SYNTAX_ERROR) (version 26.9.1.1312 (official build))`.
//! Positions (`failed at position 21 ('2') (line 2, col 11)`) count **1-based bytes** of the
//! query the server received; [`ErrorPosition::byte`] is 0-based.
//!
//! A body can carry the exception in four framings, all recognised by [`parse_exception_body`]
//! (captured in `fixtures/http/{24.10,26.9}/midstream-*.json`):
//! plain text; the tagged `__exception__` block (with `X-ClickHouse-Exception-Tag`, 26.9's
//! default); `{"exception":"…"}` in `…WithProgress`; and a one-string row `["Code: …"]` in the
//! compact formats when `http_write_exception_in_output_format=1` (24.10's default).

use std::fmt;

/// Why a query did not produce (all of) its result.
///
/// `PartialEq` is by hand: `Chctl` errors compare by their command-log outcome and message,
/// because `ChctlError` holds `io::Error`s and has no equality of its own.
#[derive(Debug)]
pub enum QueryError {
    /// The server rejected or aborted the query.
    Server(ServerError),
    /// Authentication failed (code 516, or HTTP 401/403 without a ClickHouse code; chctl exit 4).
    Auth {
        message: String,
    },
    /// The connection could not be made.
    Connect {
        message: String,
        hint: ConnectHint,
    },
    Timeout,
    /// The query was cancelled. `may_complete` when the server may still finish it (Query API).
    Cancelled {
        may_complete: bool,
    },
    /// The body ended inside a row with no exception text.
    Truncated {
        rows: usize,
    },
    /// The body could not be decoded at this 1-based body line.
    Decode {
        line: u64,
        message: String,
    },
    /// `ChctlQueryApi` (WB-024-c): clickhousectl itself failed and no ClickHouse code was found
    /// in its stderr or stdout. Until CHG-07 an exit 1 here is `Runtime { code: "unparsed" }`.
    Chctl(wb_chctl::ChctlError),
}

impl PartialEq for QueryError {
    fn eq(&self, other: &Self) -> bool {
        use QueryError as E;
        match (self, other) {
            (E::Server(a), E::Server(b)) => a == b,
            (E::Auth { message: a }, E::Auth { message: b }) => a == b,
            (
                E::Connect {
                    message: a,
                    hint: ha,
                },
                E::Connect {
                    message: b,
                    hint: hb,
                },
            ) => a == b && ha == hb,
            (E::Timeout, E::Timeout) => true,
            (E::Cancelled { may_complete: a }, E::Cancelled { may_complete: b }) => a == b,
            (E::Truncated { rows: a }, E::Truncated { rows: b }) => a == b,
            (
                E::Decode {
                    line: la,
                    message: a,
                },
                E::Decode {
                    line: lb,
                    message: b,
                },
            ) => la == lb && a == b,
            (E::Chctl(a), E::Chctl(b)) => {
                a.outcome() == b.outcome() && a.to_string() == b.to_string()
            }
            _ => false,
        }
    }
}

/// Why a target cannot be given a transport (`ConnectionResolver::resolve`, WB-024-b), so the
/// UI (WB-025) can say what fixes it before any query runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolveError {
    /// Not running, stopped, or no HTTP port yet; the status names the fix (start, wait, …).
    NotReady(wb_core::Status),
    /// No transport for this kind of target (Postgres until `PsqlTransport`).
    Unsupported,
}

impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use wb_core::Status as S;
        match self {
            ResolveError::Unsupported => {
                f.write_str("queries are not supported on this target yet")
            }
            ResolveError::NotReady(s) => f.write_str(match s {
                S::Stopped => "stopped: start it to run queries",
                S::Starting | S::Awaking | S::Provisioning => {
                    "starting: wait until it is running to run queries"
                }
                S::Stopping => "stopping: start it again to run queries",
                S::Idle => "idle: the first query wakes it",
                S::Degraded | S::Failed => "failed: check its status before running queries",
                S::Unreachable => "unreachable: refresh to check it again",
                S::Unknown => "status unknown: refresh to check it",
                S::Running => "running, but no query endpoint is known yet: refresh",
            }),
        }
    }
}

impl std::error::Error for ResolveError {}

/// A guess at why a connection failed, for the hint the UI shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectHint {
    None,
    /// Connection refused on a local port: the server is not running there.
    LocalNotListening,
    /// TCP timed out on a Cloud endpoint: probably the IP access list.
    CloudIpAccessList,
    /// The TLS handshake failed: an untrusted certificate.
    TlsUntrusted,
}

/// A ClickHouse exception.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerError {
    pub code: i32,
    /// The upper-case name, e.g. `SYNTAX_ERROR`.
    pub name: Option<String>,
    pub message: String,
    pub position: Option<ErrorPosition>,
    pub during: Phase,
    /// The exception text as the server sent it (trimmed).
    pub raw: String,
}

/// Where in the query an error points.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ErrorPosition {
    /// 0-based byte offset into the query the caller wrote.
    pub byte: usize,
    /// 1-based line and column, as the server gave them.
    pub line: Option<u32>,
    pub col: Option<u32>,
}

/// When an error happened relative to the result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    BeforeRows,
    /// After this many rows were decoded (they are kept).
    AfterRows(usize),
}

impl ServerError {
    /// Move the position back by `shift` bytes on line 1 (for the `/* chwb:… */` marker, which
    /// has no newline). A position inside the marker is dropped.
    pub fn unshift(mut self, shift: usize) -> Self {
        if shift == 0 {
            return self;
        }
        self.position = self.position.and_then(|mut p| {
            p.byte = p.byte.checked_sub(shift)?;
            if p.line == Some(1) {
                p.col = p
                    .col
                    .and_then(|c| c.checked_sub(u32::try_from(shift).ok()?));
            }
            Some(p)
        });
        self
    }
}

impl fmt::Display for ServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.name {
            Some(n) => write!(f, "Code {} ({n}): {}", self.code, self.message),
            None => write!(f, "Code {}: {}", self.code, self.message),
        }
    }
}

impl fmt::Display for QueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            QueryError::Server(e) => e.fmt(f),
            QueryError::Auth { message } => write!(f, "authentication failed: {message}"),
            QueryError::Connect { message, .. } => write!(f, "cannot connect: {message}"),
            QueryError::Timeout => f.write_str("timed out"),
            QueryError::Cancelled { may_complete: true } => {
                f.write_str("cancelled (the query may still complete on the server)")
            }
            QueryError::Cancelled {
                may_complete: false,
            } => f.write_str("cancelled"),
            QueryError::Truncated { rows } => {
                write!(f, "the response ended early after {rows} rows")
            }
            QueryError::Decode { line, message } => {
                write!(f, "cannot decode line {line} of the response: {message}")
            }
            QueryError::Chctl(e) => write!(f, "clickhousectl: {e}"),
        }
    }
}

impl std::error::Error for QueryError {}
impl std::error::Error for ServerError {}

/// Parse ClickHouse's exception text. Leading text before `Code: ` is skipped; `None` when there
/// is no `Code: <n>.`.
pub fn parse_exception(text: &str) -> Option<ServerError> {
    let start = find_code(text)?;
    let raw = text[start..].trim();
    let after = &raw["Code: ".len()..];
    let digits = after.bytes().take_while(u8::is_ascii_digit).count();
    let code: i32 = after[..digits].parse().ok()?;
    let mut body = after[digits..].strip_prefix('.')?.trim_start();
    for prefix in ["e.displayText() = ", "DB::Exception: "] {
        body = body.strip_prefix(prefix).unwrap_or(body);
    }
    let (message, name) = split_name(body);
    let position = parse_position(message);
    Some(ServerError {
        code,
        name,
        message: message.to_string(),
        position,
        during: Phase::BeforeRows,
        raw: raw.to_string(),
    })
}

/// The first `Code: <digit>` in `text`.
fn find_code(text: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(i) = text[from..].find("Code: ") {
        let at = from + i;
        if text[at + 6..].starts_with(|c: char| c.is_ascii_digit()) {
            return Some(at);
        }
        from = at + 6;
    }
    None
}

/// Split `<message>. (NAME) (version …)` into the message (without the trailing ` (NAME)`) and
/// the name: the last `(UPPER_CASE)` before ` (version`.
fn split_name(body: &str) -> (&str, Option<String>) {
    let head = match body.rfind(" (version ") {
        Some(i) => &body[..i],
        None => body,
    };
    let head = head.trim_end();
    if let Some(inner) = head.strip_suffix(')')
        && let Some(open) = inner.rfind('(')
    {
        let name = &inner[open + 1..];
        if !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        {
            return (inner[..open].trim_end(), Some(name.to_string()));
        }
    }
    (head, None)
}

fn number_at(s: &str) -> Option<(u64, &str)> {
    let n = s.bytes().take_while(u8::is_ascii_digit).count();
    Some((s[..n].parse().ok()?, &s[n..]))
}

fn parse_position(message: &str) -> Option<ErrorPosition> {
    const AT: &str = "failed at position ";
    let i = message.find(AT)?;
    let (pos, rest) = number_at(&message[i + AT.len()..])?;
    let byte = usize::try_from(pos.saturating_sub(1)).ok()?;
    // ` (token) (line L, col C)`: the token may hold anything, so look for the line/col group
    // within a short window after the position.
    let window = &rest[..floor_char_boundary(rest, 256)];
    let (line, col) = window
        .match_indices("(line ")
        .find_map(|(j, _)| {
            let (l, r) = number_at(&window[j + 6..])?;
            let (c, r) = number_at(r.strip_prefix(", col ")?)?;
            r.starts_with(')')
                .then(|| (u32::try_from(l).ok(), u32::try_from(c).ok()))
        })
        .unwrap_or((None, None));
    Some(ErrorPosition { byte, line, col })
}

fn floor_char_boundary(s: &str, max: usize) -> usize {
    let mut i = max.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// The text of the exception in a tagged block
/// `\r\n__exception__\r\n<tag>\r\n<message>\n<len> <tag>\r\n__exception__\r\n`, if `body`
/// contains one (for `tag` when given, else any tag).
pub fn tagged_exception<'a>(body: &'a str, tag: Option<&str>) -> Option<&'a str> {
    const MARK: &str = "__exception__\r\n";
    let mut from = 0;
    while let Some(i) = body[from..].find(MARK) {
        let after = from + i + MARK.len();
        from = after;
        let rest = &body[after..];
        let Some(eol) = rest.find("\r\n") else {
            continue;
        };
        let found = &rest[..eol];
        if tag.is_some_and(|t| t != found) || found.is_empty() || found.contains(' ') {
            continue;
        }
        let msg = &rest[eol + 2..];
        // The trailer `<len> <tag>\r\n__exception__`; the message ends before it.
        let trailer = format!(" {found}\r\n__exception__");
        let end = msg
            .rfind(&trailer)
            .map_or(msg.len(), |t| msg[..t].rfind('\n').unwrap_or(t));
        return Some(msg[..end].trim_end());
    }
    None
}

/// Find an exception anywhere in a response body, in any of the four framings.
pub fn parse_exception_body(body: &str, tag: Option<&str>) -> Option<ServerError> {
    if let Some(text) = tagged_exception(body, tag) {
        return parse_exception(text);
    }
    for line in body.lines() {
        let line = line.trim();
        if let Some(text) = in_format_exception(line) {
            return parse_exception(&text);
        }
    }
    parse_exception(body)
}

/// `{"exception":"…"}` or `["Code: …"]`: the unescaped exception text.
pub(crate) fn in_format_exception(line: &str) -> Option<String> {
    if line.starts_with('{') {
        #[derive(serde::Deserialize)]
        struct Obj {
            exception: String,
        }
        let o: Obj = serde_json::from_str(line).ok()?;
        return Some(o.exception);
    }
    if line.starts_with("[\"Code: ") {
        let [s]: [String; 1] = serde_json::from_str(line).ok()?;
        return find_code(&s).is_some().then_some(s);
    }
    None
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design
mod tests {
    use super::*;

    #[test]
    fn syntax_error_26_9() {
        let e = parse_exception(
            "Code: 62. DB::Exception: Syntax error: failed at position 21 (2) (line 2, col 11): 2 2. Expected one of: identifier, end of query. (SYNTAX_ERROR) (version 26.9.1.1312 (official build))\n",
        )
        .unwrap();
        assert_eq!(e.code, 62);
        assert_eq!(e.name.as_deref(), Some("SYNTAX_ERROR"));
        assert_eq!(
            e.message,
            "Syntax error: failed at position 21 (2) (line 2, col 11): 2 2. Expected one of: identifier, end of query."
        );
        assert_eq!(
            e.position,
            Some(ErrorPosition {
                byte: 20,
                line: Some(2),
                col: Some(11)
            })
        );
        assert!(e.raw.ends_with("(official build))"));
    }

    #[test]
    fn syntax_error_24_10_quoted_token() {
        let e = parse_exception(
            "Code: 62. DB::Exception: Syntax error: failed at position 21 ('2') (line 2, col 11): 2 2. Expected one of: identifier, end of query. (SYNTAX_ERROR) (version 24.10.4.191 (official build))",
        )
        .unwrap();
        assert_eq!(e.position.unwrap().byte, 20);
        assert_eq!(e.position.unwrap().line, Some(2));
        assert_eq!(e.position.unwrap().col, Some(11));
    }

    #[test]
    fn position_without_line_and_odd_tokens() {
        let e = parse_exception(
            "Code: 62. DB::Exception: Syntax error: failed at position 1 ('SELEC'): SELEC 1. Expected one of: Query. (SYNTAX_ERROR) (version 24.10.4.191 (official build))",
        )
        .unwrap();
        assert_eq!(
            e.position,
            Some(ErrorPosition {
                byte: 0,
                line: None,
                col: None
            })
        );
        let e = parse_exception(
            "Code: 62. DB::Exception: Syntax error: failed at position 8 (')') (line 1, col 8): ). (SYNTAX_ERROR) (version 26.9.1.1312 (official build))",
        )
        .unwrap();
        assert_eq!(e.position.unwrap().col, Some(8));
    }

    #[test]
    fn no_position_and_no_name() {
        let e = parse_exception(
            "Code: 60. DB::Exception: Unknown table expression identifier 'nope_table'. In scope SELECT * FROM nope_table. (UNKNOWN_TABLE) (version 26.9.1.1312 (official build))",
        )
        .unwrap();
        assert_eq!(e.code, 60);
        assert_eq!(e.name.as_deref(), Some("UNKNOWN_TABLE"));
        assert_eq!(e.position, None);
        let e =
            parse_exception("Code: 516. DB::Exception: default: Authentication failed").unwrap();
        assert_eq!(e.code, 516);
        assert_eq!(e.name, None);
        assert_eq!(e.message, "default: Authentication failed");
        assert_eq!(parse_exception("no code here"), None);
        assert_eq!(parse_exception("Code: x. nope"), None);
    }

    #[test]
    fn unshift_marker() {
        let e = parse_exception(
            "Code: 62. DB::Exception: Syntax error: failed at position 25 (x) (line 1, col 25): x. (SYNTAX_ERROR)",
        )
        .unwrap()
        .unshift(20);
        assert_eq!(
            e.position,
            Some(ErrorPosition {
                byte: 4,
                line: Some(1),
                col: Some(5)
            })
        );
        let e = parse_exception(
            "Code: 62. DB::Exception: Syntax error: failed at position 30 (x) (line 2, col 3): x. (SYNTAX_ERROR)",
        )
        .unwrap()
        .unshift(20);
        assert_eq!(e.position.unwrap().byte, 9);
        assert_eq!(e.position.unwrap().col, Some(3));
        let e = parse_exception(
            "Code: 62. DB::Exception: Syntax error: failed at position 3 (x): x. (SYNTAX_ERROR)",
        )
        .unwrap()
        .unshift(20);
        assert_eq!(e.position, None);
    }

    #[test]
    fn tagged_block() {
        let body = "[1]\n\r\n__exception__\r\nabcd\r\nCode: 395. DB::Exception: boom. (X) (version 1)\n46 abcd\r\n__exception__\r\n";
        assert_eq!(
            tagged_exception(body, Some("abcd")),
            Some("Code: 395. DB::Exception: boom. (X) (version 1)")
        );
        assert_eq!(tagged_exception(body, Some("other")), None);
        let e = parse_exception_body(body, None).unwrap();
        assert_eq!(e.code, 395);
        assert_eq!(e.name.as_deref(), Some("X"));
    }

    #[test]
    fn in_format_framings() {
        let e = parse_exception_body(
            "[]\n[]\n[\"Code: 62. DB::Exception: bad \\\"x\\\". (SYNTAX_ERROR) (version 1)\"]\n",
            None,
        )
        .unwrap();
        assert_eq!(e.message, "bad \"x\".");
        let e = parse_exception_body(
            "{\"row\":[1]}\n{\"exception\":\"Code: 395. DB::Exception: boom. (B) (version 1)\"}\n",
            None,
        )
        .unwrap();
        assert_eq!(e.code, 395);
        assert_eq!(parse_exception_body("[1]\n[2]\n", None), None);
    }
}
