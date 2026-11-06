//! Value-based redaction on top of WB-004's flag rules (`wb_chctl::redact`).
//!
//! The [`Redactor`] holds every secret value currently loaded (registered on each get/set, removed
//! on delete). [`Redactor::redact`] replaces each registered value of at least [`MIN_LEN`]
//! characters with [`REDACTED`], longest first so an overlapping secret can't leak a suffix, then
//! applies pattern rules: URL userinfo, secret-ish `key=value` / `key: value` pairs (incl.
//! `X-ClickHouse-Key:` headers and `CLICKHOUSE_CLOUD_API_SECRET=`), and `--api-secret X`-style
//! flags. Callers run every output path through it: the command log, error messages and details,
//! the app's log ([`RedactingWriter`]), the context-bridge snapshot ([`Redactor::redact_json`]),
//! query errors and job records.

use std::borrow::Cow;
use std::io::{self, Write};
use std::sync::{RwLock, RwLockReadGuard};

use serde_json::Value;
pub use wb_chctl::redact::REDACTED;
use wb_chctl::redact::SECRET_FLAGS;

use super::Secret;

/// The shortest value (in characters) that is registered. Shorter passwords are stored but not
/// redacted by value, since replacing short strings would mangle unrelated text; forms warn
/// "too short to redact from logs" (see [`Redactor::too_short`]).
pub const MIN_LEN: usize = 6;

/// Lowercase fragments that may make a key secret-ish: a cheap prefilter for [`redact_kv`]. The
/// real test is [`is_secret_key`], which matches whole key segments.
const SECRET_KEYS: &[&str] = &[
    "password",
    "passwd",
    "secret",
    "token",
    "api_key",
    "apikey",
    "api-key",
    "clickhouse-key",
    "clickhouse_key",
    "clickhousekey",
];

/// Whole key segments (split on `_`, `-` and camelCase) that make a key secret-ish, so
/// `api_secret`, `newPassword` and `access_token` match but `max_tokens` does not.
const SECRET_SEGMENTS: &[&str] = &["password", "passwd", "secret", "token"];

pub struct Redactor {
    /// Registered values, longest first, no duplicates.
    values: RwLock<Vec<Secret>>,
}

impl Default for Redactor {
    fn default() -> Self {
        Self::new()
    }
}

static GLOBAL: Redactor = Redactor::new();

impl Redactor {
    pub const fn new() -> Self {
        Self {
            values: RwLock::new(Vec::new()),
        }
    }

    /// The process-wide redactor every output path uses.
    pub fn global() -> &'static Redactor {
        &GLOBAL
    }

    /// Whether `s` is too short to be registered (the form's warning).
    pub fn too_short(s: &Secret) -> bool {
        s.expose().chars().count() < MIN_LEN
    }

    fn values(&self) -> RwLockReadGuard<'_, Vec<Secret>> {
        self.values.read().unwrap_or_else(|e| e.into_inner())
    }

    /// Starts redacting `s` (a no-op when it is too short or already registered).
    pub fn register(&self, s: &Secret) {
        if Self::too_short(s) {
            return;
        }
        let mut values = self.values.write().unwrap_or_else(|e| e.into_inner());
        if values.contains(s) {
            return;
        }
        let at = values
            .iter()
            .position(|v| v.expose().len() < s.expose().len())
            .unwrap_or(values.len());
        values.insert(at, s.clone());
    }

    /// Stops redacting `s` by value (the pattern rules still apply).
    pub fn forget(&self, s: &Secret) {
        let mut values = self.values.write().unwrap_or_else(|e| e.into_inner());
        values.retain(|v| v != s);
    }

    /// `text` with every registered value and every pattern match replaced by [`REDACTED`].
    /// Borrowed when nothing was replaced.
    pub fn redact<'a>(&self, text: &'a str) -> Cow<'a, str> {
        let mut out = Cow::Borrowed(text);
        let passes: [&Pass; 4] = [
            &|s| replace_values(s, &self.values()),
            &redact_userinfo,
            &redact_kv,
            &redact_flags,
        ];
        for pass in passes {
            if let Some(changed) = pass(&out) {
                out = Cow::Owned(changed);
            }
        }
        out
    }

    /// Redacts every string leaf and every key in place; a value under a secret-ish key (e.g.
    /// `"password"`, `"api_secret"`) is replaced whole when it is a string or a number.
    pub fn redact_json(&self, v: &mut Value) {
        match v {
            Value::String(s) => {
                if let Cow::Owned(r) = self.redact(s) {
                    *s = r;
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|x| self.redact_json(x)),
            Value::Object(map) => {
                for (k, mut val) in std::mem::take(map) {
                    if is_secret_key(&k) && matches!(val, Value::String(_) | Value::Number(_)) {
                        val = Value::String(REDACTED.to_owned());
                    } else {
                        self.redact_json(&mut val);
                    }
                    map.insert(self.redact(&k).into_owned(), val);
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }
}

/// One redaction pass: `Some` with the new text when it changed anything.
type Pass<'a> = dyn Fn(&str) -> Option<String> + 'a;

fn is_secret_key(key: &str) -> bool {
    let mut segments: Vec<String> = Vec::new();
    let mut prev_lower = false;
    for c in key.chars() {
        if c == '_' || c == '-' {
            segments.push(String::new());
            prev_lower = false;
            continue;
        }
        if segments.is_empty() || (c.is_ascii_uppercase() && prev_lower) {
            segments.push(String::new());
        }
        prev_lower = c.is_ascii_lowercase() || c.is_ascii_digit();
        if let Some(last) = segments.last_mut() {
            last.push(c.to_ascii_lowercase());
        }
    }
    if segments
        .iter()
        .any(|s| SECRET_SEGMENTS.contains(&s.as_str()))
    {
        return true;
    }
    // Two-word keys: `api_key`, `apiKey`, `X-ClickHouse-Key`.
    let joined: String = segments.concat();
    joined.contains("apikey") || joined.contains("clickhousekey")
}

/// Replaces registered values in one left-to-right scan, trying the longest first at each
/// position.
fn replace_values(text: &str, values: &[Secret]) -> Option<String> {
    let present: Vec<&str> = values
        .iter()
        .map(Secret::expose)
        .filter(|v| text.contains(v))
        .collect();
    if present.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut last = 0;
    while i < text.len() {
        let rest = &text[i..];
        if let Some(v) = present.iter().find(|v| rest.starts_with(**v)) {
            out.push_str(&text[last..i]);
            out.push_str(REDACTED);
            i += v.len();
            last = i;
            continue;
        }
        i += rest.chars().next().map_or(1, char::len_utf8);
    }
    out.push_str(&text[last..]);
    Some(out)
}

/// `scheme://user:pass@host` → `scheme://user:<redacted>@host`; `scheme://token@host` →
/// `scheme://<redacted>@host`.
fn redact_userinfo(s: &str) -> Option<String> {
    if !s.contains("://") {
        return None;
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find("://") {
        let (head, tail) = rest.split_at(pos + 3);
        out.push_str(head);
        let end = tail
            .find(|c: char| matches!(c, '/' | '?' | '#' | '"' | '\'') || c.is_whitespace())
            .unwrap_or(tail.len());
        let authority = &tail[..end];
        match authority.rfind('@') {
            Some(at) => {
                let userinfo = &authority[..at];
                if let Some((user, _)) = userinfo.split_once(':') {
                    out.push_str(user);
                    out.push(':');
                }
                out.push_str(REDACTED);
                out.push_str(&authority[at..]);
            }
            None => out.push_str(authority),
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    (out != s).then_some(out)
}

fn is_key_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

fn is_quote(c: char) -> bool {
    c == '"' || c == '\''
}

/// `password=x`, `api_secret: x`, `X-ClickHouse-Key: x`, `"token": "x"` → the value redacted.
fn redact_kv(s: &str) -> Option<String> {
    let lower = s.to_ascii_lowercase();
    if !SECRET_KEYS.iter().any(|k| lower.contains(k)) {
        return None;
    }
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if !is_key_char(c) || (i > 0 && is_key_char(chars[i - 1])) {
            out.push(c);
            i += 1;
            continue;
        }
        let mut j = i;
        while j < chars.len() && is_key_char(chars[j]) {
            j += 1;
        }
        let key: String = chars[i..j].iter().collect();
        out.push_str(&key);
        i = j;
        if !is_secret_key(&key) {
            continue;
        }
        // An optional closing quote (`"password": …`), then `=` or `:`.
        let mut k = j;
        if chars.get(k).copied().is_some_and(is_quote) {
            k += 1;
        }
        if !matches!(chars.get(k), Some('=') | Some(':')) {
            continue;
        }
        k += 1;
        while chars.get(k) == Some(&' ') {
            k += 1;
        }
        let quote = chars.get(k).copied().filter(|c| is_quote(*c));
        let value_start = k;
        if let Some(q) = quote {
            k += 1;
            while k < chars.len() && chars[k] != q {
                k += 1;
            }
            k = (k + 1).min(chars.len());
        } else {
            while k < chars.len()
                && !chars[k].is_whitespace()
                && !matches!(chars[k], '&' | ',' | ';' | ')' | '}' | ']' | '"' | '\'')
            {
                k += 1;
            }
        }
        if k == value_start {
            continue;
        }
        out.extend(&chars[j..value_start]);
        match quote {
            Some(q) => {
                out.push(q);
                out.push_str(REDACTED);
                out.push(q);
            }
            None => out.push_str(REDACTED),
        }
        i = k;
    }
    (out != s).then_some(out)
}

/// `--api-secret X` (and WB-004's other secret flags) → `--api-secret <redacted>`. The `=` form is
/// covered by [`redact_kv`].
fn redact_flags(s: &str) -> Option<String> {
    if !SECRET_FLAGS.iter().any(|f| s.contains(f)) {
        return None;
    }
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    let mut last = 0;
    while i < s.len() {
        let rest = &s[i..];
        let at_word_start = i == 0
            || s[..i]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_whitespace() || is_quote(c));
        let flag = SECRET_FLAGS.iter().find(|f| rest.starts_with(**f));
        if let (true, Some(flag)) = (at_word_start, flag) {
            let after = &rest[flag.len()..];
            let gap = after.len() - after.trim_start_matches([' ', '\t']).len();
            let value = &after[gap..];
            let value_len = match value.chars().next() {
                Some(q) if is_quote(q) => value[1..].find(q).map_or(value.len(), |e| e + 2),
                _ => value.find(char::is_whitespace).unwrap_or(value.len()),
            };
            if gap > 0 && value_len > 0 && !value.starts_with("--") {
                let start = i + flag.len() + gap;
                out.push_str(&s[last..start]);
                out.push_str(REDACTED);
                i = start + value_len;
                last = i;
                continue;
            }
        }
        i += rest.chars().next().map_or(1, char::len_utf8);
    }
    out.push_str(&s[last..]);
    (out != s).then_some(out)
}

/// A `Write` for the app's logger: each `write` call is redacted with [`Redactor::global`] before
/// it reaches the inner writer. Loggers write a whole record per call (`tracing-subscriber`'s fmt
/// layer and `env_logger` both format into a buffer first), so a value is never split across
/// calls.
pub struct RedactingWriter<W: Write>(pub W);

impl<W: Write> Write for RedactingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let text = String::from_utf8_lossy(buf);
        match Redactor::global().redact(&text) {
            Cow::Borrowed(_) => self.0.write_all(buf)?,
            Cow::Owned(r) => self.0.write_all(r.as_bytes())?,
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;

    fn with(values: &[&str]) -> Redactor {
        let r = Redactor::new();
        for v in values {
            r.register(&Secret::from(*v));
        }
        r
    }

    #[test]
    fn registered_value_is_replaced_everywhere() {
        let r = with(&["hunter22"]);
        assert_eq!(
            r.redact("a hunter22 b hunter22hunter22 ühunter22ü"),
            "a <redacted> b <redacted><redacted> ü<redacted>ü"
        );
        r.forget(&Secret::from("hunter22"));
        assert_eq!(r.redact("a hunter22"), "a hunter22");
    }

    #[test]
    fn overlapping_secrets_are_replaced_longest_first() {
        // Registered shortest first; the longer one must still win, leaving no suffix behind.
        let r = with(&["abcdef", "abcdefghij", "efghijkl"]);
        assert_eq!(r.redact("x abcdefghij y"), "x <redacted> y");
        assert_eq!(r.redact("abcdefghijkl"), "<redacted>kl");
        assert_eq!(r.redact("abcdefgh"), "<redacted>gh");
        assert_eq!(r.redact("zzefghijklzz"), "zz<redacted>zz");
        // Duplicates register once.
        r.register(&Secret::from("abcdef"));
        assert_eq!(r.values().len(), 3);
    }

    #[test]
    fn keys_match_whole_segments() {
        let r = Redactor::new();
        assert_eq!(r.redact("max_tokens: 100"), "max_tokens: 100");
        assert_eq!(
            r.redact("secret_count=3 tokenizer=x"),
            "secret_count=<redacted> tokenizer=x"
        );
        assert_eq!(r.redact("access_token=abc"), "access_token=<redacted>");
        assert_eq!(
            r.redact(r#"{"newPassword": "x1"}"#),
            r#"{"newPassword": "<redacted>"}"#
        );
        assert_eq!(r.redact("apiKey=k1"), "apiKey=<redacted>");
        for (k, want) in [
            ("max_tokens", false),
            ("tokenizer", false),
            ("api_secret", true),
            ("ApiKey", true),
            ("X-ClickHouse-Key", true),
            ("CLICKHOUSE_CLOUD_API_SECRET", true),
            ("refresh-token", true),
        ] {
            assert_eq!(is_secret_key(k), want, "{k}");
        }
    }

    #[test]
    fn short_values_are_not_registered() {
        let r = with(&["abc12"]);
        assert!(Redactor::too_short(&Secret::from("abc12")));
        assert!(!Redactor::too_short(&Secret::from("abc123")));
        assert_eq!(r.redact("abc12 is fine"), "abc12 is fine");
    }

    #[test]
    fn url_userinfo_keeps_the_user() {
        let r = Redactor::new();
        assert_eq!(
            r.redact("GET https://default:hunter2@db.example:8443/q failed"),
            "GET https://default:<redacted>@db.example:8443/q failed"
        );
        assert_eq!(
            r.redact("git https://tok123@git.example/x"),
            "git https://<redacted>@git.example/x"
        );
        assert_eq!(
            r.redact(r#"{"url":"http://u:p@h:8123"}"#),
            r#"{"url":"http://u:<redacted>@h:8123"}"#
        );
        // Already redacted by value: unchanged by the pattern.
        let r = with(&["hunter22"]);
        assert_eq!(r.redact("https://u:hunter22@h"), "https://u:<redacted>@h");
    }

    #[test]
    fn header_env_and_flag_forms() {
        let r = Redactor::new();
        assert_eq!(
            r.redact("X-ClickHouse-Key: abc123\nX-ClickHouse-User: default"),
            "X-ClickHouse-Key: <redacted>\nX-ClickHouse-User: default"
        );
        assert_eq!(
            r.redact("CLICKHOUSE_CLOUD_API_SECRET=s3cr3t CLICKHOUSE_CLOUD_API_KEY=k3y"),
            "CLICKHOUSE_CLOUD_API_SECRET=<redacted> CLICKHOUSE_CLOUD_API_KEY=<redacted>"
        );
        assert_eq!(
            r.redact("url?user=u&password=p&db=x"),
            "url?user=u&password=<redacted>&db=x"
        );
        assert_eq!(r.redact("secret=abc"), "secret=<redacted>");
        assert_eq!(
            r.redact(r#"{"password": "abc", "user": "u"}"#),
            r#"{"password": "<redacted>", "user": "u"}"#
        );
        assert_eq!(
            r.redact("chctl cloud auth login --api-key K --api-secret 'S x' --org o"),
            "chctl cloud auth login --api-key <redacted> --api-secret <redacted> --org o"
        );
        assert_eq!(
            r.redact("--api-secret=S --password\tP"),
            "--api-secret=<redacted> --password\t<redacted>"
        );
        // A trailing flag, or one followed by another flag, has no value to redact.
        assert_eq!(r.redact("x --api-secret"), "x --api-secret");
        assert_eq!(r.redact("x --password --json"), "x --password --json");
    }

    #[test]
    fn text_without_secrets_is_borrowed() {
        let r = with(&["hunter22"]);
        for s in [
            "",
            "SELECT 1",
            "connect http://db.example:8123/ failed",
            "keyword=fine user: default --org o",
            "ünïcode ✓",
        ] {
            assert!(matches!(r.redact(s), Cow::Borrowed(_)), "{s}");
        }
        assert!(matches!(r.redact("x hunter22"), Cow::Owned(_)));
    }

    #[test]
    fn redact_json_walks_nested_values_and_keys() {
        let r = with(&["wb-sentinel-secret"]);
        let mut v = json!({
            "target": "prod-eu",
            "password": "plain",
            "port": 8443,
            "nested": [
                {"note": "uses wb-sentinel-secret today", "api_secret": 42, "ok": true},
                "https://u:p@h",
                null
            ],
            "wb-sentinel-secret": "a value under a secret key name",
            "tokens": {"inner": "fine"}
        });
        r.redact_json(&mut v);
        assert_eq!(
            v,
            json!({
                "target": "prod-eu",
                "password": "<redacted>",
                "port": 8443,
                "nested": [
                    {"note": "uses <redacted> today", "api_secret": "<redacted>", "ok": true},
                    "https://u:<redacted>@h",
                    null
                ],
                "<redacted>": "<redacted>",
                "tokens": {"inner": "fine"}
            })
        );
        assert!(!v.to_string().contains("wb-sentinel-secret"));
    }

    #[test]
    fn redacting_writer_redacts_registered_values() {
        let s = Secret::from("writer-sentinel-value");
        Redactor::global().register(&s);
        let mut w = RedactingWriter(Vec::new());
        w.write_all(b"login ok for writer-sentinel-value password=p2\n")
            .unwrap();
        w.write_all(b"plain line\n").unwrap();
        w.flush().unwrap();
        Redactor::global().forget(&s);
        assert_eq!(
            String::from_utf8(w.0).unwrap(),
            "login ok for <redacted> password=<redacted>\nplain line\n"
        );
    }
}
