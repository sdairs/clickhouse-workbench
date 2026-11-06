//! The MCP server: JSON-RPC 2.0, one message per line (the MCP stdio framing), tools only.
//!
//! Hand-written rather than `rmcp`: the bridge needs `initialize`, `ping`, `tools/list` and
//! `tools/call` over an arbitrary reader/writer pair after a custom hello, which is a few
//! hundred lines here and keeps the dependency tree to Tokio and serde.
//!
//! - `initialize` negotiates the protocol version: the client's when it is one of
//!   [`PROTOCOL_VERSIONS`], else the newest. Capabilities `{ "tools": {} }`, `serverInfo`
//!   `clickhouse-workbench` and [`INSTRUCTIONS`].
//! - Notifications (no `id`) get no answer; `notifications/initialized` and
//!   `notifications/cancelled` are accepted and ignored.
//! - Batches (a JSON array) are answered element by element, as older clients may send them.

use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

use crate::{SessionId, Shared, tools};

/// Newest first. 2025-06-18 added `structuredContent`; older clients ignore it.
pub const PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

pub const SERVER_NAME: &str = "clickhouse-workbench";

pub const INSTRUCTIONS: &str = "These tools read what ClickHouse Workbench is showing (targets, the open query, schema, result summaries) and ask its UI to open tabs or focus things; they never change infrastructure or run queries. To change anything, run clickhousectl yourself: the tools quote the clickhousectl commands for each target. Results are bounded summaries, and secrets are never returned.";

/// The longest line read; a longer one is a parse error and the connection closes.
const MAX_LINE: usize = 1024 * 1024;

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

/// Serves MCP on `r`/`w` for `session` until EOF.
pub async fn serve<R, W>(
    mut r: R,
    mut w: W,
    shared: &Shared,
    session: &SessionId,
) -> std::io::Result<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let n = read_line(&mut r, &mut buf).await?;
        if n == 0 {
            return Ok(());
        }
        let text = String::from_utf8_lossy(&buf);
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        if n > MAX_LINE {
            write(&mut w, &error(Value::Null, PARSE_ERROR, "message too long")).await?;
            return Ok(());
        }
        let out = match serde_json::from_str::<Value>(text) {
            Err(e) => Some(error(
                Value::Null,
                PARSE_ERROR,
                &format!("parse error: {e}"),
            )),
            Ok(Value::Array(items)) => {
                let mut answers = Vec::new();
                for m in items {
                    if let Some(a) = handle(m, shared, session).await {
                        answers.push(a);
                    }
                }
                (!answers.is_empty()).then_some(Value::Array(answers))
            }
            Ok(m) => handle(m, shared, session).await,
        };
        if let Some(out) = out {
            write(&mut w, &out).await?;
        }
    }
}

/// Reads up to and including `\n`, at most `MAX_LINE + 1` bytes kept.
async fn read_line<R: AsyncBufRead + Unpin>(
    r: &mut R,
    buf: &mut Vec<u8>,
) -> std::io::Result<usize> {
    let mut total = 0;
    loop {
        let avail = r.fill_buf().await?;
        if avail.is_empty() {
            return Ok(total);
        }
        let (take, done) = match avail.iter().position(|b| *b == b'\n') {
            Some(i) => (i + 1, true),
            None => (avail.len(), false),
        };
        if buf.len() <= MAX_LINE {
            buf.extend_from_slice(&avail[..take]);
        }
        total += take;
        r.consume(take);
        if done {
            return Ok(total);
        }
    }
}

async fn write<W: AsyncWrite + Unpin>(w: &mut W, v: &Value) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(v).unwrap_or_default();
    line.push(b'\n');
    w.write_all(&line).await?;
    w.flush().await
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn ok(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

/// One message's answer (`None` for notifications and responses).
pub async fn handle(m: Value, shared: &Shared, session: &SessionId) -> Option<Value> {
    let Value::Object(obj) = &m else {
        return Some(error(Value::Null, INVALID_REQUEST, "not a JSON-RPC object"));
    };
    let id = obj.get("id").cloned();
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        // A response to a request we never sent, or junk: no answer to a response.
        return id.map(|id| error(id, INVALID_REQUEST, "missing method"));
    };
    let params = obj.get("params").cloned().unwrap_or(Value::Null);
    let id = id?; // a notification
    Some(match method {
        "initialize" => ok(id, initialize(&params)),
        "ping" => ok(id, json!({})),
        "tools/list" => ok(id, json!({ "tools": tools::definitions() })),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Some(error(id, INVALID_PARAMS, "tools/call needs a tool name"));
            };
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            match tools::call(name, args, shared, session).await {
                Some(result) => ok(id, result),
                None => error(id, INVALID_PARAMS, &format!("unknown tool: {name}")),
            }
        }
        _ => error(id, METHOD_NOT_FOUND, &format!("method not found: {method}")),
    })
}

fn initialize(params: &Value) -> Value {
    let asked = params.get("protocolVersion").and_then(Value::as_str);
    let version = asked
        .filter(|v| PROTOCOL_VERSIONS.contains(v))
        .unwrap_or(PROTOCOL_VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": {} },
        "serverInfo": { "name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION") },
        "instructions": INSTRUCTIONS,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn version_negotiation() {
        let v = |p: Value| {
            initialize(&p)["protocolVersion"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        assert_eq!(v(json!({"protocolVersion": "2024-11-05"})), "2024-11-05");
        assert_eq!(v(json!({"protocolVersion": "2025-03-26"})), "2025-03-26");
        assert_eq!(v(json!({"protocolVersion": "2025-06-18"})), "2025-06-18");
        assert_eq!(
            v(json!({"protocolVersion": "1999-01-01"})),
            PROTOCOL_VERSIONS[0]
        );
        assert_eq!(v(json!({})), PROTOCOL_VERSIONS[0]);
        let i = initialize(&json!({}));
        assert_eq!(i["capabilities"], json!({"tools": {}}));
        assert_eq!(i["serverInfo"]["name"], SERVER_NAME);
        assert_eq!(INSTRUCTIONS.matches(". ").count() + 1, 3, "three sentences");
    }
}
