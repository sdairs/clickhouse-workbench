//! Client classification (WB-037 "Client classification"): pure. The rules are data
//! (`clients.toml`, compiled in), applied in order; the first match wins. Also the interface
//! names and the address display the tab uses.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde::Deserialize;

/// What a client is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
pub enum ClientKind {
    Agent,
    Cli,
    Workbench,
    Driver,
    Bi,
    Ide,
    Script,
    Browser,
    Cloud,
    Wire,
    Unknown,
}

impl ClientKind {
    /// The stored name (`ConsumerPin::class`) and the `--tree` text.
    pub fn name(self) -> &'static str {
        match self {
            ClientKind::Agent => "Agent",
            ClientKind::Cli => "Cli",
            ClientKind::Workbench => "Workbench",
            ClientKind::Driver => "Driver",
            ClientKind::Bi => "Bi",
            ClientKind::Ide => "Ide",
            ClientKind::Script => "Script",
            ClientKind::Browser => "Browser",
            ClientKind::Cloud => "Cloud",
            ClientKind::Wire => "Wire",
            ClientKind::Unknown => "Unknown",
        }
    }

    /// The short word the inspector shows.
    pub fn label(self) -> &'static str {
        match self {
            ClientKind::Agent => "agent",
            ClientKind::Cli => "CLI",
            ClientKind::Workbench => "this app",
            ClientKind::Driver => "driver",
            ClientKind::Bi => "BI tool",
            ClientKind::Ide => "IDE",
            ClientKind::Script => "script",
            ClientKind::Browser => "browser",
            ClientKind::Cloud => "Cloud console",
            ClientKind::Wire => "wire protocol",
            ClientKind::Unknown => "unknown",
        }
    }
}

/// The fields classification reads from a `system.processes` or `system.query_log` row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClientRow {
    pub user: String,
    pub client_name: String,
    pub http_user_agent: String,
    pub interface: u64,
    /// The query text (live rows only; `query_log` groups exclude the app's own).
    pub query: String,
    pub log_comment: String,
}

/// What [`classify`] decided.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientClass {
    pub class: ClientKind,
    pub product: String,
    /// The matched `name/version` token's version, when there is one.
    pub version: Option<String>,
    /// The `(agent=<id>)` of a clickhousectl user agent.
    pub agent: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    HttpUserAgent,
    ClientName,
    Interface,
    User,
    LogComment,
    Query,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Prefix,
    Contains,
    Token,
    Equals,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
enum Fields {
    One(Field),
    Many(Vec<Field>),
}

/// A list of values (each its own label) or a table of value = label.
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
enum Values {
    List(Vec<String>),
    Labelled(BTreeMap<String, String>),
}

/// One condition of a rule.
#[derive(Clone, Debug, Deserialize)]
pub struct Cond {
    field: Fields,
    op: Op,
    values: Values,
}

/// One rule of `clients.toml`.
#[derive(Clone, Debug, Deserialize)]
pub struct Rule {
    pub class: ClientKind,
    /// May use `{label}` and `{agent}`.
    pub product: String,
    any: Vec<Cond>,
    #[serde(default)]
    all: Vec<Cond>,
    #[serde(default)]
    agent: bool,
    #[serde(default)]
    with_client_name: bool,
}

#[derive(Deserialize)]
struct RuleFile {
    rule: Vec<Rule>,
}

/// The compiled-in rules.
pub const CLIENTS_TOML: &str = include_str!("clients.toml");

/// Parses a rules file.
pub fn parse_rules(text: &str) -> Result<Vec<Rule>, toml::de::Error> {
    toml::from_str::<RuleFile>(text).map(|f| f.rule)
}

/// The compiled-in rules, parsed once. A rules file that doesn't parse is a build-time bug the
/// unit tests catch; the app then classifies everything as Unknown.
pub fn rules() -> &'static [Rule] {
    static RULES: OnceLock<Vec<Rule>> = OnceLock::new();
    RULES.get_or_init(|| parse_rules(CLIENTS_TOML).unwrap_or_default())
}

fn field<'a>(row: &'a ClientRow, f: Field, iface: &'a str) -> &'a str {
    match f {
        Field::HttpUserAgent => &row.http_user_agent,
        Field::ClientName => &row.client_name,
        Field::Interface => iface,
        Field::User => &row.user,
        Field::LogComment => &row.log_comment,
        Field::Query => &row.query,
    }
}

/// Splits on whitespace and the punctuation user agents put between tokens.
fn tokens(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | ';' | ','))
        .filter(|t| !t.is_empty())
}

/// The version after `name/` in `token`, up to the token's end.
fn version_of(token: &str, name_len: usize) -> Option<String> {
    let rest = token.get(name_len..)?.strip_prefix('/')?;
    let v: String = rest
        .chars()
        .take_while(|c| !c.is_whitespace() && !matches!(c, '(' | ')' | ';' | ','))
        .collect();
    (!v.is_empty()).then_some(v)
}

/// `(value, version)` when `op` matches `hay` against `value`.
fn op_matches(op: Op, hay: &str, value: &str) -> Option<Option<String>> {
    match op {
        Op::Equals => (hay == value).then_some(None),
        Op::Contains => hay.contains(value).then_some(None),
        Op::Prefix => hay.starts_with(value).then(|| {
            let name = value.trim_end_matches('/');
            version_of(hay, name.len()).filter(|_| value.ends_with('/'))
        }),
        Op::Token => tokens(hay).find_map(|t| {
            let lower = t.to_ascii_lowercase();
            let v = value.to_ascii_lowercase();
            if lower == v {
                Some(None)
            } else if lower.starts_with(&format!("{v}/")) {
                Some(version_of(t, v.len()))
            } else {
                None
            }
        }),
    }
}

/// The matched value's label and version, for the first value of `c` that matches.
fn cond_matches(row: &ClientRow, c: &Cond, iface: &str) -> Option<(String, Option<String>)> {
    let fields: Vec<Field> = match &c.field {
        Fields::One(f) => vec![*f],
        Fields::Many(v) => v.clone(),
    };
    let values: Vec<(&str, &str)> = match &c.values {
        Values::List(v) => v.iter().map(|s| (s.as_str(), s.as_str())).collect(),
        Values::Labelled(m) => m.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect(),
    };
    for f in fields {
        let hay = field(row, f, iface);
        if hay.is_empty() {
            continue;
        }
        // The earliest token in the string wins for `token`, so `superset/4.0 clickhouse-connect/…`
        // is Superset whatever the table's order.
        if c.op == Op::Token {
            for t in tokens(hay) {
                for (v, label) in &values {
                    if let Some(ver) = op_matches(Op::Token, t, v) {
                        return Some(((*label).to_owned(), ver));
                    }
                }
            }
            continue;
        }
        for (v, label) in &values {
            if let Some(ver) = op_matches(c.op, hay, v) {
                return Some(((*label).to_owned(), ver));
            }
        }
    }
    None
}

/// The `<id>` of `(agent=<id>)` in a clickhousectl user agent.
pub fn agent_of(ua: &str) -> Option<String> {
    let start = ua.find("(agent=")? + "(agent=".len();
    let rest = &ua[start..];
    let id: String = rest.chars().take_while(|c| *c != ')').collect();
    let id = id.trim().to_owned();
    (!id.is_empty()).then_some(id)
}

/// Classifies `row` with `rules`: the first match wins; nothing matching is Unknown.
pub fn classify(row: &ClientRow, rules: &[Rule]) -> ClientClass {
    let iface = row.interface.to_string();
    for r in rules {
        let Some((label, version)) = r.any.iter().find_map(|c| cond_matches(row, c, &iface)) else {
            continue;
        };
        if !r.all.iter().all(|c| cond_matches(row, c, &iface).is_some()) {
            continue;
        }
        let agent = agent_of(&row.http_user_agent);
        if r.agent && agent.is_none() {
            continue;
        }
        let mut product = r
            .product
            .replace("{label}", &label)
            .replace("{agent}", agent.as_deref().unwrap_or(""));
        if r.with_client_name && !row.client_name.is_empty() {
            product = format!("{product} ({})", row.client_name);
        }
        return ClientClass {
            class: r.class,
            product,
            version,
            agent: if r.agent { agent } else { None },
        };
    }
    let raw = if !row.client_name.is_empty() {
        row.client_name.clone()
    } else if !row.http_user_agent.is_empty() {
        row.http_user_agent.chars().take(60).collect()
    } else {
        "unknown client".to_owned()
    };
    ClientClass {
        class: ClientKind::Unknown,
        product: raw,
        version: None,
        agent: None,
    }
}

/// ClickHouse's `interface` numbers.
pub fn interface_name(n: u64) -> String {
    match n {
        1 => "TCP".into(),
        2 => "HTTP".into(),
        3 => "gRPC".into(),
        4 => "MySQL".into(),
        5 => "PostgreSQL".into(),
        6 => "Local".into(),
        7 => "TCP interserver".into(),
        other => format!("other ({other})"),
    }
}

/// `::ffff:a.b.c.d` as `a.b.c.d`, loopback as "this machine", with `client_hostname` when
/// it is set.
pub fn address_display(address: &str, hostname: &str) -> String {
    let a = address.strip_prefix("::ffff:").unwrap_or(address);
    let a = if a == "::1" || a.starts_with("127.") || a == "localhost" {
        "this machine"
    } else if a.is_empty() || a == "::" {
        "—"
    } else {
        a
    };
    if hostname.is_empty() {
        a.to_owned()
    } else {
        format!("{a} ({hostname})")
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[derive(Deserialize)]
    struct Case {
        #[serde(default)]
        user: String,
        #[serde(default)]
        client_name: String,
        #[serde(default)]
        http_user_agent: String,
        #[serde(default)]
        interface: u64,
        #[serde(default)]
        query: String,
        #[serde(default)]
        log_comment: String,
        class: ClientKind,
        product: String,
        #[serde(default)]
        version: Option<String>,
        #[serde(default)]
        agent: Option<String>,
        #[serde(default)]
        note: String,
    }

    #[test]
    fn the_rules_parse() {
        let r = parse_rules(CLIENTS_TOML).expect("clients.toml");
        assert_eq!(r.len(), 18, "one entry per rule 1–18 (19 is the fallback)");
        assert_eq!(rules().len(), 18);
    }

    #[test]
    fn every_fixture_row_classifies_as_expected() {
        let cases: Vec<Case> = serde_json::from_str(include_str!(
            "../../../../../fixtures/connections/clients.json"
        ))
        .expect("clients.json");
        assert!(
            cases.len() >= 29,
            "one row per rule plus ten real-shaped strings"
        );
        for c in &cases {
            let row = ClientRow {
                user: c.user.clone(),
                client_name: c.client_name.clone(),
                http_user_agent: c.http_user_agent.clone(),
                interface: c.interface,
                query: c.query.clone(),
                log_comment: c.log_comment.clone(),
            };
            let got = classify(&row, rules());
            assert_eq!(
                (got.class, got.product.as_str()),
                (c.class, c.product.as_str()),
                "{}: {row:?}",
                c.note
            );
            if c.version.is_some() {
                assert_eq!(got.version, c.version, "{}", c.note);
            }
            assert_eq!(got.agent, c.agent, "{}", c.note);
        }
    }

    #[test]
    fn interfaces_and_addresses() {
        assert_eq!(interface_name(2), "HTTP");
        assert_eq!(interface_name(9), "other (9)");
        assert_eq!(address_display("::ffff:10.0.4.17", ""), "10.0.4.17");
        assert_eq!(address_display("::1", ""), "this machine");
        assert_eq!(address_display("::ffff:127.0.0.1", ""), "this machine");
        assert_eq!(address_display("10.0.8.3", "app-7"), "10.0.8.3 (app-7)");
    }
}
