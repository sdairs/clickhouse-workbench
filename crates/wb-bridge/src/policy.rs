//! The bridge's policy: the only place its rules live (WB-044 "Policy").
//!
//! | Rule | Here |
//! | --- | --- |
//! | Never mutates | No tool runs chctl, SQL or a lifecycle action: tools read the snapshot or call [`crate::ContextProvider`]'s read methods; actions only open UI. |
//! | Never secrets | [`redact_sql`] masks secret literals in `s3()`, `url()` headers, `mysql()`, `postgresql()`, `remote()`, `azureBlobStorage()`, … (functions and engines) and `IDENTIFIED BY`, then runs WB-048's [`Redactor`]; [`redact_value`] runs the redactor over every response. |
//! | Prod rows | [`rows_allowed`]: result rows of a `prod` target only when the session's toggle is on. |
//! | Bounded | [`MAX_SAMPLE_ROWS`], [`MAX_CELL`], [`MAX_TABLES`], [`MAX_COLUMNS`], [`MAX_DDL_TABLES`], [`MAX_LINEAGE_NODES`], and [`cap`] at [`MAX_RESPONSE`]. |
//! | Never wakes | [`reach`]: idle or stopped Cloud targets answer from cache or `target_idle`, with no provider call. |
//! | Rate limit | [`ACTIONS_PER_WINDOW`] action tools per [`ACTION_WINDOW`] per session (`SessionTokens::allow_action`). |

use std::time::Duration;

use serde_json::Value;
use wb_core::secrets::Redactor;
use wb_core::secrets::redact::REDACTED;

use crate::snapshot::TargetSummary;
use crate::{ErrorCode, ToolError};

/// A tool's JSON payload, at most (long strings and lists truncate and set `"truncated": true`).
pub const MAX_RESPONSE: usize = 64 * 1024;
/// `get_context`'s payload, at most.
pub const MAX_CONTEXT: usize = 8 * 1024;
pub const MAX_SAMPLE_ROWS: usize = 50;
/// Characters per cell in sampled rows.
pub const MAX_CELL: usize = 200;
pub const MAX_TABLES: usize = 500;
pub const MAX_COLUMNS: usize = 200;
/// DDL only on request, and only for this many tables.
pub const MAX_DDL_TABLES: usize = 50;
pub const MAX_LINEAGE_NODES: usize = 300;
pub const ACTIONS_PER_WINDOW: usize = 10;
pub const ACTION_WINDOW: Duration = Duration::from_secs(10);
/// How long an action waits for the UI thread to answer.
pub const ACTION_TIMEOUT: Duration = Duration::from_secs(2);

/// Whether a tool may do IO against a target now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    Ok,
    /// Idle or stopped Cloud service: never woken, cache or `target_idle`.
    Idle,
    /// Not running (a stopped local server, a failed remote): `target_unreachable`.
    Unreachable,
}

pub fn reach(t: &TargetSummary) -> Reach {
    match t.status.as_str() {
        "running" | "degraded" => Reach::Ok,
        "idle" | "stopped" | "stopping" | "awaking" | "starting" | "provisioning"
            if t.is_cloud() =>
        {
            Reach::Idle
        }
        _ => Reach::Unreachable,
    }
}

/// The error for a target [`reach`] refused.
pub fn reach_error(t: &TargetSummary, r: Reach) -> ToolError {
    match r {
        Reach::Idle => ToolError::new(
            ErrorCode::TargetIdle,
            format!(
                "{} is {}; the bridge never wakes a Cloud service (wake it in the app or with clickhousectl)",
                t.name, t.status
            ),
        ),
        _ => ToolError::new(
            ErrorCode::TargetUnreachable,
            format!("{} is {}", t.name, t.status),
        ),
    }
}

/// Result rows of a `prod` target leave only when the session shares them.
pub fn rows_allowed(
    t: Option<&TargetSummary>,
    session_shares_prod_rows: bool,
) -> Result<(), ToolError> {
    if t.is_some_and(TargetSummary::is_prod) && !session_shares_prod_rows {
        return Err(ToolError::new(
            ErrorCode::Denied,
            "result rows of prod targets are not shared with this session; summaries are (turn on \"Share prod result rows\" for the session in the app to allow rows)",
        ));
    }
    Ok(())
}

/// `s` cut to [`MAX_CELL`] characters (with `…`).
pub fn cut_cell(s: &str) -> String {
    match s.char_indices().nth(MAX_CELL) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_owned(),
    }
}

/// Every string in `v` through WB-048's redactor (registered secret values, URL userinfo,
/// secret-ish keys).
pub fn redact_value(v: &mut Value) {
    Redactor::global().redact_json(v);
}

/// Truncates `v` until it serializes to at most `limit` bytes, and sets `"truncated": true` on
/// it (an object) when anything was cut. A long string (1 KiB or more, a 200 000-character
/// query) is cut first, on a char boundary with `…`: by the overflow when it is longer, else to
/// half. Then the longest array is halved; when no array is left, the longest string is.
pub fn cap(mut v: Value, limit: usize) -> Value {
    let mut cut = false;
    for _ in 0..256 {
        let n = size(&v);
        if n <= limit {
            break;
        }
        let over = n - limit;
        let longest = longest_string(&v);
        let done = match longest {
            // Cut just the overflow (plus slack for escapes), else half.
            Some((len, _)) if len >= 1024 => {
                let keep = len.checked_sub(over + 64).filter(|k| *k >= len / 2);
                cut_string(&mut v, longest, keep.unwrap_or(len / 2))
            }
            _ => halve_longest(&mut v) || cut_string(&mut v, longest, 0),
        };
        if !done {
            break;
        }
        cut = true;
    }
    if cut && let Value::Object(m) = &mut v {
        m.insert("truncated".into(), Value::Bool(true));
    }
    v
}

/// The byte length and path of the longest string in `v`.
fn longest_string(v: &Value) -> Option<(usize, Vec<PathStep>)> {
    fn go(v: &Value, path: &mut Vec<PathStep>, best: &mut Option<(usize, Vec<PathStep>)>) {
        match v {
            Value::String(s) => {
                if best.as_ref().is_none_or(|(m, _)| s.len() > *m) {
                    *best = Some((s.len(), path.clone()));
                }
            }
            Value::Array(items) => {
                for (i, x) in items.iter().enumerate() {
                    path.push(PathStep::Index(i));
                    go(x, path, best);
                    path.pop();
                }
            }
            Value::Object(m) => {
                for (k, x) in m {
                    path.push(PathStep::Key(k.clone()));
                    go(x, path, best);
                    path.pop();
                }
            }
            _ => {}
        }
    }
    let mut best = None;
    go(v, &mut Vec::new(), &mut best);
    best
}

/// Cuts the string at `at` to about `keep` bytes (half its length when `keep` is 0), on a char
/// boundary, appending `…`; false when it is too short to cut.
fn cut_string(v: &mut Value, at: Option<(usize, Vec<PathStep>)>, keep: usize) -> bool {
    let Some((len, path)) = at else {
        return false;
    };
    if len <= 8 {
        return false;
    }
    let Some(Value::String(s)) = walk(v, &path) else {
        return false;
    };
    // A string cut before is cut again from its own length.
    let body = s.strip_suffix('…').unwrap_or(s);
    let mut end = if keep == 0 { len / 2 } else { keep };
    end = end.min(body.len().saturating_sub(1));
    while end > 0 && !body.is_char_boundary(end) {
        end -= 1;
    }
    let mut t = body[..end].to_owned();
    t.push('…');
    *s = t;
    true
}

fn size(v: &Value) -> usize {
    serde_json::to_vec(v).map_or(usize::MAX, |b| b.len())
}

/// Cuts the array with the most items to half its length; false when there is none
/// left to cut.
fn halve_longest(v: &mut Value) -> bool {
    // Two passes, so nothing aliases: find the path of the biggest array, then cut it.
    let mut path = Vec::new();
    let mut best: Option<(usize, Vec<PathStep>)> = None;
    biggest(v, &mut path, &mut best);
    let Some((_, path)) = best else {
        return false;
    };
    let Some(Value::Array(items)) = walk(v, &path) else {
        return false;
    };
    let keep = items.len() / 2;
    items.truncate(keep);
    true
}

#[derive(Clone)]
enum PathStep {
    Key(String),
    Index(usize),
}

fn biggest(v: &Value, path: &mut Vec<PathStep>, best: &mut Option<(usize, Vec<PathStep>)>) {
    match v {
        Value::Array(items) => {
            // The longest list is cut, not the short one holding it (databases → tables).
            if items.len() > 1 {
                let n = items.len();
                if best.as_ref().is_none_or(|(m, _)| n > *m) {
                    *best = Some((n, path.clone()));
                }
            }
            for (i, x) in items.iter().enumerate() {
                path.push(PathStep::Index(i));
                biggest(x, path, best);
                path.pop();
            }
        }
        Value::Object(m) => {
            for (k, x) in m {
                path.push(PathStep::Key(k.clone()));
                biggest(x, path, best);
                path.pop();
            }
        }
        _ => {}
    }
}

fn walk<'a>(v: &'a mut Value, path: &[PathStep]) -> Option<&'a mut Value> {
    let mut cur = v;
    for step in path {
        cur = match (step, cur) {
            (PathStep::Key(k), Value::Object(m)) => m.get_mut(k)?,
            (PathStep::Index(i), Value::Array(a)) => a.get_mut(*i)?,
            _ => return None,
        };
    }
    Some(cur)
}

/// Functions and engines whose literal arguments may carry credentials, and which of their
/// string arguments to keep (every other string literal argument is masked).
enum Keep {
    /// Keep argument 0 (the URL or path) and arguments that look like a format, a compression
    /// method or a structure; mask the rest (access keys, secrets, session tokens).
    UrlAndShape,
    /// Keep the first `n` arguments (address, database, table…); mask the rest (user, password).
    First(usize),
    /// Mask every string argument (`headers(...)`, `CREDENTIALS(...)`).
    None,
}

fn rule(name: &str) -> Option<Keep> {
    let n = name.to_ascii_lowercase();
    Some(match n.as_str() {
        "s3"
        | "s3cluster"
        | "gcs"
        | "oss"
        | "cosn"
        | "s3queue"
        | "iceberg"
        | "icebergs3"
        | "icebergs3cluster"
        | "deltalake"
        | "deltalakes3"
        | "hudi"
        | "azureblobstorage"
        | "azureblobstoragecluster"
        | "azurequeue"
        | "icebergazure"
        | "deltalakeazure"
        | "url"
        | "urlcluster" => Keep::UrlAndShape,
        "mysql"
        | "postgresql"
        | "materializedpostgresql"
        | "materializedmysql"
        | "mongodb"
        | "redis"
        | "remote"
        | "remotesecure"
        | "hdfs" => Keep::First(3),
        "headers" | "credentials" => Keep::None,
        _ => return None,
    })
}

const FORMATS_AND_METHODS: &[&str] = &[
    "auto", "none", "gzip", "gz", "deflate", "br", "brotli", "xz", "lzma", "zstd", "zst", "lz4",
    "bz2", "bzip2", "snappy", "nosign",
];

fn looks_like_shape(lit: &str) -> bool {
    let l = lit.to_ascii_lowercase();
    if FORMATS_AND_METHODS.contains(&l.as_str()) {
        return true;
    }
    // A format name: JSONEachRow, CSVWithNames, Parquet, TabSeparated…
    let is_format = l.len() <= 40
        && l.chars().all(|c| c.is_ascii_alphanumeric())
        && [
            "json",
            "csv",
            "tsv",
            "tabseparated",
            "parquet",
            "orc",
            "avro",
            "arrow",
            "native",
            "rowbinary",
            "values",
            "template",
            "regexp",
            "lineasstring",
            "protobuf",
            "msgpack",
            "capnproto",
            "npy",
            "bson",
            "xml",
            "markdown",
            "pretty",
            "one",
            "raw",
            "form",
            "hive",
        ]
        .iter()
        .any(|f| l.starts_with(f));
    // A structure: `a UInt32, b String`.
    let is_structure = lit.contains(' ') && lit.chars().any(|c| c.is_ascii_uppercase());
    is_format || is_structure
}

/// A token of the SQL scan.
enum Tok {
    Ident(std::ops::Range<usize>),
    /// A single-quoted literal, quotes included.
    Str(std::ops::Range<usize>),
    Open,
    Close,
    Comma,
    Other,
}

/// A small ClickHouse-aware scan: identifiers, single-quoted strings (with `\` escapes and `''`),
/// back-quoted and double-quoted identifiers, comments, and the punctuation the argument walk
/// needs.
fn scan(sql: &str) -> Vec<Tok> {
    let b = sql.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        match c {
            b'\'' => {
                let start = i;
                i += 1;
                while i < b.len() {
                    match b[i] {
                        b'\\' => i += 2,
                        b'\'' if b.get(i + 1) == Some(&b'\'') => i += 2,
                        b'\'' => {
                            i += 1;
                            break;
                        }
                        _ => i += 1,
                    }
                }
                out.push(Tok::Str(start..i.min(b.len())));
                continue;
            }
            b'`' | b'"' => {
                let start = i;
                i += 1;
                while i < b.len() && b[i] != c {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
                out.push(Tok::Ident(start + 1..(i - 1).min(b.len()).max(start + 1)));
                continue;
            }
            b'-' if b.get(i + 1) == Some(&b'-') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'#' => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i += 2;
                continue;
            }
            b'(' => out.push(Tok::Open),
            b')' => out.push(Tok::Close),
            b',' => out.push(Tok::Comma),
            c if c.is_ascii_alphabetic() || c == b'_' => {
                let start = i;
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    i += 1;
                }
                out.push(Tok::Ident(start..i));
                continue;
            }
            c if c.is_ascii_whitespace() => {}
            _ => out.push(Tok::Other),
        }
        i += 1;
    }
    out
}

/// `sql` with secret literals masked: string arguments of credential-carrying functions and
/// engines ([`rule`]), the literal after `IDENTIFIED … BY`, and then everything WB-048's
/// redactor masks (registered values, URL userinfo, `password = '…'` settings).
pub fn redact_sql(sql: &str) -> String {
    let toks = scan(sql);
    let mut mask: Vec<std::ops::Range<usize>> = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        if let Tok::Ident(r) = &toks[i] {
            let word = &sql[r.clone()];
            if word.eq_ignore_ascii_case("identified") {
                // IDENTIFIED [WITH method] BY 'secret'
                let mut j = i + 1;
                while j < toks.len() && j < i + 6 {
                    if let Tok::Ident(r2) = &toks[j]
                        && sql[r2.clone()].eq_ignore_ascii_case("by")
                    {
                        if let Some(Tok::Str(s)) = toks.get(j + 1) {
                            mask.push(s.clone());
                        }
                        break;
                    }
                    j += 1;
                }
            } else if let (Some(keep), Some(Tok::Open)) = (rule(word), toks.get(i + 1)) {
                mask_args(sql, &toks, i + 2, &keep, &mut mask);
            }
        }
        i += 1;
    }
    let mut out = String::with_capacity(sql.len());
    let mut at = 0;
    mask.sort_by_key(|r| r.start);
    for r in mask {
        if r.start < at {
            continue;
        }
        out.push_str(&sql[at..r.start]);
        out.push('\'');
        out.push_str(REDACTED);
        out.push('\'');
        at = r.end;
    }
    out.push_str(&sql[at..]);
    Redactor::global().redact(&out).into_owned()
}

/// Walks the arguments from `start` (just after the `(`) to the matching `)`, marking string
/// literals at depth 1 that `keep` doesn't keep.
fn mask_args(
    sql: &str,
    toks: &[Tok],
    start: usize,
    keep: &Keep,
    mask: &mut Vec<std::ops::Range<usize>>,
) {
    let mut depth = 1usize;
    let mut arg = 0usize;
    let mut j = start;
    while j < toks.len() && depth > 0 {
        match &toks[j] {
            Tok::Open => depth += 1,
            Tok::Close => depth -= 1,
            Tok::Comma if depth == 1 => arg += 1,
            Tok::Str(r) if depth == 1 => {
                let inner = &sql[r.start + 1..r.end.saturating_sub(1).max(r.start + 1)];
                let kept = match keep {
                    Keep::UrlAndShape => arg == 0 || looks_like_shape(inner),
                    Keep::First(n) => arg < *n,
                    Keep::None => false,
                };
                if !kept {
                    mask.push(r.clone());
                }
            }
            _ => {}
        }
        j += 1;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn s3_keys_are_masked_url_and_format_kept() {
        let sql = "SELECT * FROM s3('https://bucket.example/data/*.parquet', 'AKIAEXAMPLEKEY', 'wJalrEXAMPLESECRET', 'Parquet')";
        let r = redact_sql(sql);
        assert!(!r.contains("AKIAEXAMPLEKEY"), "{r}");
        assert!(!r.contains("wJalrEXAMPLESECRET"), "{r}");
        assert!(r.contains("https://bucket.example/data/*.parquet"), "{r}");
        assert!(r.contains("'Parquet'"), "{r}");
        assert_eq!(r.matches(REDACTED).count(), 2, "{r}");
    }

    #[test]
    fn engines_functions_and_users_are_masked() {
        let cases = [
            (
                "CREATE TABLE t ENGINE = S3('https://x.example/f.csv', 'KEYID1', 'SECRET1', 'CSV')",
                &["KEYID1", "SECRET1"][..],
            ),
            (
                "SELECT * FROM mysql('db.example:3306', 'shop', 'orders', 'app', 'pa55word1')",
                &["pa55word1", "'app'"][..],
            ),
            (
                "SELECT * FROM postgresql('pg.example:5432', 'db', 't', 'u1', 'hunter22')",
                &["hunter22"][..],
            ),
            (
                "SELECT * FROM remoteSecure('ch.example:9440', 'db', 't', 'reader', 'rpass99')",
                &["rpass99"][..],
            ),
            (
                "SELECT * FROM url('https://api.example/x', JSONEachRow, headers('Authorization'='Bearer tok123'))",
                &["Bearer tok123"][..],
            ),
            (
                "CREATE USER bob IDENTIFIED WITH sha256_password BY 'bobsecret1'",
                &["bobsecret1"][..],
            ),
            (
                "SELECT * FROM url('https://user:urlpass1@host.example/x')",
                &["urlpass1"][..],
            ),
        ];
        for (sql, gone) in cases {
            let r = redact_sql(sql);
            for g in gone {
                assert!(!r.contains(g), "{g} survived in {r}");
            }
        }
    }

    #[test]
    fn ordinary_sql_is_untouched() {
        let sql = "SELECT count() FROM events WHERE name = 'password' -- s3('a','b','c')\n";
        assert_eq!(redact_sql(sql), sql);
    }

    #[test]
    fn prod_rows_need_the_toggle() {
        let prod = TargetSummary {
            env: "prod".into(),
            ..TargetSummary::default()
        };
        let dev = TargetSummary::default();
        assert_eq!(
            rows_allowed(Some(&prod), false).unwrap_err().code,
            ErrorCode::Denied
        );
        assert!(rows_allowed(Some(&prod), true).is_ok());
        assert!(rows_allowed(Some(&dev), false).is_ok());
    }

    #[test]
    fn idle_cloud_never_reaches_and_stopped_local_is_unreachable() {
        let mut t = TargetSummary {
            location: "cloud".into(),
            status: "idle".into(),
            ..TargetSummary::default()
        };
        assert_eq!(reach(&t), Reach::Idle);
        t.status = "running".into();
        assert_eq!(reach(&t), Reach::Ok);
        t.location = "local".into();
        t.status = "stopped".into();
        assert_eq!(reach(&t), Reach::Unreachable);
    }

    #[test]
    fn cap_truncates_the_biggest_list_and_says_so() {
        let tables: Vec<Value> = (0..5000)
            .map(|i| json!({"name": format!("table_{i:05}"), "engine": "MergeTree"}))
            .collect();
        let v = json!({"target": "t", "databases": [{"name": "db", "tables": tables}]});
        let c = cap(v, MAX_RESPONSE);
        assert!(serde_json::to_vec(&c).unwrap().len() <= MAX_RESPONSE);
        assert_eq!(c["truncated"], json!(true));
        let n = c["databases"][0]["tables"].as_array().unwrap().len();
        assert!(n > 100 && n < 5000, "{n}");
        let small = cap(json!({"a": [1, 2]}), MAX_RESPONSE);
        assert!(small.get("truncated").is_none());
    }

    #[test]
    fn cap_cuts_a_huge_string_and_says_so() {
        let sql = "é".repeat(200_000);
        let v = json!({"sql": sql, "cursor_statement": sql, "tab": "1", "list": [1, 2, 3]});
        for limit in [MAX_RESPONSE, MAX_CONTEXT] {
            let c = cap(v.clone(), limit);
            assert!(serde_json::to_vec(&c).unwrap().len() <= limit);
            assert_eq!(c["truncated"], json!(true));
            assert!(c["sql"].as_str().unwrap().ends_with('…'));
            assert_eq!(c["tab"], json!("1"));
            assert_eq!(c["list"], json!([1, 2, 3]));
        }
    }

    #[test]
    fn cells_are_cut() {
        let long = "x".repeat(500);
        assert_eq!(cut_cell(&long).chars().count(), MAX_CELL + 1);
        assert_eq!(cut_cell("short"), "short");
    }
}
