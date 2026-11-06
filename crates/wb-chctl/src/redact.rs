//! Redaction for everything the app shows or stores about an invocation: argv, env and stderr.
//!
//! Records, logs and errors are built from these functions, never from raw argv or stderr.

/// What a redacted value is replaced with.
pub const REDACTED: &str = "<redacted>";

/// Flags whose following value (or `--flag=value` suffix) is always redacted.
pub const SECRET_FLAGS: &[&str] = &["--api-secret", "--password", "--api-key"];

/// Key fragments that make a `key=value` pair in free text secret-ish.
const SECRET_KEYS: &[&str] = &[
    "password", "passwd", "secret", "token", "api_key", "apikey", "api-key",
];

/// `args` with the entries at `secret_args` and every value after a [`SECRET_FLAGS`] flag replaced
/// by [`REDACTED`].
pub fn args(args: &[String], secret_args: &[usize]) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len());
    let mut redact_next = false;
    for (i, arg) in args.iter().enumerate() {
        if redact_next || secret_args.contains(&i) {
            out.push(REDACTED.to_owned());
            redact_next = false;
            continue;
        }
        if SECRET_FLAGS.contains(&arg.as_str()) {
            redact_next = true;
            out.push(arg.clone());
            continue;
        }
        match arg.split_once('=') {
            Some((flag, _)) if SECRET_FLAGS.contains(&flag) => {
                out.push(format!("{flag}={REDACTED}"));
            }
            _ => out.push(arg.clone()),
        }
    }
    out
}

/// One env entry for display: secret values (`None`) become [`REDACTED`].
pub fn env_entry(name: &str, value: Option<&str>) -> String {
    format!("{name}={}", value.unwrap_or(REDACTED))
}

/// Free text (stderr) with URL userinfo and secret-ish `key=value` / `key: value` values redacted.
pub fn text(s: &str) -> String {
    redact_kv(&redact_userinfo(s))
}

/// `scheme://user:pass@host` → `scheme://<redacted>@host`.
fn redact_userinfo(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find("://") {
        let (head, tail) = rest.split_at(pos + 3);
        out.push_str(head);
        // The authority ends at the first `/`, `?`, `#` or whitespace.
        let end = tail
            .find(|c: char| c == '/' || c == '?' || c == '#' || c.is_whitespace())
            .unwrap_or(tail.len());
        let authority = &tail[..end];
        match authority.rfind('@') {
            Some(at) => {
                out.push_str(REDACTED);
                out.push_str(&authority[at..]);
            }
            None => out.push_str(authority),
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

fn is_key_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// `password=hunter2` → `password=<redacted>`; `token: abc` → `token: <redacted>`.
fn redact_kv(s: &str) -> String {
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
        // A key starts here: read it.
        let mut j = i;
        while j < chars.len() && is_key_char(chars[j]) {
            j += 1;
        }
        let key: String = chars[i..j].iter().collect();
        out.push_str(&key);
        let lower = key.to_ascii_lowercase();
        let secretish = SECRET_KEYS.iter().any(|k| lower.contains(k));
        let sep = chars.get(j).copied();
        if secretish && matches!(sep, Some('=') | Some(':')) {
            out.push(chars[j]);
            j += 1;
            if sep == Some(':') && chars.get(j) == Some(&' ') {
                out.push(' ');
                j += 1;
            }
            let quote = chars.get(j).copied().filter(|c| *c == '"' || *c == '\'');
            let value_start = j;
            if let Some(q) = quote {
                j += 1;
                while j < chars.len() && chars[j] != q {
                    j += 1;
                }
                j = (j + 1).min(chars.len());
            } else {
                while j < chars.len()
                    && !chars[j].is_whitespace()
                    && !matches!(chars[j], '&' | ',' | ';' | ')' | '}' | ']')
                {
                    j += 1;
                }
            }
            if j > value_start {
                match quote {
                    Some(q) => {
                        out.push(q);
                        out.push_str(REDACTED);
                        out.push(q);
                    }
                    None => out.push_str(REDACTED),
                }
            }
        }
        i = j;
    }
    out
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    fn v(xs: &[&str]) -> Vec<String> {
        xs.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn args_redacts_flags_indexes_and_equals_forms() {
        let a = v(&[
            "cloud",
            "auth",
            "login",
            "--api-key",
            "K",
            "--api-secret",
            "S",
            "--password=P",
            "positional-secret",
        ]);
        assert_eq!(
            args(&a, &[8]),
            v(&[
                "cloud",
                "auth",
                "login",
                "--api-key",
                REDACTED,
                "--api-secret",
                REDACTED,
                "--password=<redacted>",
                REDACTED,
            ])
        );
    }

    #[test]
    fn trailing_secret_flag_has_nothing_to_redact() {
        assert_eq!(args(&v(&["x", "--password"]), &[]), v(&["x", "--password"]));
    }

    #[test]
    fn text_redacts_userinfo() {
        assert_eq!(
            text("connect https://default:hunter2@db.example:8443/path failed"),
            "connect https://<redacted>@db.example:8443/path failed"
        );
        assert_eq!(
            text("no creds http://db.example/x"),
            "no creds http://db.example/x"
        );
    }

    #[test]
    fn text_redacts_secretish_pairs() {
        assert_eq!(
            text("password=hunter2 user=default"),
            "password=<redacted> user=default"
        );
        assert_eq!(
            text("api_secret: abc123, region=us"),
            "api_secret: <redacted>, region=us"
        );
        assert_eq!(text(r#"token="a b c" next"#), r#"token="<redacted>" next"#);
        assert_eq!(
            text("CLICKHOUSE_PASSWORD=x"),
            "CLICKHOUSE_PASSWORD=<redacted>"
        );
        assert_eq!(text("keyword=fine"), "keyword=fine");
        assert_eq!(
            text("ünïcode password=p ok"),
            "ünïcode password=<redacted> ok"
        );
    }
}
