//! Capture `FakeClickHouse` cassettes from a real server (WB-024-b).
//!
//! ```text
//! cargo run -p wb-query --features fake --example capture_http -- \
//!     --url http://127.0.0.1:8123 --out fixtures/http/26.9 [--only <case>]
//! ```
//!
//! Run it only against your own local server. Each case is sent exactly as `HttpDirect` sends it
//! (`request::params`), plus `session_timezone=UTC`, with a deterministic query id. Chunk
//! boundaries and inter-chunk delays are kept; `Date`, `Connection`, `Keep-Alive`,
//! `Transfer-Encoding` and `X-ClickHouse-Server-Display-Name` (a hostname) are dropped, and the
//! exception tag is replaced consistently in header and body. A chunk that is not UTF-8 is
//! written as `body_b64`. Check the output with `scripts/scrub-fixture.py --check` before
//! committing it.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

use base64::Engine as _;
use serde_json::{Value, json};
use wb_query::decode::WireFormat;
use wb_query::http::request::{Plan, params};
use wb_query::transport::{QueryRequest, SessionId};

const TAG: &str = "TAGTAGTAGTAGTAGT";
const DROP: [&str; 5] = [
    "date",
    "connection",
    "keep-alive",
    "transfer-encoding",
    "x-clickhouse-server-display-name",
];

struct Case {
    name: &'static str,
    note: &'static str,
    sql: &'static str,
    /// Ask for a session this server has never seen, with `session_check=1`.
    unknown_session: bool,
}

const CASES: &[Case] = &[
    Case {
        name: "probe",
        note: "HttpDirect's first query on a target.",
        sql: "/* chwb:probe */ SELECT version(), timezone(), currentUser(), currentDatabase(), (SELECT count() FROM system.formats WHERE name = 'JSONCompactEachRowWithProgress')",
        unknown_session: false,
    },
    Case {
        name: "explicit-format-csv",
        note: "The statement's own FORMAT wins; X-ClickHouse-Format says CSV.",
        sql: "SELECT 1 AS n, 'a' AS s FORMAT CSV",
        unknown_session: false,
    },
    Case {
        name: "session-not-found",
        note: "session_check=1 on a session the server does not have.",
        sql: "SELECT 1 AS n",
        unknown_session: true,
    },
];

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1).cloned())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let (Some(url), Some(out)) = (arg(&args, "--url"), arg(&args, "--out")) else {
        eprintln!("usage: capture_http --url http://127.0.0.1:8123 --out DIR [--only CASE]");
        std::process::exit(2);
    };
    let only = arg(&args, "--only");
    let out = PathBuf::from(out);
    std::fs::create_dir_all(&out)?;
    let client = reqwest::Client::builder().no_gzip().no_zstd().build()?;
    let version = client
        .post(&url)
        .body("SELECT version()")
        .send()
        .await?
        .text()
        .await?
        .trim()
        .to_owned();
    for (i, case) in CASES.iter().enumerate() {
        if only.as_deref().is_some_and(|o| o != case.name) {
            continue;
        }
        let mut q = QueryRequest::user(case.sql);
        q.query_id = format!("00000000-0000-4000-8000-{:012}", 100 + i);
        q.settings.insert("session_timezone".into(), "UTC".into());
        let mut plan = Plan {
            wire: WireFormat::CompactWithNamesAndTypes,
            compress: false,
            session_known: false,
            minimal: false,
        };
        if case.unknown_session {
            q.session = Some(SessionId("00000000-0000-4000-8000-00000000aaaa".into()));
            plan.session_known = true;
        }
        let p: BTreeMap<String, String> = params(&q, &plan).into_iter().collect();
        let mut u = reqwest::Url::parse(&url)?;
        u.query_pairs_mut().extend_pairs(&p);
        let mut resp = client
            .post(u)
            .header("X-ClickHouse-User", "default")
            .body(case.sql)
            .send()
            .await?;
        let status = resp.status().as_u16();
        let real_tag = resp
            .headers()
            .get("x-clickhouse-exception-tag")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let headers: Vec<Value> = resp
            .headers()
            .iter()
            .filter(|(k, _)| !DROP.contains(&k.as_str()))
            .map(|(k, v)| {
                let v = v.to_str().unwrap_or("");
                let v = match &real_tag {
                    Some(t) => v.replace(t.as_str(), TAG),
                    None => v.to_owned(),
                };
                json!([header_case(k.as_str()), v])
            })
            .collect();
        let mut chunks = Vec::new();
        let mut last = Instant::now();
        while let Some(c) = resp.chunk().await? {
            let delay = u64::try_from(last.elapsed().as_millis()).unwrap_or(u64::MAX);
            last = Instant::now();
            let c = match &real_tag {
                Some(t) => replace_bytes(&c, t.as_bytes(), TAG.as_bytes()),
                None => c.to_vec(),
            };
            chunks.push(match String::from_utf8(c) {
                Ok(s) => json!({ "delay_ms": delay, "body": s }),
                Err(e) => json!({
                    "delay_ms": delay,
                    "body_b64": base64::engine::general_purpose::STANDARD.encode(e.into_bytes()),
                }),
            });
        }
        let doc = json!({
            "server_version": version,
            "case": case.name,
            "note": case.note,
            "request": { "sql": case.sql, "params": p },
            "response": { "status": status, "headers": headers, "chunks": chunks },
        });
        let path = out.join(format!("{}.json", case.name));
        // Write then rename, so tests reading the directory never see a half-written cassette.
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(&doc)? + "\n")?;
        std::fs::rename(&tmp, &path)?;
        println!("{} → {status}", path.display());
    }
    Ok(())
}

/// `x-clickhouse-format` → `X-ClickHouse-Format`, as the captured fixtures spell them.
fn header_case(k: &str) -> String {
    k.split('-')
        .map(|w| match w {
            "clickhouse" => "ClickHouse".to_owned(),
            "id" => "Id".to_owned(),
            w => {
                let mut c = w.chars();
                c.next()
                    .map(|f| f.to_ascii_uppercase().to_string() + c.as_str())
                    .unwrap_or_default()
            }
        })
        .collect::<Vec<_>>()
        .join("-")
}

fn replace_bytes(hay: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(hay.len());
    let mut i = 0;
    while i < hay.len() {
        if !from.is_empty() && hay[i..].starts_with(from) {
            out.extend_from_slice(to);
            i += from.len();
        } else {
            out.push(hay[i]);
            i += 1;
        }
    }
    out
}
