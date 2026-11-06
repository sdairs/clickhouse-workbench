//! Query progress: the object ClickHouse sends in `{"progress":…}` rows of
//! `JSONCompactEachRowWithProgress` and in the final `X-ClickHouse-Summary` header.
//!
//! Values arrive as strings (`"read_rows":"10"`); plain numbers are accepted too. Absent keys are
//! 0; unknown keys are kept in `extra` as their JSON text.

use std::collections::BTreeMap;

use serde_json::Value;

/// One progress snapshot. ClickHouse's in-band rows carry the totals so far, not deltas.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub read_rows: u64,
    pub read_bytes: u64,
    pub written_rows: u64,
    pub written_bytes: u64,
    pub total_rows_to_read: u64,
    pub result_rows: u64,
    pub result_bytes: u64,
    pub elapsed_ns: u64,
    pub memory_usage: u64,
    /// Keys this struct does not name, with their JSON value text.
    pub extra: BTreeMap<String, String>,
}

fn as_u64(v: &Value) -> Option<u64> {
    match v {
        Value::String(s) => s.parse().ok(),
        Value::Number(n) => n.as_u64(),
        _ => None,
    }
}

/// Parse a progress object. `None` when the text is not a JSON object.
pub fn parse_progress(json: &str) -> Option<Progress> {
    let Value::Object(map) = serde_json::from_str(json).ok()? else {
        return None;
    };
    let mut p = Progress::default();
    for (k, v) in map {
        let slot = match k.as_str() {
            "read_rows" => &mut p.read_rows,
            "read_bytes" => &mut p.read_bytes,
            "written_rows" => &mut p.written_rows,
            "written_bytes" => &mut p.written_bytes,
            "total_rows_to_read" => &mut p.total_rows_to_read,
            "result_rows" => &mut p.result_rows,
            "result_bytes" => &mut p.result_bytes,
            "elapsed_ns" => &mut p.elapsed_ns,
            "memory_usage" => &mut p.memory_usage,
            _ => {
                p.extra.insert(k, v.to_string());
                continue;
            }
        };
        match as_u64(&v) {
            Some(n) => *slot = n,
            None => {
                p.extra.insert(k, v.to_string());
            }
        }
    }
    Some(p)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design
mod tests {
    use super::*;

    #[test]
    fn summary_header() {
        let p = parse_progress(
            r#"{"read_rows":"40","read_bytes":"320","written_rows":"0","written_bytes":"0","total_rows_to_read":"100","result_rows":"0","result_bytes":"0","elapsed_ns":"528959","memory_usage":"1163527"}"#,
        )
        .unwrap();
        assert_eq!(p.read_rows, 40);
        assert_eq!(p.read_bytes, 320);
        assert_eq!(p.total_rows_to_read, 100);
        assert_eq!(p.elapsed_ns, 528_959);
        assert_eq!(p.memory_usage, 1_163_527);
        assert!(p.extra.is_empty());
    }

    #[test]
    fn in_band_absent_and_unknown_keys() {
        let p = parse_progress(
            r#"{"read_rows":"10","read_bytes":80,"total_rows_to_read":"30","elapsed_ns":"354000","peak_memory_usage":"7","odd":"x"}"#,
        )
        .unwrap();
        assert_eq!(p.read_rows, 10);
        assert_eq!(p.read_bytes, 80);
        assert_eq!(p.written_rows, 0);
        assert_eq!(
            p.extra.get("peak_memory_usage").map(String::as_str),
            Some("\"7\"")
        );
        assert_eq!(p.extra.get("odd").map(String::as_str), Some("\"x\""));
        assert_eq!(parse_progress("[1]"), None);
        assert_eq!(parse_progress("nope"), None);
    }
}
