//! Copy (WB-026 "Copy"): rows as TSV in ClickHouse TabSeparated escaping, a row as JSON, a
//! column as an `IN (…)` list, and the 50 MB ask. Pure text builders are unit-tested.

use rune::Tx;
use wb_query::lex::quote_string;
use wb_query::result::{CellRef, ResultSet};

use super::cell::{decimal_text, float_text, raw_value};

/// Copies larger than this ask first.
pub const ASK_BYTES: usize = 50 * 1000 * 1000;

/// TabSeparated escaping of one value: `\t`, `\n`, `\r`, `\0` and `\\` escaped.
pub fn tsv_escape(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\0"),
            '\\' => out.push_str("\\\\"),
            c => out.push(c),
        }
    }
}

/// `rows` (source row indexes) of `rs` as TSV, NULL as `\N`, with a header line of column
/// names when `header`. Every line ends with `\n`.
pub fn to_tsv(rs: &ResultSet, rows: impl Iterator<Item = usize>, header: bool) -> String {
    let cols = rs.schema().columns.len();
    let mut out = String::new();
    if header {
        for (j, c) in rs.schema().columns.iter().enumerate() {
            if j > 0 {
                out.push('\t');
            }
            tsv_escape(&c.name, &mut out);
        }
        out.push('\n');
    }
    for r in rows {
        for j in 0..cols {
            if j > 0 {
                out.push('\t');
            }
            match rs.cell(r, j) {
                CellRef::Null => out.push_str("\\N"),
                c => tsv_escape(&raw_value(c), &mut out),
            }
        }
        out.push('\n');
    }
    out
}

/// One cell as a JSON value: numbers bare (floats that are not finite as strings), text quoted,
/// composites as the server sent them.
fn json_value(c: CellRef<'_>) -> String {
    let quoted = |s: &str| serde_json::to_string(s).unwrap_or_else(|_| "null".into());
    match c {
        CellRef::Null => "null".into(),
        CellRef::Bool(b) => b.to_string(),
        CellRef::Int(i) => i.to_string(),
        CellRef::UInt(u) => u.to_string(),
        CellRef::Float(f) if f.is_finite() => float_text(f),
        CellRef::Float(f) => quoted(&float_text(f)),
        CellRef::Decimal { mantissa, scale } => decimal_text(mantissa, scale),
        CellRef::Big(t) | CellRef::BigDecimal(t) => t.to_owned(),
        CellRef::Json(t) => t.to_owned(),
        CellRef::Text(t)
        | CellRef::Temporal(t)
        | CellRef::Uuid(t)
        | CellRef::Ip(t)
        | CellRef::Enum(t) => quoted(t),
    }
}

/// Row `r` as a JSON object, keys in column order.
pub fn row_json(rs: &ResultSet, r: usize) -> String {
    let mut out = String::from("{");
    for (j, c) in rs.schema().columns.iter().enumerate() {
        if j > 0 {
            out.push_str(", ");
        }
        out.push_str(&serde_json::to_string(&c.name).unwrap_or_default());
        out.push_str(": ");
        out.push_str(&json_value(rs.cell(r, j)));
    }
    out.push('}');
    out
}

/// One cell as a ClickHouse literal: numbers bare, everything else a quoted string.
fn literal(c: CellRef<'_>) -> String {
    match c {
        CellRef::Null => "NULL".into(),
        CellRef::Int(_)
        | CellRef::UInt(_)
        | CellRef::Big(_)
        | CellRef::BigDecimal(_)
        | CellRef::Decimal { .. }
        | CellRef::Bool(_) => raw_value(c),
        CellRef::Float(f) if f.is_finite() => float_text(f),
        c => quote_string(&raw_value(c)),
    }
}

/// Column `col` of `rows` as `IN (…)`, distinct values in first-seen order.
pub fn in_list(rs: &ResultSet, col: usize, rows: impl Iterator<Item = usize>) -> String {
    let mut seen = std::collections::HashSet::new();
    let vals: Vec<String> = rows
        .map(|r| literal(rs.cell(r, col)))
        .filter(|v| seen.insert(v.clone()))
        .collect();
    format!("IN ({})", vals.join(", "))
}

/// Copies `text`, or holds it for the 50 MB ask (`ask` is set and nothing is copied).
pub fn copy_or_ask(text: String, ask: &mut Option<String>, tx: &mut Tx) {
    if text.len() > ASK_BYTES {
        *ask = Some(text);
    } else {
        tx.copy(text);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design
mod tests {
    use super::*;
    use wb_query::decode::{RowDecoder, WireFormat};
    use wb_query::result::ResultSet;
    use wb_query::transport::QueryEvent;

    pub(crate) fn rs(body: &str) -> ResultSet {
        let mut d = RowDecoder::new(WireFormat::CompactWithNamesAndTypes, 1000);
        let mut evs = d.feed(body.as_bytes());
        evs.extend(d.finish());
        let mut out = ResultSet::default();
        for e in evs {
            match e {
                QueryEvent::Schema(s) => out = ResultSet::new(s),
                QueryEvent::Rows(c) => out.push(c),
                _ => {}
            }
        }
        out
    }

    #[test]
    fn tsv_escapes_tab_newline_backslash_and_writes_null() {
        let r = rs("[\"s\",\"n\"]\n[\"Nullable(String)\",\"UInt8\"]\n\
                    [\"a\\tb\\nc\\\\d\",1]\n[null,2]\n");
        assert_eq!(to_tsv(&r, 0..2, false), "a\\tb\\nc\\\\d\t1\n\\N\t2\n");
        assert_eq!(
            to_tsv(&r, [1].into_iter(), true),
            "s\tn\n\\N\t2\n",
            "the header line comes first"
        );
    }

    #[test]
    fn row_json_and_in_list() {
        let r = rs(
            "[\"id\",\"name\",\"f\"]\n[\"UInt64\",\"String\",\"Float64\"]\n\
                    [1,\"it's\",\"nan\"]\n[2,\"b\",0.5]\n[1,\"it's\",1]\n",
        );
        assert_eq!(
            row_json(&r, 0),
            "{\"id\": 1, \"name\": \"it's\", \"f\": \"nan\"}"
        );
        assert_eq!(in_list(&r, 0, 0..3), "IN (1, 2)");
        assert_eq!(in_list(&r, 1, 0..3), "IN ('it\\'s', 'b')");
    }
}
