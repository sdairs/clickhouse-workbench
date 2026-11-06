//! Typed cell text (WB-026 "Typed rendering"): what a grid cell shows for a [`CellRef`] of a
//! column type, how it aligns and how it is styled, plus the raw and pretty forms copy and the
//! expand popover use. Pure: unit-tested against a golden table.

use std::ops::Range;

use rune::Align;
use wb_query::result::CellRef;
use wb_query::types::ChType;

/// Text longer than this (in chars) is cut with "…" in a cell.
pub const CELL_CHARS: usize = 256;

/// How a cell's text is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellStyle {
    Plain,
    /// The mono face with tabular digits.
    Mono,
    /// Secondary text (aggregate function states).
    Muted,
    /// `NULL`: italic and faint, never confused with an empty string.
    Null,
}

/// A rendered cell.
#[derive(Clone, Debug, PartialEq)]
pub struct CellText {
    pub text: String,
    pub align: Align,
    pub style: CellStyle,
    /// Byte ranges drawn faint: control-character glyphs and composite brackets.
    pub faint: Vec<Range<usize>>,
}

impl CellText {
    fn new(text: String, align: Align, style: CellStyle) -> CellText {
        CellText {
            text,
            align,
            style,
            faint: Vec::new(),
        }
    }
}

/// The cell's grid text, alignment and style. `ty` is the column's type.
pub fn render_cell(cell: CellRef<'_>, ty: &ChType) -> CellText {
    let end = Align::End;
    let start = Align::Start;
    match cell {
        CellRef::Null => CellText::new(
            "NULL".into(),
            if ty.is_numeric() { end } else { start },
            CellStyle::Null,
        ),
        CellRef::Bool(b) => CellText::new(b.to_string(), start, CellStyle::Plain),
        CellRef::Int(i) => CellText::new(i.to_string(), end, CellStyle::Mono),
        CellRef::UInt(u) => CellText::new(u.to_string(), end, CellStyle::Mono),
        CellRef::Big(t) | CellRef::BigDecimal(t) => CellText::new(t.into(), end, CellStyle::Mono),
        CellRef::Float(f) => CellText::new(float_text(f), end, CellStyle::Mono),
        CellRef::Decimal { mantissa, scale } => {
            CellText::new(decimal_text(mantissa, scale), end, CellStyle::Mono)
        }
        CellRef::Text(t) => {
            let (text, faint) = one_line(t);
            CellText {
                text,
                align: start,
                style: CellStyle::Plain,
                faint,
            }
        }
        CellRef::Temporal(t) | CellRef::Uuid(t) | CellRef::Ip(t) => {
            CellText::new(t.into(), start, CellStyle::Mono)
        }
        CellRef::Enum(t) => CellText::new(t.into(), start, CellStyle::Plain),
        CellRef::Json(raw) => {
            if let ChType::AggregateFunction(_) = ty.base().0 {
                let n = serde_json::from_str::<String>(raw).map_or(raw.len(), |s| s.len());
                return CellText::new(format!("‹state · {n} bytes›"), start, CellStyle::Muted);
            }
            let (text, faint) = compact_json(raw, CELL_CHARS);
            CellText {
                text,
                align: start,
                style: CellStyle::Mono,
                faint,
            }
        }
    }
}

/// A float as the server prints it: shortest round-trip digits, `nan`, `inf`, `-inf`.
pub fn float_text(f: f64) -> String {
    if f.is_nan() {
        return "nan".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "inf" } else { "-inf" }.into();
    }
    let s = format!("{f:?}");
    match s.strip_suffix(".0") {
        Some(int) => int.to_owned(),
        None => s,
    }
}

/// `mantissa / 10^scale` with exactly `scale` decimals.
pub fn decimal_text(mantissa: i128, scale: u8) -> String {
    if scale == 0 {
        return mantissa.to_string();
    }
    let digits = mantissa.unsigned_abs().to_string();
    let s = usize::from(scale);
    let digits = format!("{digits:0>w$}", w = s + 1);
    let (int, frac) = digits.split_at(digits.len() - s);
    let sign = if mantissa < 0 { "-" } else { "" };
    format!("{sign}{int}.{frac}")
}

/// Groups an integer's digits in threes with thin spaces (`51 204`); other text unchanged.
pub fn group_digits(text: &str) -> String {
    let (sign, digits) = text.strip_prefix('-').map_or(("", text), |d| ("-", d));
    let (int, rest) = digits
        .find('.')
        .map_or((digits, ""), |p| (&digits[..p], &digits[p..]));
    if int.is_empty() || !int.bytes().all(|b| b.is_ascii_digit()) {
        return text.to_owned();
    }
    let mut out = String::from(sign);
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i).is_multiple_of(3) {
            out.push('\u{2009}');
        }
        out.push(c);
    }
    out.push_str(rest);
    out
}

/// A string on one line: control characters become faint glyphs (`⏎ ⇥ ␀`), and text past
/// [`CELL_CHARS`] is cut with "…".
fn one_line(t: &str) -> (String, Vec<Range<usize>>) {
    let mut out = String::with_capacity(t.len().min(CELL_CHARS * 4));
    let mut faint = Vec::new();
    for (n, c) in t.chars().enumerate() {
        if n == CELL_CHARS {
            out.push('…');
            break;
        }
        let glyph = match c {
            '\n' => Some('⏎'),
            '\r' => Some('␍'),
            '\t' => Some('⇥'),
            '\0' => Some('␀'),
            c if c.is_control() => Some('·'),
            _ => None,
        };
        match glyph {
            Some(g) => {
                let a = out.len();
                out.push(g);
                faint.push(a..out.len());
            }
            None => out.push(c),
        }
    }
    (out, faint)
}

/// Reformats a JSON value's text on one line with a space after `,` and `:`, object keys that
/// are plain words unquoted (`{k: 1}`), at most `max` chars ("…" past them). Brackets, braces,
/// commas and colons are returned as faint ranges.
pub fn compact_json(raw: &str, max: usize) -> (String, Vec<Range<usize>>) {
    let mut out = String::with_capacity(raw.len().min(max * 4) + 8);
    let mut faint = Vec::new();
    let mut chars = 0usize;
    let mut stack: Vec<bool> = Vec::new(); // true = object
    let mut expect_key = false;
    let b = raw.as_bytes();
    let mut i = 0;
    let push = |out: &mut String, s: &str, chars: &mut usize| {
        out.push_str(s);
        *chars += s.chars().count();
    };
    while i < b.len() && chars < max {
        let c = b[i];
        match c {
            b' ' | b'\n' | b'\t' | b'\r' => i += 1,
            b'"' => {
                let end = string_end(b, i);
                let lit = &raw[i..end];
                let key = expect_key && stack.last() == Some(&true);
                let bare = lit.len() > 2
                    && lit[1..lit.len() - 1]
                        .bytes()
                        .all(|x| x.is_ascii_alphanumeric() || x == b'_');
                if key && bare {
                    push(&mut out, &lit[1..lit.len() - 1], &mut chars);
                } else {
                    push(&mut out, lit, &mut chars);
                }
                i = end;
            }
            b'{' | b'[' | b'}' | b']' | b',' | b':' => {
                let a = out.len();
                let s = match c {
                    b',' => ", ",
                    b':' => ": ",
                    _ => &raw[i..i + 1],
                };
                push(&mut out, s, &mut chars);
                faint.push(a..a + 1);
                match c {
                    b'{' => {
                        stack.push(true);
                        expect_key = true;
                    }
                    b'[' => {
                        stack.push(false);
                        expect_key = false;
                    }
                    b'}' | b']' => {
                        stack.pop();
                        expect_key = false;
                    }
                    b',' => expect_key = stack.last() == Some(&true),
                    _ => expect_key = false,
                }
                i += 1;
            }
            _ => {
                let start = i;
                while i < b.len() && !b" \n\t\r,:]}\"".contains(&b[i]) {
                    i += 1;
                }
                if i == start {
                    i += 1;
                }
                push(&mut out, &raw[start..i.min(raw.len())], &mut chars);
            }
        }
    }
    if i < b.len() || chars > max {
        let cut: String = out.chars().take(max).collect();
        faint.retain(|r| r.end <= cut.len());
        let mut cut = cut;
        cut.push('…');
        return (cut, faint);
    }
    (out, faint)
}

/// The byte after a JSON string literal starting at `i` (a `"`).
fn string_end(b: &[u8], i: usize) -> usize {
    let mut j = i + 1;
    while j < b.len() {
        match b[j] {
            b'\\' => j += 2,
            b'"' => return j + 1,
            _ => j += 1,
        }
    }
    b.len()
}

/// JSON text indented by two spaces, keys in the server's order.
pub fn pretty_json(raw: &str) -> String {
    let b = raw.as_bytes();
    let mut out = String::with_capacity(raw.len() * 2);
    let mut depth = 0usize;
    let mut i = 0;
    let nl = |out: &mut String, depth: usize| {
        out.push('\n');
        out.extend(std::iter::repeat_n(' ', depth * 2));
    };
    while i < b.len() {
        match b[i] {
            b' ' | b'\n' | b'\t' | b'\r' => i += 1,
            b'"' => {
                let end = string_end(b, i);
                out.push_str(&raw[i..end]);
                i = end;
            }
            c @ (b'{' | b'[') => {
                let close = if c == b'{' { b'}' } else { b']' };
                let mut j = i + 1;
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < b.len() && b[j] == close {
                    out.push(c as char);
                    out.push(close as char);
                    i = j + 1;
                    continue;
                }
                out.push(c as char);
                depth += 1;
                nl(&mut out, depth);
                i += 1;
            }
            c @ (b'}' | b']') => {
                depth = depth.saturating_sub(1);
                nl(&mut out, depth);
                out.push(c as char);
                i += 1;
            }
            b',' => {
                out.push(',');
                nl(&mut out, depth);
                i += 1;
            }
            b':' => {
                out.push_str(": ");
                i += 1;
            }
            _ => {
                let start = i;
                while i < b.len() && !b" \n\t\r,:]}\"".contains(&b[i]) {
                    i += 1;
                }
                if i == start {
                    i += 1;
                }
                out.push_str(&raw[start..i.min(raw.len())]);
            }
        }
    }
    out
}

/// The value as typed, unescaped (Copy value, the expand popover's plain form).
pub fn raw_value(cell: CellRef<'_>) -> String {
    match cell {
        CellRef::Null => "NULL".into(),
        CellRef::Bool(b) => b.to_string(),
        CellRef::Int(i) => i.to_string(),
        CellRef::UInt(u) => u.to_string(),
        CellRef::Float(f) => float_text(f),
        CellRef::Decimal { mantissa, scale } => decimal_text(mantissa, scale),
        CellRef::Big(t)
        | CellRef::BigDecimal(t)
        | CellRef::Text(t)
        | CellRef::Temporal(t)
        | CellRef::Uuid(t)
        | CellRef::Ip(t)
        | CellRef::Enum(t)
        | CellRef::Json(t) => t.to_owned(),
    }
}

/// What the expand popover shows: the pretty text and its syntax language.
pub fn pretty(cell: CellRef<'_>) -> (String, Option<&'static str>) {
    match cell {
        CellRef::Json(raw) => (pretty_json(raw), Some("json")),
        c => (raw_value(c), None),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design
mod tests {
    use super::*;
    use wb_query::types::parse_type;

    fn r(cell: CellRef<'_>, ty: &str) -> (String, Align, CellStyle) {
        let c = render_cell(cell, &parse_type(ty));
        (c.text, c.align, c.style)
    }

    #[test]
    fn golden_table_of_every_type_row() {
        use Align::{End, Start};
        use CellStyle::*;
        type Golden = (&'static str, Align, CellStyle);
        let cases: Vec<((String, Align, CellStyle), Golden)> = vec![
            (r(CellRef::Int(-42), "Int32"), ("-42", End, Mono)),
            (
                r(CellRef::UInt(u64::MAX), "UInt64"),
                ("18446744073709551615", End, Mono),
            ),
            (
                r(
                    CellRef::Big(
                        "115792089237316195423570985008687907853269984665640564039457584007913129639935",
                    ),
                    "UInt256",
                ),
                (
                    "115792089237316195423570985008687907853269984665640564039457584007913129639935",
                    End,
                    Mono,
                ),
            ),
            (r(CellRef::Float(0.0412), "Float64"), ("0.0412", End, Mono)),
            (r(CellRef::Float(2.0), "Float64"), ("2", End, Mono)),
            (r(CellRef::Float(f64::NAN), "Float64"), ("nan", End, Mono)),
            (
                r(CellRef::Float(f64::INFINITY), "Float32"),
                ("inf", End, Mono),
            ),
            (
                r(CellRef::Float(f64::NEG_INFINITY), "Float64"),
                ("-inf", End, Mono),
            ),
            (r(CellRef::Null, "Nullable(Float64)"), ("NULL", End, Null)),
            (
                r(
                    CellRef::Decimal {
                        mantissa: 12300,
                        scale: 3,
                    },
                    "Decimal(18, 3)",
                ),
                ("12.300", End, Mono),
            ),
            (
                r(
                    CellRef::Decimal {
                        mantissa: -5,
                        scale: 3,
                    },
                    "Decimal(18, 3)",
                ),
                ("-0.005", End, Mono),
            ),
            (
                r(CellRef::BigDecimal("1.25"), "Decimal(76, 2)"),
                ("1.25", End, Mono),
            ),
            (r(CellRef::Bool(true), "Bool"), ("true", Start, Plain)),
            (r(CellRef::Text("hello"), "String"), ("hello", Start, Plain)),
            (r(CellRef::Text(""), "String"), ("", Start, Plain)),
            (r(CellRef::Null, "Nullable(String)"), ("NULL", Start, Null)),
            (
                r(CellRef::Text("ab\0"), "FixedString(3)"),
                ("ab␀", Start, Plain),
            ),
            (
                r(
                    CellRef::Temporal("2024-01-02 03:04:05.123"),
                    "DateTime64(3, 'Europe/Berlin')",
                ),
                ("2024-01-02 03:04:05.123", Start, Mono),
            ),
            (
                r(CellRef::Temporal("2024-02-29"), "Date"),
                ("2024-02-29", Start, Mono),
            ),
            (
                r(
                    CellRef::Uuid("61f0c404-5cb3-11e7-907b-a6006ad3dba0"),
                    "UUID",
                ),
                ("61f0c404-5cb3-11e7-907b-a6006ad3dba0", Start, Mono),
            ),
            (
                r(CellRef::Ip("10.0.0.1"), "IPv4"),
                ("10.0.0.1", Start, Mono),
            ),
            (r(CellRef::Ip("::1"), "IPv6"), ("::1", Start, Mono)),
            (
                r(CellRef::Enum("b"), "Enum8('a' = 1, 'b' = 2)"),
                ("b", Start, Plain),
            ),
            (
                r(CellRef::Text("lc"), "LowCardinality(String)"),
                ("lc", Start, Plain),
            ),
            (
                r(CellRef::Null, "LowCardinality(Nullable(UInt8))"),
                ("NULL", End, Null),
            ),
            (
                r(CellRef::Json("[1,2,3]"), "Array(UInt8)"),
                ("[1, 2, 3]", Start, Mono),
            ),
            (
                r(CellRef::Json("{\"k\":1}"), "Map(String, UInt8)"),
                ("{k: 1}", Start, Mono),
            ),
            (
                r(
                    CellRef::Json("{\"a\":1,\"b\":\"x\"}"),
                    "Tuple(a UInt8, b String)",
                ),
                ("{a: 1, b: \"x\"}", Start, Mono),
            ),
            (
                r(CellRef::Json("[1,\"y\"]"), "Tuple(UInt8, String)"),
                ("[1, \"y\"]", Start, Mono),
            ),
            (
                r(CellRef::Json("{\"a b\":[]}"), "JSON"),
                ("{\"a b\": []}", Start, Mono),
            ),
            (
                r(
                    CellRef::Json("\"\\u0001\\u0002\""),
                    "AggregateFunction(uniq, UInt64)",
                ),
                ("‹state · 2 bytes›", Start, Muted),
            ),
        ];
        for (got, (text, align, style)) in cases {
            assert_eq!(got, (text.to_owned(), align, style));
        }
    }

    #[test]
    fn nan_is_a_word_and_null_is_styled_apart() {
        let nan = render_cell(CellRef::Float(f64::NAN), &parse_type("Nullable(Float64)"));
        let null = render_cell(CellRef::Null, &parse_type("Nullable(Float64)"));
        assert_eq!(nan.text, "nan");
        assert_eq!(nan.style, CellStyle::Mono);
        assert_eq!(null.style, CellStyle::Null);
        let empty = render_cell(CellRef::Text(""), &parse_type("Nullable(String)"));
        assert_eq!(empty.text, "");
        assert_ne!(empty.style, CellStyle::Null);
    }

    #[test]
    fn control_chars_are_faint_glyphs_and_long_text_is_cut() {
        let c = render_cell(CellRef::Text("a\nb\tc"), &ChType::String);
        assert_eq!(c.text, "a⏎b⇥c");
        assert_eq!(c.faint.len(), 2);
        assert_eq!(&c.text[c.faint[0].clone()], "⏎");
        let long = "x".repeat(300);
        let c = render_cell(CellRef::Text(&long), &ChType::String);
        assert_eq!(c.text.chars().count(), CELL_CHARS + 1);
        assert!(c.text.ends_with('…'));
        let (j, _) = compact_json(&format!("[{}]", "1,".repeat(200) + "1"), CELL_CHARS);
        assert_eq!(j.chars().count(), CELL_CHARS + 1);
    }

    #[test]
    fn json_brackets_are_faint() {
        let (t, f) = compact_json("{\"k\":[1,2]}", 256);
        assert_eq!(t, "{k: [1, 2]}");
        let marks: Vec<&str> = f.iter().map(|r| &t[r.clone()]).collect();
        assert_eq!(marks, ["{", ":", "[", ",", "]", "}"]);
    }

    #[test]
    fn digits_group_with_thin_spaces() {
        assert_eq!(group_digits("51204"), "51\u{2009}204");
        assert_eq!(group_digits("-1234567.5"), "-1\u{2009}234\u{2009}567.5");
        assert_eq!(group_digits("123"), "123");
        assert_eq!(group_digits("nan"), "nan");
    }

    #[test]
    fn pretty_json_indents_two_and_keeps_order() {
        assert_eq!(
            pretty_json("{\"z\":[1,2],\"a\":{},\"s\":\"x,y\"}"),
            "{\n  \"z\": [\n    1,\n    2\n  ],\n  \"a\": {},\n  \"s\": \"x,y\"\n}"
        );
        assert_eq!(pretty(CellRef::Text("a\nb")).0, "a\nb");
    }
}
