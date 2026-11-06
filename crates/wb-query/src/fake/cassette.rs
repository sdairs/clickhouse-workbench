//! The cassette format `FakeClickHouse` replays: the shape WB-024-a captured
//! (`fixtures/http/<server-version>/<case>.json`), plus a few fields for hand-written cases.
//!
//! ```json
//! { "server_version": "handwritten", "case": "…", "note": "…",
//!   "request":  { "sql": "SELECT 1" | "sql_regex": "(?s)^SELECT", "params": { "k": "v" }, "absent": ["k"] },
//!   "response": { "status": 200, "headers": [["X-ClickHouse-Format", "…"]],
//!                 "chunks": [{ "delay_ms": 0, "body": "…" } | { "delay_ms": 0, "body_b64": "…" }],
//!                 "generate": { "rows": 100000, "columns": [["n", "UInt64"], ["s", "String"]],
//!                               "chunk_rows": 1000, "delay_ms": 1 },
//!                 "end": "clean" | "abort" | "hang" },
//!   "times": 1 }
//! ```
//!
//! A file holds one cassette or an array of them. Matching: `sql` equals the request body
//! exactly (marker included), or `sql_regex` matches it; every `params` entry but `query_id`
//! (captures hold deterministic ids) equals the request's; no `absent` name is present. The first
//! match whose `times` is not used up answers. `generate` replaces `chunks` with synthesised rows
//! in the request's `default_format`. `end`: `clean` finishes the body, `abort` drops the
//! connection mid-chunk, `hang` waits until the client disconnects or a `KILL QUERY` names the
//! query, then writes a `QUERY_WAS_CANCELLED` (394) exception and closes.

use std::collections::BTreeMap;
use std::path::Path;

use base64::Engine as _;
use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
pub struct Cassette {
    #[serde(default)]
    pub server_version: String,
    #[serde(default)]
    pub case: String,
    #[serde(default)]
    pub note: String,
    pub request: CassetteRequest,
    pub response: CassetteResponse,
    /// How many requests this cassette answers (unlimited when absent).
    #[serde(default)]
    pub times: Option<usize>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct CassetteRequest {
    #[serde(default)]
    pub sql: Option<String>,
    #[serde(default)]
    pub sql_regex: Option<String>,
    #[serde(default)]
    pub params: BTreeMap<String, String>,
    #[serde(default)]
    pub absent: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CassetteResponse {
    pub status: u16,
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    #[serde(default)]
    pub chunks: Vec<ChunkSpec>,
    #[serde(default)]
    pub generate: Option<Generate>,
    #[serde(default)]
    pub end: End,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ChunkSpec {
    #[serde(default)]
    pub delay_ms: u64,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub body_b64: Option<String>,
}

impl ChunkSpec {
    /// The chunk's bytes (`body`, else `body_b64` decoded).
    pub fn bytes(&self) -> Result<Vec<u8>, String> {
        match (&self.body, &self.body_b64) {
            (Some(b), _) => Ok(b.clone().into_bytes()),
            (None, Some(b)) => base64::engine::general_purpose::STANDARD
                .decode(b)
                .map_err(|e| e.to_string()),
            (None, None) => Ok(Vec::new()),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Generate {
    pub rows: usize,
    pub columns: Vec<(String, String)>,
    #[serde(default = "default_chunk_rows")]
    pub chunk_rows: usize,
    #[serde(default)]
    pub delay_ms: u64,
}

fn default_chunk_rows() -> usize {
    1000
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum End {
    #[default]
    Clean,
    Abort,
    Hang,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum File {
    One(Box<Cassette>),
    Many(Vec<Cassette>),
}

/// Parse a cassette file (one cassette or an array).
pub fn parse(json: &str) -> Result<Vec<Cassette>, String> {
    match serde_json::from_str::<File>(json).map_err(|e| e.to_string())? {
        File::One(c) => Ok(vec![*c]),
        File::Many(v) => Ok(v),
    }
}

/// Load a cassette file, or every `*.json` in a directory (sorted by name).
pub fn load(path: &Path) -> Result<Vec<Cassette>, String> {
    let read = |p: &Path| {
        let text = std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
        parse(&text).map_err(|e| format!("{}: {e}", p.display()))
    };
    if !path.is_dir() {
        return read(path);
    }
    let mut files: Vec<_> = std::fs::read_dir(path)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    files.sort();
    let mut out = Vec::new();
    for f in files {
        out.extend(read(&f)?);
    }
    Ok(out)
}

/// The rows of a `generate` response in `format` (`JSONCompactEachRowWithProgress`, else
/// `JSONCompactEachRowWithNamesAndTypes`), cut into chunks of `chunk_rows`.
pub fn generate(g: &Generate, format: &str) -> Vec<String> {
    let progress = format == "JSONCompactEachRowWithProgress";
    let mut chunks = Vec::new();
    let mut cur = String::new();
    if progress {
        let meta: Vec<String> = g
            .columns
            .iter()
            .map(|(n, t)| serde_json::json!({ "name": n, "type": t }).to_string())
            .collect();
        cur.push_str(&format!("{{\"meta\":[{}]}}\n", meta.join(",")));
    } else {
        let names: Vec<&str> = g.columns.iter().map(|(n, _)| n.as_str()).collect();
        let types: Vec<&str> = g.columns.iter().map(|(_, t)| t.as_str()).collect();
        cur.push_str(&serde_json::to_string(&names).unwrap_or_default());
        cur.push('\n');
        cur.push_str(&serde_json::to_string(&types).unwrap_or_default());
        cur.push('\n');
    }
    let per = g.chunk_rows.max(1);
    for n in 0..g.rows {
        let cells: Vec<String> = g.columns.iter().map(|(_, t)| cell(t, n)).collect();
        let row = format!("[{}]", cells.join(","));
        if progress {
            cur.push_str(&format!("{{\"row\":{row}}}\n"));
        } else {
            cur.push_str(&row);
            cur.push('\n');
        }
        if (n + 1) % per == 0 {
            chunks.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        chunks.push(cur);
    }
    chunks
}

fn cell(ty: &str, n: usize) -> String {
    let base = ty
        .strip_prefix("Nullable(")
        .or_else(|| ty.strip_prefix("LowCardinality("))
        .map_or(ty, |t| t.trim_end_matches(')'));
    if base.contains("Int") {
        n.to_string()
    } else if base.starts_with("Float") {
        format!("{n}.5")
    } else if base.starts_with("String") {
        format!("\"s{n}\"")
    } else if base == "Bool" {
        n.is_multiple_of(2).to_string()
    } else {
        "null".into()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design
mod tests {
    use super::*;

    #[test]
    fn one_or_many_and_b64() {
        let one = r#"{"request":{"sql":"SELECT 1"},"response":{"status":200,
            "chunks":[{"delay_ms":0,"body_b64":"w6k="}]}}"#;
        let c = parse(one).unwrap();
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].response.chunks[0].bytes().unwrap(), "é".as_bytes());
        assert_eq!(c[0].response.end, End::Clean);
        let many = format!("[{one},{one}]");
        assert_eq!(parse(&many).unwrap().len(), 2);
    }

    #[test]
    fn generated_rows_in_both_formats() {
        let g = Generate {
            rows: 5,
            columns: vec![("n".into(), "UInt64".into()), ("s".into(), "String".into())],
            chunk_rows: 2,
            delay_ms: 0,
        };
        let c = generate(&g, "JSONCompactEachRowWithNamesAndTypes");
        assert_eq!(c.len(), 3);
        assert!(c[0].starts_with("[\"n\",\"s\"]\n[\"UInt64\",\"String\"]\n[0,\"s0\"]\n"));
        assert!(c[2].ends_with("[4,\"s4\"]\n"));
        let p = generate(&g, "JSONCompactEachRowWithProgress").concat();
        assert!(p.starts_with("{\"meta\":[{\"name\":\"n\",\"type\":\"UInt64\"}"));
        assert!(p.ends_with("{\"row\":[4,\"s4\"]}\n"));
    }
}
