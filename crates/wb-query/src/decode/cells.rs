//! Per-column builders: turn one JSON cell (raw text) into its column's typed storage,
//! following the storage table in WB-024 ("Decoder").

use std::borrow::Cow;
use std::collections::HashMap;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::Arc;

use crate::result::{Arena, Bits, CHUNK_ROWS, Column, Data};
use crate::types::ChType;

/// How a column's cells are stored.
#[derive(Clone, Debug)]
enum Kind {
    Bool,
    Int,
    UInt,
    Big,
    Float,
    Decimal(u8),
    BigDecimal,
    Text { intern: bool },
    Temporal,
    Uuid,
    Ipv4,
    Ipv6,
    Enum(Arc<[String]>, Arc<[i16]>),
    Json,
}

/// Builds one column of the current chunk.
pub(super) struct ColBuilder {
    kind: Kind,
    nullable: bool,
    data: Data,
    nulls: Option<Bits>,
    interned: HashMap<Box<str>, [u32; 2]>,
}

fn empty_data(kind: &Kind) -> Data {
    let n = CHUNK_ROWS;
    match kind {
        Kind::Bool => Data::Bool(Bits::default()),
        Kind::Int => Data::Int(Vec::with_capacity(n)),
        Kind::UInt => Data::UInt(Vec::with_capacity(n)),
        Kind::Big => Data::Big(Arena::default()),
        Kind::Float => Data::Float(Vec::with_capacity(n)),
        Kind::Decimal(scale) => Data::Decimal {
            mantissa: Vec::with_capacity(n),
            scale: *scale,
        },
        Kind::BigDecimal => Data::BigDecimal(Arena::default()),
        Kind::Text { .. } => Data::Text(Arena::default()),
        Kind::Temporal => Data::Temporal {
            text: Arena::default(),
            key: Vec::with_capacity(n),
        },
        Kind::Uuid => Data::Uuid {
            text: Arena::default(),
            key: Vec::with_capacity(n),
        },
        Kind::Ipv4 | Kind::Ipv6 => Data::Ip {
            text: Arena::default(),
            key: Vec::with_capacity(n),
        },
        Kind::Enum(names, values) => Data::Enum {
            idx: Vec::with_capacity(n),
            names: names.clone(),
            values: values.clone(),
        },
        Kind::Json => Data::Json(Arena::default()),
    }
}

fn kind_of(ty: &ChType) -> (Kind, bool) {
    let lc = matches!(ty, ChType::LowCardinality(_))
        || matches!(ty, ChType::Nullable(t) if matches!(**t, ChType::LowCardinality(_)));
    let (base, nullable) = ty.base();
    let kind = match base {
        ChType::Bool => Kind::Bool,
        ChType::Int { signed, bits } if *bits <= 64 => {
            if *signed {
                Kind::Int
            } else {
                Kind::UInt
            }
        }
        ChType::Int { .. } => Kind::Big,
        ChType::Interval(_) => Kind::Int,
        ChType::Float32 | ChType::Float64 | ChType::BFloat16 => Kind::Float,
        ChType::Decimal { precision, scale } if *precision <= 38 => Kind::Decimal(*scale),
        ChType::Decimal { .. } => Kind::BigDecimal,
        ChType::String | ChType::FixedString(_) => Kind::Text { intern: lc },
        ChType::Date
        | ChType::Date32
        | ChType::DateTime { .. }
        | ChType::DateTime64 { .. }
        | ChType::Time
        | ChType::Time64(_) => Kind::Temporal,
        ChType::Uuid => Kind::Uuid,
        ChType::IPv4 => Kind::Ipv4,
        ChType::IPv6 => Kind::Ipv6,
        ChType::Enum { variants, .. } => {
            let names: Vec<String> = variants.iter().map(|(n, _)| n.clone()).collect();
            let values: Vec<i16> = variants.iter().map(|(_, v)| *v).collect();
            Kind::Enum(names.into(), values.into())
        }
        _ => Kind::Json,
    };
    (kind, nullable)
}

/// The inner text of a JSON string cell (unescaped), or `None` when the cell is not a string.
fn json_str(raw: &str) -> Option<Cow<'_, str>> {
    let inner = raw.strip_prefix('"')?.strip_suffix('"')?;
    if !inner.contains('\\') {
        return Some(Cow::Borrowed(inner));
    }
    serde_json::from_str::<String>(raw).ok().map(Cow::Owned)
}

/// A number cell's text, quoted or not.
fn num_text(raw: &str) -> &str {
    raw.strip_prefix('"')
        .and_then(|r| r.strip_suffix('"'))
        .unwrap_or(raw)
}

fn is_integer_text(s: &str) -> bool {
    let d = s.strip_prefix('-').unwrap_or(s);
    !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit())
}

fn is_decimal_text(s: &str) -> bool {
    let d = s.strip_prefix('-').unwrap_or(s);
    let (i, f) = d.split_once('.').unwrap_or((d, ""));
    !i.is_empty() && i.bytes().all(|b| b.is_ascii_digit()) && f.bytes().all(|b| b.is_ascii_digit())
}

/// Exact mantissa of a decimal text at `scale`.
fn decimal_mantissa(s: &str, scale: u8) -> Option<i128> {
    if !is_decimal_text(s) {
        return None;
    }
    let (neg, d) = s.strip_prefix('-').map_or((false, s), |r| (true, r));
    let (i, f) = d.split_once('.').unwrap_or((d, ""));
    let f = f.trim_end_matches('0');
    if f.len() > scale as usize {
        return None;
    }
    let mut m: i128 = 0;
    for b in i.bytes().chain(f.bytes()) {
        m = m.checked_mul(10)?.checked_add(i128::from(b - b'0'))?;
    }
    for _ in f.len()..scale as usize {
        m = m.checked_mul(10)?;
    }
    Some(if neg { -m } else { m })
}

fn parse_float(raw: &str) -> Option<f64> {
    match num_text(raw) {
        "nan" | "-nan" | "+nan" => Some(f64::NAN),
        "inf" | "+inf" => Some(f64::INFINITY),
        "-inf" => Some(f64::NEG_INFINITY),
        t => t.parse().ok(),
    }
}

/// Days since 1970-01-01 for a civil date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// A sort key for date/time text: seconds (days for dates, scaled), whole units only; ties are
/// broken by the text, which orders fractions correctly within one column.
fn temporal_key(s: &str) -> i64 {
    let num = |t: &str| t.parse::<i64>().ok();
    let date = |t: &str| -> Option<i64> {
        let mut it = t.splitn(3, '-');
        let (y, m, d) = (num(it.next()?)?, num(it.next()?)?, num(it.next()?)?);
        Some(days_from_civil(y, m, d))
    };
    let clock = |t: &str| -> Option<i64> {
        let t = t.trim_end_matches('Z');
        let (neg, t) = t.strip_prefix('-').map_or((false, t), |r| (true, r));
        let t = t.split('.').next()?;
        let mut parts = t.split(':');
        let h = num(parts.next()?)?;
        let m = parts.next().map_or(Some(0), num)?;
        let sec = parts.next().map_or(Some(0), num)?;
        let v = h * 3600 + m * 60 + sec;
        Some(if neg { -v } else { v })
    };
    let key = if s.len() >= 10 && s.as_bytes().get(4) == Some(&b'-') {
        match s.get(10..) {
            Some(rest) if !rest.is_empty() => {
                date(&s[..10]).and_then(|d| Some(d * 86_400 + clock(&rest[1..])?))
            }
            _ => date(s).map(|d| d * 86_400),
        }
    } else {
        clock(s)
    };
    key.unwrap_or(0)
}

fn uuid_key(s: &str) -> Option<u128> {
    let hex: String = s.chars().filter(|c| *c != '-').collect();
    (hex.len() == 32).then(|| u128::from_str_radix(&hex, 16).ok())?
}

impl ColBuilder {
    pub(super) fn new(ty: &ChType) -> Self {
        let (kind, nullable) = kind_of(ty);
        ColBuilder {
            data: empty_data(&kind),
            nulls: nullable.then(Bits::default),
            kind,
            nullable,
            interned: HashMap::new(),
        }
    }

    pub(super) fn fresh(other: &ColBuilder) -> Self {
        ColBuilder {
            data: empty_data(&other.kind),
            nulls: other.nullable.then(Bits::default),
            kind: other.kind.clone(),
            nullable: other.nullable,
            interned: HashMap::new(),
        }
    }

    pub(super) fn take(&mut self) -> Column {
        self.interned.clear();
        Column {
            data: std::mem::replace(&mut self.data, empty_data(&self.kind)),
            nulls: std::mem::replace(&mut self.nulls, self.nullable.then(Bits::default)),
        }
    }

    /// Drop cells past `rows` (after a row failed half-way).
    pub(super) fn truncate(&mut self, rows: usize) {
        let mut col = self.take();
        let mut fresh = ColBuilder::fresh(self);
        for r in 0..rows {
            let null = col.nulls.as_ref().is_some_and(|n| n.get(r));
            if let Some(n) = &mut fresh.nulls {
                n.push(null);
            }
            match (&mut fresh.data, &mut col.data) {
                (Data::Bool(a), Data::Bool(b)) => a.push(b.get(r)),
                (Data::Int(a), Data::Int(b)) => a.push(b[r]),
                (Data::UInt(a), Data::UInt(b)) => a.push(b[r]),
                (Data::Float(a), Data::Float(b)) => a.push(b[r]),
                (Data::Decimal { mantissa: a, .. }, Data::Decimal { mantissa: b, .. }) => {
                    a.push(b[r])
                }
                (Data::Enum { idx: a, .. }, Data::Enum { idx: b, .. }) => a.push(b[r]),
                (Data::Big(a), Data::Big(b))
                | (Data::BigDecimal(a), Data::BigDecimal(b))
                | (Data::Text(a), Data::Text(b))
                | (Data::Json(a), Data::Json(b)) => a.push(b.get(r)),
                (Data::Temporal { text: a, key: ka }, Data::Temporal { text: b, key: kb }) => {
                    a.push(b.get(r));
                    ka.push(kb[r]);
                }
                (Data::Uuid { text: a, key: ka }, Data::Uuid { text: b, key: kb })
                | (Data::Ip { text: a, key: ka }, Data::Ip { text: b, key: kb }) => {
                    a.push(b.get(r));
                    ka.push(kb[r]);
                }
                _ => {}
            }
        }
        *self = fresh;
    }

    fn push_default(&mut self) {
        match &mut self.data {
            Data::Bool(b) => b.push(false),
            Data::Int(v) => v.push(0),
            Data::UInt(v) => v.push(0),
            Data::Float(v) => v.push(0.0),
            Data::Decimal { mantissa, .. } => mantissa.push(0),
            Data::Enum { idx, .. } => idx.push(0),
            Data::Big(a) | Data::BigDecimal(a) | Data::Text(a) | Data::Json(a) => a.push(""),
            Data::Temporal { text, key } => {
                text.push("");
                key.push(0);
            }
            Data::Uuid { text, key } | Data::Ip { text, key } => {
                text.push("");
                key.push(0);
            }
        }
    }

    pub(super) fn push(&mut self, raw: &str) -> Result<(), String> {
        if raw == "null" {
            if let Some(n) = &mut self.nulls {
                n.push(true);
                self.push_default();
                return Ok(());
            }
            match &mut self.data {
                // Without `output_format_json_quote_denormals` NaN arrives as null.
                Data::Float(v) => {
                    v.push(f64::NAN);
                    return Ok(());
                }
                Data::Json(a) => {
                    a.push("null");
                    return Ok(());
                }
                _ => return Err("unexpected null".into()),
            }
        }
        let bad = || format!("{raw} does not fit the column type");
        match (&self.kind, &mut self.data) {
            (Kind::Bool, Data::Bool(b)) => match raw {
                "true" | "1" => b.push(true),
                "false" | "0" => b.push(false),
                _ => return Err(bad()),
            },
            (Kind::Int, Data::Int(v)) => v.push(num_text(raw).parse().map_err(|_| bad())?),
            (Kind::UInt, Data::UInt(v)) => v.push(num_text(raw).parse().map_err(|_| bad())?),
            (Kind::Big, Data::Big(a)) => {
                let t = num_text(raw);
                if !is_integer_text(t) {
                    return Err(bad());
                }
                a.push(t);
            }
            (Kind::Float, Data::Float(v)) => v.push(parse_float(raw).ok_or_else(bad)?),
            (Kind::Decimal(scale), Data::Decimal { mantissa, .. }) => {
                mantissa.push(decimal_mantissa(num_text(raw), *scale).ok_or_else(bad)?)
            }
            (Kind::BigDecimal, Data::BigDecimal(a)) => {
                let t = num_text(raw);
                if !is_decimal_text(t) {
                    return Err(bad());
                }
                a.push(t);
            }
            (Kind::Text { intern }, Data::Text(a)) => {
                let s = json_str(raw).ok_or_else(bad)?;
                if *intern {
                    if let Some(span) = self.interned.get(&*s) {
                        a.push_span(*span);
                    } else {
                        a.push(&s);
                        if let Some(span) = a.last_span() {
                            self.interned.insert(s.into(), span);
                        }
                    }
                } else {
                    a.push(&s);
                }
            }
            (Kind::Temporal, Data::Temporal { text, key }) => {
                let s = json_str(raw).ok_or_else(bad)?;
                key.push(temporal_key(&s));
                text.push(&s);
            }
            (Kind::Uuid, Data::Uuid { text, key }) => {
                let s = json_str(raw).ok_or_else(bad)?;
                key.push(uuid_key(&s).ok_or_else(bad)?);
                text.push(&s);
            }
            (Kind::Ipv4, Data::Ip { text, key }) => {
                let s = json_str(raw).ok_or_else(bad)?;
                let ip: Ipv4Addr = s.parse().map_err(|_| bad())?;
                key.push(u128::from(u32::from(ip)));
                text.push(&s);
            }
            (Kind::Ipv6, Data::Ip { text, key }) => {
                let s = json_str(raw).ok_or_else(bad)?;
                let ip: Ipv6Addr = s.parse().map_err(|_| bad())?;
                key.push(u128::from(ip));
                text.push(&s);
            }
            (Kind::Enum(names, _), Data::Enum { idx, .. }) => {
                let s = json_str(raw).ok_or_else(bad)?;
                let i = names.iter().position(|n| *n == *s).ok_or_else(bad)?;
                idx.push(u16::try_from(i).map_err(|_| bad())?);
            }
            (Kind::Json, Data::Json(a)) => a.push(raw),
            _ => return Err(bad()),
        }
        if let Some(n) = &mut self.nulls {
            n.push(false);
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design
mod tests {
    use super::*;

    #[test]
    fn decimals_are_exact() {
        assert_eq!(
            decimal_mantissa("-1234567890123456789012345678901234567.8", 1),
            Some(-12_345_678_901_234_567_890_123_456_789_012_345_678)
        );
        assert_eq!(decimal_mantissa("1.5", 3), Some(1500));
        assert_eq!(decimal_mantissa("1.500", 3), Some(1500));
        assert_eq!(decimal_mantissa("1.5001", 3), None);
        assert_eq!(decimal_mantissa("1e3", 0), None);
    }

    #[test]
    fn temporal_keys() {
        assert_eq!(temporal_key("1970-01-01"), 0);
        assert_eq!(temporal_key("1970-01-02 00:00:01"), 86_401);
        assert!(temporal_key("1900-01-01") < 0);
        assert!(temporal_key("2024-01-02 03:04:05.123") > temporal_key("2024-01-02 03:04:04.999"));
        assert_eq!(temporal_key("-01:00:00"), -3600);
        assert_eq!(temporal_key("123:00:00"), 123 * 3600);
        assert_eq!(
            temporal_key("2024-01-02T03:04:05Z"),
            temporal_key("2024-01-02 03:04:05")
        );
    }
}
