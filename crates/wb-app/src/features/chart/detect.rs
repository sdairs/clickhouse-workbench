//! Picking a chart for a result without asking (pure): X, the Y series, a long-format split, and
//! the kind.

use std::collections::HashSet;

use wb_query::result::{CellRef, ResultSet, Schema};
use wb_query::types::ChType;

use super::{ChartKind, ChartSpec, XAxis};

/// Series a detected chart shows at most.
pub const MAX_SERIES: usize = 6;
/// Distinct values a long-format split column may have.
pub const MAX_SPLIT: usize = 12;

/// A number to plot: ints, floats and decimals (128/256-bit ints too, as f64).
pub fn is_number(t: &ChType) -> bool {
    matches!(
        t.base().0,
        ChType::Int { .. }
            | ChType::Float32
            | ChType::Float64
            | ChType::BFloat16
            | ChType::Decimal { .. }
    )
}

/// A time axis column, with its zone.
pub fn time_zone(t: &ChType) -> Option<Option<String>> {
    match t.base().0 {
        ChType::Date | ChType::Date32 => Some(None),
        ChType::DateTime { tz } | ChType::DateTime64 { tz, .. } => Some(tz.clone()),
        _ => None,
    }
}

/// A category axis column: strings, enums and booleans.
pub fn is_category(t: &ChType) -> bool {
    matches!(
        t.base().0,
        ChType::String | ChType::FixedString(_) | ChType::Enum { .. } | ChType::Bool
    )
}

/// `id`, `*_id` and `*Id` are keys, not measures.
pub fn is_id_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("id") || name.ends_with("_id") || name.ends_with("Id")
}

/// A cell as f64; `None` for NULL, text and anything not a number.
pub fn number(c: CellRef<'_>) -> Option<f64> {
    match c {
        CellRef::Int(v) => Some(v as f64),
        CellRef::UInt(v) => Some(v as f64),
        CellRef::Float(v) => Some(v),
        CellRef::Decimal { mantissa, scale } => {
            Some(mantissa as f64 / 10f64.powi(i32::from(scale)))
        }
        CellRef::Big(t) | CellRef::BigDecimal(t) => t.parse().ok(),
        CellRef::Bool(b) => Some(if b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

/// The text of a category cell (`NULL` for NULL).
pub fn label(c: CellRef<'_>) -> String {
    match c {
        CellRef::Null => "NULL".to_owned(),
        CellRef::Bool(b) => b.to_string(),
        CellRef::Text(t)
        | CellRef::Enum(t)
        | CellRef::Temporal(t)
        | CellRef::Uuid(t)
        | CellRef::Ip(t)
        | CellRef::Json(t)
        | CellRef::Big(t)
        | CellRef::BigDecimal(t) => t.to_owned(),
        c => number(c).map(super::ticks::compact).unwrap_or_default(),
    }
}

fn non_decreasing(rows: &ResultSet, col: usize) -> bool {
    let mut last = f64::NEG_INFINITY;
    for r in 0..rows.len() {
        match number(rows.cell(r, col)) {
            Some(v) if v >= last => last = v,
            _ => return false,
        }
    }
    true
}

fn distinct(rows: &ResultSet, col: usize, cap: usize) -> Option<usize> {
    let mut seen = HashSet::new();
    for r in 0..rows.len() {
        seen.insert(label(rows.cell(r, col)));
        if seen.len() > cap {
            return None;
        }
    }
    Some(seen.len())
}

/// The chart for `rows` (see the issue's auto-detect rules); `None` without a numeric column to
/// plot.
pub fn detect(schema: &Schema, rows: &ResultSet) -> Option<ChartSpec> {
    let cols = &schema.columns;
    let time = cols
        .iter()
        .enumerate()
        .find_map(|(i, c)| time_zone(&c.ty).map(|tz| XAxis::Time { col: i, tz }));
    let x = time.or_else(|| {
        cols.iter()
            .position(|c| is_category(&c.ty))
            .map(|col| XAxis::Category { col })
            .or_else(|| {
                (0..cols.len())
                    .find(|&i| is_number(&cols[i].ty) && non_decreasing(rows, i))
                    .map(|col| XAxis::Numeric { col })
            })
    });
    let x = x.unwrap_or(XAxis::RowNumber);
    let x_col = x.col();
    let ys: Vec<usize> = cols
        .iter()
        .enumerate()
        .filter(|(i, c)| Some(*i) != x_col && is_number(&c.ty) && !is_id_name(&c.name))
        .map(|(i, _)| i)
        .take(MAX_SERIES)
        .collect();
    if ys.is_empty() {
        return None;
    }
    let mut split_by = None;
    if matches!(x, XAxis::Time { .. }) && ys.len() == 1 {
        let cats: Vec<usize> = (0..cols.len())
            .filter(|&i| Some(i) != x_col && is_category(&cols[i].ty))
            .collect();
        if let [c] = cats[..]
            && distinct(rows, c, MAX_SPLIT).is_some()
        {
            split_by = Some(c);
        }
    }
    let kind = match x {
        XAxis::Category { .. } => ChartKind::Bar,
        _ => ChartKind::Line,
    };
    Some(ChartSpec {
        kind,
        x,
        ys,
        split_by,
    })
}

/// Whether the result has anything to chart: ≥ 2 rows and a numeric column.
pub fn chartable(schema: &Schema, rows: &ResultSet) -> bool {
    rows.len() >= 2 && schema.columns.iter().any(|c| is_number(&c.ty))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design
pub(super) mod tests {
    use std::sync::Arc;

    use wb_query::decode::{RowDecoder, WireFormat};
    use wb_query::transport::QueryEvent;

    use super::*;

    /// A result from `JSONCompactEachRowWithNamesAndTypes` text.
    pub fn rows(body: &str) -> ResultSet {
        let mut d = RowDecoder::new(WireFormat::CompactWithNamesAndTypes, 1_000_000);
        let mut evs = d.feed(body.as_bytes());
        evs.extend(d.finish());
        let mut rs = ResultSet::default();
        for e in evs {
            match e {
                QueryEvent::Schema(s) => rs = ResultSet::new(s),
                QueryEvent::Rows(c) => rs.push(c),
                _ => {}
            }
        }
        rs
    }

    fn spec(body: &str) -> Option<ChartSpec> {
        let rs = rows(body);
        let schema: Arc<Schema> = rs.schema_arc().clone();
        detect(&schema, &rs)
    }

    #[test]
    fn time_and_count_is_a_line_over_time() {
        let s = spec(
            "[\"h\",\"count()\"]\n[\"DateTime('Europe/Berlin')\",\"UInt64\"]\n[\"2026-11-06 00:00:00\",\"5\"]\n[\"2026-11-06 01:00:00\",\"7\"]\n",
        )
        .expect("a chart");
        assert_eq!(s.kind, ChartKind::Line);
        assert_eq!(
            s.x,
            XAxis::Time {
                col: 0,
                tz: Some("Europe/Berlin".into())
            }
        );
        assert_eq!(s.ys, [1]);
        assert_eq!(s.split_by, None);
    }

    #[test]
    fn a_string_and_two_numbers_are_bars_with_two_series() {
        let s = spec(
            "[\"country\",\"orders\",\"revenue\"]\n[\"LowCardinality(String)\",\"UInt32\",\"Float64\"]\n[\"DE\",10,12.5]\n[\"FR\",7,3.1]\n",
        )
        .expect("a chart");
        assert_eq!(s.kind, ChartKind::Bar);
        assert_eq!(s.x, XAxis::Category { col: 0 });
        assert_eq!(s.ys, [1, 2]);
    }

    #[test]
    fn time_a_tag_and_a_value_split_into_one_series_per_tag() {
        let mut b = String::from("[\"t\",\"tag\",\"v\"]\n[\"Date\",\"String\",\"Float64\"]\n");
        for d in 1..=3 {
            for tag in ["a", "b", "c", "d", "e"] {
                b.push_str(&format!("[\"2026-11-0{d}\",\"{tag}\",{d}.5]\n"));
            }
        }
        let rs = rows(&b);
        let s = detect(rs.schema(), &rs).expect("a chart");
        assert_eq!(s.split_by, Some(1));
        assert_eq!(s.ys, [2]);
        let (series, _) = super::super::prepare::prepare(&s, &rs);
        assert_eq!(series.len(), 5);
    }

    #[test]
    fn id_columns_are_not_series() {
        let s =
            spec("[\"user_id\",\"n\"]\n[\"UInt64\",\"UInt64\"]\n[1,10]\n[2,3]\n").expect("a chart");
        assert_eq!(s.ys, [1]);
        assert_eq!(s.x, XAxis::Numeric { col: 0 });
        let s =
            spec("[\"id\",\"userId\",\"n\"]\n[\"UInt64\",\"UInt64\",\"Int8\"]\n[3,1,1]\n[2,2,2]\n")
                .expect("a chart");
        assert_eq!(s.ys, [2]);
        assert_eq!(
            s.x,
            XAxis::Numeric { col: 1 },
            "the first non-decreasing column"
        );
    }

    #[test]
    fn numbers_from_cells() {
        assert_eq!(
            number(CellRef::Decimal {
                mantissa: 1250,
                scale: 2
            }),
            Some(12.5)
        );
        assert_eq!(
            number(CellRef::Big("340282366920938463463374607431768211455")),
            Some(3.402823669209385e38)
        );
        assert_eq!(number(CellRef::Null), None);
        assert!(number(CellRef::Float(f64::NAN)).is_some_and(f64::is_nan));
    }

    #[test]
    fn no_numeric_column_is_no_chart() {
        assert_eq!(
            spec(
                "[\"a\",\"b\"]\n[\"String\",\"Date\"]\n[\"x\",\"2026-11-06\"]\n[\"y\",\"2026-11-07\"]\n"
            ),
            None
        );
        let rs = rows("[\"a\"]\n[\"String\"]\n[\"x\"]\n[\"y\"]\n");
        assert!(!chartable(rs.schema(), &rs));
    }
}
