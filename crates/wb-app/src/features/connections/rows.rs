//! The tab's rows: Live rows from `system.processes` and Last N hours rows from `query_log`,
//! decoded by column name, classified, and the history merged into client groups by
//! (user, class, product, address) with the raw variants kept for the inspector.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Deserializer};
use wb_core::TargetId;
use wb_core::consumers::{ClientGroup, ConsumerStore};

use super::classify::{ClientClass, ClientKind, ClientRow, address_display, classify, rules};

/// A `UInt8` flag or a `Bool`.
fn flag<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::Bool(b) => b,
        serde_json::Value::Number(n) => n.as_u64().unwrap_or(0) != 0,
        serde_json::Value::String(s) => s == "1" || s == "true",
        _ => false,
    })
}

/// One `system.processes` row (the Live statement's columns).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct LiveRow {
    pub query_id: String,
    pub user: String,
    pub client_name: String,
    pub http_user_agent: String,
    pub interface: u64,
    pub address: String,
    pub client_hostname: String,
    pub elapsed: f64,
    pub read_rows: u64,
    pub read_bytes: u64,
    pub memory_usage: i64,
    pub query_kind: String,
    pub query: String,
    #[serde(deserialize_with = "flag")]
    pub is_cancelled: bool,
    pub current_database: String,
    pub log_comment: String,
    /// Cloud only (`hostName()`).
    pub replica: Option<String>,
}

impl LiveRow {
    fn client(&self) -> ClientRow {
        ClientRow {
            user: self.user.clone(),
            client_name: self.client_name.clone(),
            http_user_agent: self.http_user_agent.clone(),
            interface: self.interface,
            query: self.query.clone(),
            log_comment: self.log_comment.clone(),
        }
    }

    /// The query's first line, for the table.
    pub fn first_line(&self) -> &str {
        self.query
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("")
    }
}

/// A Live row with its classification.
#[derive(Clone, Debug, PartialEq)]
pub struct Live {
    pub row: LiveRow,
    pub class: ClientClass,
}

/// Classifies Live rows (newest fetch, longest-running first as the server sorted them).
pub fn classify_live(rows: Vec<LiveRow>) -> Vec<Live> {
    rows.into_iter()
        .map(|row| {
            let class = classify(&row.client(), rules());
            Live { row, class }
        })
        .collect()
}

/// One `query_log` aggregation row.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct HistoryRow {
    pub user: String,
    pub client_name: String,
    pub http_user_agent: String,
    pub interface: u64,
    pub address: String,
    pub client_hostname: String,
    pub queries: u64,
    pub errors: u64,
    pub read_bytes: u64,
    pub written_rows: u64,
    pub total_duration_ms: u64,
    pub first_seen: String,
    pub last_seen: String,
    pub query_kinds: Vec<String>,
    pub tables: Vec<String>,
}

/// One merged client group of Last N hours.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    /// Stable, `/`-free: the element-key part and the selection id.
    pub key: String,
    pub class: ClientClass,
    pub user: String,
    /// As shown (`address_display`).
    pub address: String,
    pub interfaces: BTreeSet<u64>,
    pub queries: u64,
    pub errors: u64,
    pub read_bytes: u64,
    pub written_rows: u64,
    pub last_seen: String,
    /// Every table read or written, in first-seen order.
    pub tables: Vec<String>,
    /// The raw rows merged into it.
    pub variants: Vec<HistoryRow>,
}

impl Group {
    /// What `ConsumerStore::matching` compares.
    pub fn client_group(&self) -> ClientGroup {
        ClientGroup {
            user: self.user.clone(),
            class: self.class.class.name().to_owned(),
            product: self.class.product.clone(),
            address: self.address.clone(),
        }
    }

    /// The client column's text: the product, with its version when all variants agree.
    pub fn client_label(&self) -> String {
        match &self.class.version {
            Some(v) if self.class.class != ClientKind::Agent => {
                format!("{} {v}", self.class.product)
            }
            _ => self.class.product.clone(),
        }
    }
}

/// FNV-1a over the parts: a short, stable key that never holds a `/` (or the user's name).
pub fn group_key(parts: &[&str]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for p in parts {
        for b in p.bytes().chain(std::iter::once(0)) {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    format!("{h:016x}")
}

/// Merges `rows` into client groups, newest last seen first.
pub fn group(rows: &[HistoryRow]) -> Vec<Group> {
    let mut by: BTreeMap<String, Group> = BTreeMap::new();
    for r in rows {
        let class = classify(
            &ClientRow {
                user: r.user.clone(),
                client_name: r.client_name.clone(),
                http_user_agent: r.http_user_agent.clone(),
                interface: r.interface,
                query: String::new(),
                log_comment: String::new(),
            },
            rules(),
        );
        let address = address_display(&r.address, &r.client_hostname);
        let key = group_key(&[&r.user, class.class.name(), &class.product, &address]);
        let g = by.entry(key.clone()).or_insert_with(|| Group {
            key,
            class: class.clone(),
            user: r.user.clone(),
            address: address.clone(),
            interfaces: BTreeSet::new(),
            queries: 0,
            errors: 0,
            read_bytes: 0,
            written_rows: 0,
            last_seen: String::new(),
            tables: Vec::new(),
            variants: Vec::new(),
        });
        if g.class.version != class.version {
            g.class.version = None;
        }
        g.interfaces.insert(r.interface);
        g.queries += r.queries;
        g.errors += r.errors;
        g.read_bytes += r.read_bytes;
        g.written_rows += r.written_rows;
        if r.last_seen > g.last_seen {
            g.last_seen = r.last_seen.clone();
        }
        for t in &r.tables {
            if !g.tables.contains(t) {
                g.tables.push(t.clone());
            }
        }
        g.variants.push(r.clone());
    }
    let mut out: Vec<Group> = by.into_values().collect();
    out.sort_by(|a, b| {
        b.last_seen
            .cmp(&a.last_seen)
            .then(b.queries.cmp(&a.queries))
            .then(a.key.cmp(&b.key))
    });
    out
}

/// The groups to show: pinned ones first (in pin order), then by last seen, filtered by
/// `search` (case-insensitive, over client, user, address, raw names and tables).
pub fn shown<'a>(
    groups: &'a [Group],
    search: &str,
    pins: &ConsumerStore,
    target: &TargetId,
) -> Vec<&'a Group> {
    let q = search.trim().to_lowercase();
    let mut v: Vec<&Group> = groups
        .iter()
        .filter(|g| {
            q.is_empty()
                || [
                    g.class.product.as_str(),
                    g.user.as_str(),
                    g.address.as_str(),
                    g.class.class.label(),
                ]
                .iter()
                .any(|s| s.to_lowercase().contains(&q))
                || pins
                    .matching(target, &g.client_group())
                    .is_some_and(|p| p.name.to_lowercase().contains(&q))
                || g.tables.iter().any(|t| t.to_lowercase().contains(&q))
                || g.variants.iter().any(|r| {
                    r.client_name.to_lowercase().contains(&q)
                        || r.http_user_agent.to_lowercase().contains(&q)
                })
        })
        .collect();
    // A stable sort keeps last-seen order inside each half.
    v.sort_by_key(|g| pins.matching(target, &g.client_group()).is_none());
    v
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use wb_core::consumers::ConsumerPin;

    fn row(user: &str, ua: &str, addr: &str, last: &str, q: u64) -> HistoryRow {
        HistoryRow {
            user: user.into(),
            http_user_agent: ua.into(),
            interface: 2,
            address: addr.into(),
            queries: q,
            last_seen: last.into(),
            tables: vec!["shop.orders".into()],
            ..HistoryRow::default()
        }
    }

    #[test]
    fn variants_merge_by_class_product_user_and_address() {
        let rows = vec![
            row(
                "svc",
                "clickhouse-connect/0.8.1 (lv:py/3.11)",
                "::ffff:10.0.8.3",
                "2026-11-06 12:04:51",
                10,
            ),
            row(
                "svc",
                "clickhouse-connect/0.8.2 (lv:py/3.12)",
                "10.0.8.3",
                "2026-11-06 12:00:00",
                5,
            ),
            row(
                "grafana_ro",
                "grafana/11.0",
                "10.0.9.12",
                "2026-11-06 12:04:52",
                1,
            ),
        ];
        let g = group(&rows);
        assert_eq!(g.len(), 2);
        assert_eq!(g[0].class.product, "Grafana");
        assert_eq!(g[1].queries, 15);
        assert_eq!(g[1].variants.len(), 2);
        assert_eq!(g[1].address, "10.0.8.3");
        assert_eq!(g[1].class.version, None, "versions differ");
        assert!(!g[0].key.contains('/'));
        assert_eq!(g[0].key, group(&rows)[0].key, "stable");
    }

    #[test]
    fn pinned_groups_list_first_and_search_filters() {
        let target = TargetId::LocalClickHouse {
            project: "/fixture/acme".into(),
            name: "default".into(),
        };
        let rows = vec![
            row(
                "grafana_ro",
                "grafana/11.0",
                "10.0.9.12",
                "2026-11-06 12:04:52",
                1,
            ),
            row(
                "svc",
                "clickhouse-connect/0.8.1",
                "10.0.8.3",
                "2026-11-06 12:00:00",
                5,
            ),
        ];
        let g = group(&rows);
        let mut pins = ConsumerStore::new();
        assert_eq!(shown(&g, "", &pins, &target)[0].user, "grafana_ro");
        pins.add(ConsumerPin::for_group(
            target.clone(),
            "orders-api",
            &g[1].client_group(),
        ));
        assert_eq!(shown(&g, "", &pins, &target)[0].user, "svc");
        assert_eq!(shown(&g, "orders-api", &pins, &target).len(), 1);
        assert_eq!(shown(&g, "GRAFANA", &pins, &target).len(), 1);
        assert_eq!(shown(&g, "nothing", &pins, &target).len(), 0);
    }
}
