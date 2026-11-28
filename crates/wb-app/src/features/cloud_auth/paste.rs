//! Pure `.env` and `KEY:SECRET` paste parser for ClickHouse Cloud API key credentials.
//!
//! ClickHouse Cloud console exports API credentials as `.env` snippets
//! (`CLICKHOUSE_CLOUD_API_KEY=...` / `CLICKHOUSE_CLOUD_API_SECRET=...`, optionally prefixed
//! with `export ` or quoted). Users also paste `KEY:SECRET` pairs on a single line.

use wb_chctl::Secret;

/// Specificity rank for recognized API-key environment variable names (higher wins).
fn key_rank(name: &str) -> Option<u8> {
    match name {
        "CLICKHOUSE_CLOUD_API_KEY" => Some(3),
        "CLICKHOUSE_API_KEY" => Some(2),
        "API_KEY" => Some(1),
        _ => None,
    }
}

/// Specificity rank for recognized API-secret environment variable names (higher wins).
fn secret_rank(name: &str) -> Option<u8> {
    match name {
        "CLICKHOUSE_CLOUD_API_SECRET" => Some(3),
        "CLICKHOUSE_API_SECRET" => Some(2),
        "API_SECRET" => Some(1),
        _ => None,
    }
}

fn is_recognized_var(name: &str) -> bool {
    key_rank(name).is_some() || secret_rank(name).is_some()
}

/// Parses a pasted ClickHouse Cloud `.env` block or `KEY:SECRET` pair into `(key_id, secret)`.
///
/// Accepts:
/// - `.env` assignments for `CLICKHOUSE_CLOUD_API_KEY` / `CLICKHOUSE_API_KEY` / `API_KEY` and
///   `CLICKHOUSE_CLOUD_API_SECRET` / `CLICKHOUSE_API_SECRET` / `API_SECRET` (with optional
///   `export `, surrounding whitespace, single/double quotes, and `#` comments).
/// - Single-line `KEY:SECRET` pairs (ignoring URLs and `KEY=VALUE` lines).
///
/// Returns `None` if either the key or secret is missing or empty.
pub fn parse_key_paste(input: &str) -> Option<(String, Secret)> {
    if let Some(pair) = parse_env_block(input) {
        return Some(pair);
    }
    if let Some(pair) = parse_single_line_env(input) {
        return Some(pair);
    }
    parse_colon_pair(input)
}

fn parse_env_block(input: &str) -> Option<(String, Secret)> {
    let mut key: Option<(u8, String)> = None;
    let mut secret: Option<(u8, String)> = None;

    for raw_line in input.lines() {
        let Some((name, value)) = parse_env_line(raw_line) else {
            continue;
        };
        if value.is_empty() {
            continue;
        }
        if let Some(rank) = key_rank(&name)
            && key.as_ref().is_none_or(|(prev, _)| rank >= *prev)
        {
            key = Some((rank, value));
        } else if let Some(rank) = secret_rank(&name)
            && secret.as_ref().is_none_or(|(prev, _)| rank >= *prev)
        {
            secret = Some((rank, value));
        }
    }

    match (key, secret) {
        (Some((_, k)), Some((_, s))) if !k.is_empty() && !s.is_empty() => Some((k, Secret::new(s))),
        _ => None,
    }
}

/// Fallback for single-line text inputs that flatten pasted newlines into spaces, e.g.
/// `CLICKHOUSE_CLOUD_API_KEY=foo CLICKHOUSE_CLOUD_API_SECRET=bar`.
fn parse_single_line_env(input: &str) -> Option<(String, Secret)> {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed.contains('\n') || trimmed.contains('\r') {
        return None;
    }
    let tokens = split_shell_tokens(trimmed)?;
    let mut key: Option<(u8, String)> = None;
    let mut secret: Option<(u8, String)> = None;

    for token in tokens {
        if token.eq_ignore_ascii_case("export") {
            continue;
        }
        let Some((lhs, rhs)) = token.split_once('=') else {
            continue;
        };
        let name = lhs.trim().to_ascii_uppercase();
        if !is_recognized_var(&name) {
            continue;
        }
        let value = parse_value(rhs)?;
        if value.is_empty() {
            continue;
        }
        if let Some(rank) = key_rank(&name)
            && key.as_ref().is_none_or(|(prev, _)| rank >= *prev)
        {
            key = Some((rank, value));
        } else if let Some(rank) = secret_rank(&name)
            && secret.as_ref().is_none_or(|(prev, _)| rank >= *prev)
        {
            secret = Some((rank, value));
        }
    }

    match (key, secret) {
        (Some((_, k)), Some((_, s))) if !k.is_empty() && !s.is_empty() => Some((k, Secret::new(s))),
        _ => None,
    }
}

#[derive(Clone, Copy)]
enum Quote {
    Single,
    Double,
}

/// Splits a single line on unquoted whitespace, stopping at an unquoted `#` comment.
fn split_shell_tokens(line: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<Quote> = None;
    let mut chars = line.chars().peekable();

    while let Some(c) = chars.next() {
        match quote {
            Some(Quote::Double) => {
                cur.push(c);
                if c == '\\' {
                    if let Some(escaped) = chars.next() {
                        cur.push(escaped);
                    }
                } else if c == '"' {
                    quote = None;
                }
            }
            Some(Quote::Single) => {
                cur.push(c);
                if c == '\'' {
                    quote = None;
                }
            }
            None => {
                if c == '#' && cur.is_empty() {
                    break;
                }
                if c.is_whitespace() {
                    if !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                    }
                } else {
                    if c == '"' {
                        quote = Some(Quote::Double);
                    } else if c == '\'' {
                        quote = Some(Quote::Single);
                    }
                    cur.push(c);
                }
            }
        }
    }
    if quote.is_some() {
        return None;
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    Some(out)
}

fn parse_env_line(raw: &str) -> Option<(String, String)> {
    let mut line = raw.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    if let Some(rest) = strip_export_prefix(line) {
        line = rest;
    }
    let (lhs, rhs) = line.split_once('=')?;
    let name = lhs.trim().to_ascii_uppercase();
    if !is_recognized_var(&name) {
        return None;
    }
    let value = parse_value(rhs)?;
    Some((name, value))
}

fn strip_export_prefix(line: &str) -> Option<&str> {
    let rest = line
        .strip_prefix("export")
        .or_else(|| line.strip_prefix("EXPORT"))?;
    let first = rest.chars().next()?;
    if first.is_whitespace() {
        Some(rest.trim_start())
    } else {
        None
    }
}

fn parse_value(raw: &str) -> Option<String> {
    let s = raw.trim_start();
    if let Some(rest) = s.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = rest.chars();
        let mut closed = false;
        while let Some(c) = chars.next() {
            match c {
                '"' => {
                    closed = true;
                    break;
                }
                '\\' => {
                    let next = chars.next()?;
                    match next {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        other => {
                            out.push('\\');
                            out.push(other);
                        }
                    }
                }
                other => out.push(other),
            }
        }
        if !closed {
            return None;
        }
        let trailing = chars.as_str().trim();
        if !trailing.is_empty() && !trailing.starts_with('#') {
            return None;
        }
        return Some(out);
    }
    if let Some(rest) = s.strip_prefix('\'') {
        let (inner, after) = rest.split_once('\'')?;
        let trailing = after.trim();
        if !trailing.is_empty() && !trailing.starts_with('#') {
            return None;
        }
        return Some(inner.to_owned());
    }
    // Unquoted value: strip a leading or whitespace-preceded `#` comment.
    let val = strip_inline_comment(s).trim();
    Some(val.to_owned())
}

fn strip_inline_comment(s: &str) -> &str {
    if s.starts_with('#') {
        return "";
    }
    let mut prev_ws = false;
    for (idx, c) in s.char_indices() {
        if c == '#' && prev_ws {
            return &s[..idx];
        }
        prev_ws = c.is_whitespace();
    }
    s
}

fn parse_colon_pair(input: &str) -> Option<(String, Secret)> {
    let trimmed = input.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('#')
        || trimmed.contains('\n')
        || trimmed.contains('\r')
    {
        return None;
    }
    let (k, s) = trimmed.split_once(':')?;
    let k = k.trim();
    let s = s.trim();
    if k.is_empty()
        || s.is_empty()
        || k.contains(char::is_whitespace)
        || k.contains('=')
        || s.starts_with("//")
        || s.contains(char::is_whitespace)
    {
        return None;
    }
    Some((k.to_owned(), Secret::new(s.to_owned())))
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn parses_clickhouse_cloud_env_block() {
        let input = "\
# Exported from ClickHouse Cloud console
CLICKHOUSE_CLOUD_API_KEY=00000000-0000-4000-8000-000000000009
CLICKHOUSE_CLOUD_API_SECRET=4b1d_super_secret
";
        let (key, secret) = parse_key_paste(input).expect("parsed");
        assert_eq!(key, "00000000-0000-4000-8000-000000000009");
        assert_eq!(secret.expose(), "4b1d_super_secret");
    }

    #[test]
    fn parses_export_quotes_whitespace_comments_and_aliases() {
        let input = "\r\n  # header comment\r\n\
            export CLICKHOUSE_API_KEY = \"key-with-quotes\" # inline comment\r\n\
            export CLICKHOUSE_API_SECRET = 'sec#ret-inside-quotes'   # another comment\r\n";
        let (key, secret) = parse_key_paste(input).expect("parsed");
        assert_eq!(key, "key-with-quotes");
        assert_eq!(secret.expose(), "sec#ret-inside-quotes");

        let short = "API_KEY=k1\nAPI_SECRET=s1\n";
        let (key, secret) = parse_key_paste(short).expect("parsed short");
        assert_eq!(key, "k1");
        assert_eq!(secret.expose(), "s1");
    }

    #[test]
    fn prefers_more_specific_env_names_when_aliases_coexist() {
        let input = "\
API_KEY=generic-key
CLICKHOUSE_CLOUD_API_KEY=cloud-key
CLICKHOUSE_CLOUD_API_SECRET=cloud-secret
API_SECRET=generic-secret
";
        let (key, secret) = parse_key_paste(input).expect("parsed");
        assert_eq!(key, "cloud-key");
        assert_eq!(secret.expose(), "cloud-secret");
    }

    #[test]
    fn parses_flattened_single_line_env_paste() {
        let input = "export CLICKHOUSE_CLOUD_API_KEY=\"k-flat\" export CLICKHOUSE_CLOUD_API_SECRET='s-flat'";
        let (key, secret) = parse_key_paste(input).expect("parsed");
        assert_eq!(key, "k-flat");
        assert_eq!(secret.expose(), "s-flat");
    }

    #[test]
    fn parses_single_line_key_colon_secret() {
        let (key, secret) =
            parse_key_paste("  00000000-0000-4000-8000-000000000009:4b1d_secret==  ")
                .expect("parsed");
        assert_eq!(key, "00000000-0000-4000-8000-000000000009");
        assert_eq!(secret.expose(), "4b1d_secret==");
    }

    #[test]
    fn rejects_missing_empty_or_non_credential_inputs() {
        for bad in [
            "",
            "   \n  ",
            "00000000-0000-4000-8000-000000000009",
            "CLICKHOUSE_CLOUD_API_KEY=only-key",
            "CLICKHOUSE_CLOUD_API_SECRET=only-secret",
            "CLICKHOUSE_CLOUD_API_KEY=\nCLICKHOUSE_CLOUD_API_SECRET=sec",
            "CLICKHOUSE_CLOUD_API_KEY=key\nCLICKHOUSE_CLOUD_API_SECRET=\"\"",
            "CLICKHOUSE_CLOUD_API_KEY=''\nCLICKHOUSE_CLOUD_API_SECRET=sec",
            "CLICKHOUSE_CLOUD_API_KEY=key # comment\nCLICKHOUSE_CLOUD_API_SECRET=# only comment",
            "https://console.clickhouse.cloud/signUp",
            "KEY:",
            ":SECRET",
            "API_KEY=foo:bar",
            "# KEY:SECRET",
        ] {
            assert!(parse_key_paste(bad).is_none(), "should reject {bad:?}");
        }
    }
}
