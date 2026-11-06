//! `cloud saved-query list|get|create|update|delete … --json` (design/03-chctl-contract.md, WB-028).
//!
//! - `list SERVICE_ID --org-id O --limit 100 [--cursor C] --json` → [`SavedQueryPage`]
//!   (`result[]` of `{ id, name, database }`, `limit`, `totalCount`, `nextCursor` while more
//!   pages exist).
//! - `get` / `create` / `update` print the Cloud API's `PublicSavedQuery` ([`SavedQuery`]).
//! - `create` and `update` read the SQL from stdin (`--sql-file -`), never argv; `update`
//!   replaces the whole definition, so the builders always pass the name, database and every
//!   parameter. `--param k=v` values go in argv: chctl has no other form for them (they are
//!   defaults, not secrets).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::invocation::Invocation;
use crate::secret::Secret;

/// The page size the app asks for (chctl's maximum).
pub const PAGE: u32 = 100;
/// Saved-query calls' timeout.
pub const TIMEOUT: Duration = Duration::from_secs(30);

/// One `list` page.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedQueryPage {
    #[serde(default)]
    pub result: Vec<SavedQueryItem>,
    #[serde(default)]
    pub next_cursor: Option<String>,
    #[serde(default)]
    pub total_count: Option<u64>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// One row of a `list` page.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SavedQueryItem {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub database: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// A saved query (`PublicSavedQuery`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SavedQuery {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub sql: String,
    #[serde(default)]
    pub database: Option<String>,
    #[serde(default, deserialize_with = "params_or_null")]
    pub parameters: BTreeMap<String, String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn params_or_null<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<BTreeMap<String, String>, D::Error> {
    Ok(Option::<BTreeMap<String, String>>::deserialize(d)?.unwrap_or_default())
}

/// What `create` and `update` send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedQueryWrite {
    pub name: String,
    pub database: String,
    pub sql: String,
    pub parameters: BTreeMap<String, String>,
}

fn base(verb: &str, service: &str) -> Vec<String> {
    vec![
        "cloud".into(),
        "saved-query".into(),
        verb.into(),
        service.into(),
    ]
}

fn finish(args: Vec<String>, cwd: Option<PathBuf>, label: String) -> Invocation {
    let inv = Invocation::new(args).json().timeout(TIMEOUT).label(label);
    match cwd {
        Some(d) => inv.cwd(d),
        None => inv,
    }
}

/// `cloud saved-query list SERVICE --org-id O --limit 100 [--cursor C] --json`.
pub fn list(service: &str, org: &str, cursor: Option<&str>, cwd: Option<PathBuf>) -> Invocation {
    let mut a = base("list", service);
    a.extend([
        "--org-id".into(),
        org.into(),
        "--limit".into(),
        PAGE.to_string(),
    ]);
    if let Some(c) = cursor {
        a.extend(["--cursor".into(), c.into()]);
    }
    finish(a, cwd, "List saved queries".into())
}

/// `cloud saved-query get SERVICE ID --org-id O --json`.
pub fn get(service: &str, id: &str, org: &str, cwd: Option<PathBuf>) -> Invocation {
    let mut a = base("get", service);
    a.extend([id.into(), "--org-id".into(), org.into()]);
    finish(a, cwd, "Open saved query".into())
}

fn write_tail(a: &mut Vec<String>, w: &SavedQueryWrite, name_flag: &str) {
    a.extend([
        name_flag.into(),
        w.name.clone(),
        "--database".into(),
        w.database.clone(),
        "--sql-file".into(),
        "-".into(),
    ]);
    for (k, v) in &w.parameters {
        a.extend(["--param".into(), format!("{k}={v}")]);
    }
}

/// `cloud saved-query create SERVICE --org-id O --name N --database D --sql-file - [--param k=v]…
/// --json`, SQL on stdin; mutating.
pub fn create(service: &str, org: &str, w: &SavedQueryWrite, cwd: Option<PathBuf>) -> Invocation {
    let mut a = base("create", service);
    a.extend(["--org-id".into(), org.into()]);
    write_tail(&mut a, w, "--name");
    finish(a, cwd, format!("Save “{}” to Cloud", w.name))
        .mutating()
        .stdin_secret(Secret::new(w.sql.clone()))
}

/// `cloud saved-query update SERVICE ID --org-id O --new-name N --database D --sql-file -
/// [--param k=v]… --json`, SQL on stdin; mutating. Every field and parameter is passed, because
/// an update replaces the whole saved query.
pub fn update(
    service: &str,
    id: &str,
    org: &str,
    w: &SavedQueryWrite,
    cwd: Option<PathBuf>,
) -> Invocation {
    let mut a = base("update", service);
    a.extend([id.into(), "--org-id".into(), org.into()]);
    write_tail(&mut a, w, "--new-name");
    finish(a, cwd, format!("Update saved query “{}”", w.name))
        .mutating()
        .stdin_secret(Secret::new(w.sql.clone()))
}

/// `cloud saved-query delete SERVICE ID --org-id O --json`; mutating.
pub fn delete(service: &str, id: &str, org: &str, cwd: Option<PathBuf>) -> Invocation {
    let mut a = base("delete", service);
    a.extend([id.into(), "--org-id".into(), org.into()]);
    finish(a, cwd, "Delete saved query".into()).mutating()
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        let p = crate::fake::fixtures_dir().join("chctl").join(name);
        std::fs::read_to_string(p).expect("read fixture")
    }

    #[test]
    fn decodes_both_list_pages() {
        let p: SavedQueryPage = crate::decode(&fixture("cloud-saved-query-list.json")).unwrap();
        assert_eq!(p.result.len(), 3);
        assert_eq!(p.result[0].name, "Order count");
        assert_eq!(p.result[0].database.as_deref(), Some("shop"));
        assert_eq!(p.next_cursor.as_deref(), Some("cursor-page-2"));
        assert_eq!(p.total_count, Some(4));
        assert!(p.extra.contains_key("limit"));
        let p2: SavedQueryPage =
            crate::decode(&fixture("cloud-saved-query-list-page2.json")).unwrap();
        assert_eq!(p2.result.len(), 1);
        assert_eq!(p2.next_cursor, None);
        let empty: SavedQueryPage =
            crate::decode(&fixture("cloud-saved-query-list.empty.json")).unwrap();
        assert!(empty.result.is_empty() && empty.next_cursor.is_none());
        let looping: SavedQueryPage =
            crate::decode(&fixture("cloud-saved-query-list-loop.json")).unwrap();
        assert_eq!(looping.next_cursor.as_deref(), Some("cursor-page-2"));
    }

    #[test]
    fn decodes_get_and_create() {
        let q: SavedQuery = crate::decode(&fixture("cloud-saved-query-get.json")).unwrap();
        assert_eq!(q.name, "Order count");
        assert!(q.sql.contains("{since:DateTime}"));
        assert_eq!(q.database.as_deref(), Some("shop"));
        assert_eq!(q.parameters.len(), 2);
        assert_eq!(q.parameters["status"], "paid");
        let c: SavedQuery = crate::decode(&fixture("cloud-saved-query-create.json")).unwrap();
        assert_eq!(c.id, "00000000-0000-4000-8000-000000000105");
        assert_eq!(c.parameters.len(), 1);
        // Missing or null parameters decode empty.
        let bare: SavedQuery = crate::decode(r#"{"id":"x","parameters":null}"#).unwrap();
        assert!(bare.parameters.is_empty() && bare.sql.is_empty());
    }

    #[test]
    fn decodes_the_auth_error_envelope() {
        let v: Value = serde_json::from_str(&fixture("cloud-saved-query-error-auth.json")).unwrap();
        let env = crate::envelope::ErrorEnvelope::from_raw(&v).expect("envelope");
        assert_eq!(env.code, "auth_required");
        assert!(env.message.contains("read-only"));
    }

    fn write() -> SavedQueryWrite {
        SavedQueryWrite {
            name: "Order count".into(),
            database: "shop".into(),
            sql: "SELECT count() FROM shop.orders WHERE status = {status:String}".into(),
            parameters: BTreeMap::from([
                ("since".into(), "2026-11-01".into()),
                ("status".into(), "paid".into()),
            ]),
        }
    }

    #[test]
    fn builders_put_sql_on_stdin_and_every_param_in_argv() {
        let c = create("svc", "org", &write(), None);
        assert_eq!(
            c.args,
            [
                "cloud",
                "saved-query",
                "create",
                "svc",
                "--org-id",
                "org",
                "--name",
                "Order count",
                "--database",
                "shop",
                "--sql-file",
                "-",
                "--param",
                "since=2026-11-01",
                "--param",
                "status=paid",
                "--json"
            ]
        );
        assert!(c.mutating);
        assert_eq!(
            c.stdin_secret.as_ref().map(Secret::expose),
            Some(write().sql.as_str())
        );
        assert!(c.args.iter().all(|a| !a.contains("SELECT")));
        let u = update("svc", "q1", "org", &write(), None);
        assert_eq!(
            &u.args[..7],
            [
                "cloud",
                "saved-query",
                "update",
                "svc",
                "q1",
                "--org-id",
                "org"
            ]
        );
        assert!(u.args.contains(&"--new-name".to_owned()) && u.mutating);
        assert!(u.stdin_secret.is_some());
        let d = delete("svc", "q1", "org", None);
        assert!(d.mutating && d.stdin_secret.is_none());
        assert_eq!(d.args.last().map(String::as_str), Some("--json"));
    }

    #[test]
    fn list_and_get_are_reads() {
        let l = list("svc", "org", None, None);
        assert_eq!(
            l.args,
            [
                "cloud",
                "saved-query",
                "list",
                "svc",
                "--org-id",
                "org",
                "--limit",
                "100",
                "--json"
            ]
        );
        assert!(!l.mutating);
        let l2 = list("svc", "org", Some("c2"), None);
        assert!(l2.args.windows(2).any(|w| w == ["--cursor", "c2"]));
        let g = get("svc", "q1", "org", None);
        assert_eq!(g.args[..5], ["cloud", "saved-query", "get", "svc", "q1"]);
    }
}
