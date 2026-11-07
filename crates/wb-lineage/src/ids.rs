//! Deterministic node and edge ids, and the credential-free pieces endpoint ids are built from.

use std::sync::LazyLock;

use regex::Regex;

use crate::model::{EdgeId, EdgeKind, NodeId};

/// A name part containing `.` or `` ` `` is backtick-quoted with `` ` `` doubled.
pub fn quote_part(part: &str) -> String {
    if part.contains('.') || part.contains('`') {
        format!("`{}`", part.replace('`', "``"))
    } else {
        part.to_string()
    }
}

/// `t:<db>.<name>`: every `system.tables` object and `Missing` references to one.
pub fn table(database: &str, name: &str) -> NodeId {
    NodeId(format!("t:{}.{}", quote_part(database), quote_part(name)))
}

/// `d:<name>`: a dictionary defined in a config file (empty database).
pub fn config_dictionary(name: &str) -> NodeId {
    NodeId(format!("d:{}", quote_part(name)))
}

/// `p:<pipe uuid>`.
pub fn pipe(id: &str) -> NodeId {
    NodeId(format!("p:{id}"))
}

/// `db:<name>`: an external database engine (MaterializedPostgreSQL, PostgreSQL, MySQL, …).
pub fn database(name: &str) -> NodeId {
    NodeId(format!("db:{}", quote_part(name)))
}

/// `x:<scheme>:<key>`: endpoints and table functions.
pub fn external(scheme: &str, key: &str) -> NodeId {
    NodeId(format!("x:{scheme}:{key}"))
}

/// `<from>-><to>:<kind>`.
pub fn edge(from: &NodeId, to: &NodeId, kind: EdgeKind) -> EdgeId {
    EdgeId(format!("{from}->{to}:{kind:?}"))
}

/// A URL reduced to scheme, host (with port) and path: userinfo, query string and fragment are gone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CleanUrl {
    pub scheme: String,
    pub host: String,
    pub path: String,
}

pub fn parse_url(raw: &str) -> Option<CleanUrl> {
    let raw = raw.trim();
    let (scheme, rest) = raw.split_once("://")?;
    if scheme.is_empty()
        || !scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
    {
        return None;
    }
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let (authority, path) = match rest.find('/') {
        Some(index) => rest.split_at(index),
        None => (rest, ""),
    };
    Some(CleanUrl {
        scheme: scheme.to_ascii_lowercase(),
        host: strip_userinfo(authority).to_string(),
        path: path.to_string(),
    })
}

/// `user:pw@host:port` → `host:port`.
pub fn strip_userinfo(authority: &str) -> &str {
    authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host)
}

/// The path up to (not including) the first glob character.
pub fn until_glob(path: &str) -> &str {
    path.find(['*', '?', '{', '['])
        .map_or(path, |index| &path[..index])
}

/// `<host><path up to the first glob>`, the key of an object-storage or URL endpoint.
pub fn object_key(url: &CleanUrl) -> String {
    format!("{}{}", url.host, until_glob(&url.path))
}

/// The id key of a Kafka topic: sorted, de-duplicated brokers, then the topic.
pub fn kafka_key(brokers: &str, topic: &str) -> String {
    let mut list: Vec<&str> = brokers
        .split(',')
        .map(|broker| strip_userinfo(broker.trim()))
        .filter(|broker| !broker.is_empty())
        .collect();
    list.sort_unstable();
    list.dedup();
    format!("{}/{}", list.join(","), topic.trim())
}

static URL_USERINFO: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)\b([a-z][a-z0-9+.\-]*://)[^/@\s'`]*@").ok());
static URL_QUERY: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)(\b[a-z][a-z0-9+.\-]*://[^\s'`?]*)\?[^\s'`]*").ok());
static ACCESS_KEY: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\b(AKIA|ASIA)[0-9A-Z]{12,}").ok());

/// Free text from the server (exceptions) with URL userinfo, URL query strings, AWS key ids and `[HIDDEN]`
/// markers removed, and long text cut.
pub fn sanitize_text(text: &str) -> String {
    sanitize_text_to(text, 600)
}

/// [`sanitize_text`], cut at `limit` characters (WB-038's inspector keeps 2 000).
pub fn sanitize_text_to(text: &str, limit: usize) -> String {
    let mut out = text.replace("'[HIDDEN]'", "''").replace("[HIDDEN]", "");
    if let Some(re) = URL_USERINFO.as_ref() {
        out = re.replace_all(&out, "$1").into_owned();
    }
    if let Some(re) = URL_QUERY.as_ref() {
        out = re.replace_all(&out, "$1").into_owned();
    }
    if let Some(re) = ACCESS_KEY.as_ref() {
        out = re.replace_all(&out, "<key id>").into_owned();
    }
    if out.chars().count() > limit {
        out = out.chars().take(limit).collect::<String>() + "…";
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(table("raw", "events").0, "t:raw.events");
        assert_eq!(table("mart", ".inner_id.x").0, "t:mart.`.inner_id.x`");
        assert_eq!(table("a`b", "c").0, "t:`a``b`.c");
        assert_eq!(config_dictionary("geo").0, "d:geo");
    }

    #[test]
    fn urls_lose_credentials() {
        let url = parse_url("https://user:pw@bucket.invalid:443/a/b/*.csv?X-Amz-Signature=1#f");
        assert_eq!(
            url,
            Some(CleanUrl {
                scheme: "https".into(),
                host: "bucket.invalid:443".into(),
                path: "/a/b/*.csv".into()
            })
        );
        assert_eq!(
            url.map(|url| object_key(&url)).as_deref(),
            Some("bucket.invalid:443/a/b/")
        );
        assert_eq!(parse_url("not a url"), None);
    }

    #[test]
    fn kafka_keys_sort_brokers() {
        assert_eq!(
            kafka_key("b:9092, a:9092,b:9092", "events"),
            "a:9092,b:9092/events"
        );
    }

    #[test]
    fn text_sanitizer() {
        let text = "failed https://u:p@h.invalid/x?sig=AKIAABCDEFGHIJKLMNOP for '[HIDDEN]' AKIAABCDEFGHIJKLMNOP";
        let clean = sanitize_text(text);
        assert!(
            !clean.contains("u:p@")
                && !clean.contains("AKIA")
                && !clean.contains("HIDDEN")
                && !clean.contains("sig")
        );
        assert!(clean.contains("https://h.invalid/x"));
    }
}
