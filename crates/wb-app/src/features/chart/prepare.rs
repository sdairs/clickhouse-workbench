//! Turning loaded rows into series (pure): values to f64 with NULL, NaN and ±inf as gaps, time
//! text to seconds, sorting by X for lines and areas, the 200-category cap for bars, and
//! downsampling.

use wb_query::result::{CellRef, ResultSet};

use super::detect::{label, number};
use super::downsample::lttb;
use super::ticks::parse_time;
use super::{ChartKind, ChartSpec, XAxis};

/// A line or area series over this many points is downsampled.
pub const MAX_POINTS: usize = 2_000;
/// Points across every series at most (each gets an equal share).
pub const TOTAL_POINTS: usize = 12_000;
/// Categories a bar chart shows at most.
pub const MAX_CATEGORIES: usize = 200;

/// One plotted series.
#[derive(Clone, Debug, PartialEq)]
pub struct Series {
    pub name: String,
    /// `[x, y]`; a `NaN` y is a gap.
    pub points: Vec<[f64; 2]>,
}

/// What the X axis is.
#[derive(Clone, Debug, PartialEq)]
pub enum XKind {
    /// Naive seconds since the epoch in the column's zone.
    Time {
        tz: Option<String>,
    },
    /// `x` is the category's index into `AxisInfo::categories`.
    Category,
    Numeric,
    /// `x` is the 1-based row number.
    RowNumber,
}

/// The axes' extent and labels.
#[derive(Clone, Debug, PartialEq)]
pub struct AxisInfo {
    pub x: XKind,
    pub x_title: String,
    pub x_range: [f64; 2],
    pub y_range: [f64; 2],
    /// Category labels in row order (bars).
    pub categories: Vec<String>,
    /// Categories in the result before the cap.
    pub total_categories: usize,
}

fn y_of(c: CellRef<'_>) -> f64 {
    number(c).filter(|v| v.is_finite()).unwrap_or(f64::NAN)
}

/// The series and axes for `spec` over `rows` (see the module docs).
pub fn prepare(spec: &ChartSpec, rows: &ResultSet) -> (Vec<Series>, AxisInfo) {
    let schema = rows.schema();
    let n = rows.len();
    let name = |c: usize| {
        schema
            .columns
            .get(c)
            .map(|m| m.name.clone())
            .unwrap_or_default()
    };
    let (kind, x_title, take) = match &spec.x {
        XAxis::Time { col, tz } => (XKind::Time { tz: tz.clone() }, name(*col), n),
        XAxis::Category { col } => (XKind::Category, name(*col), n.min(MAX_CATEGORIES)),
        XAxis::Numeric { col } => (XKind::Numeric, name(*col), n),
        XAxis::RowNumber => (XKind::RowNumber, "row".to_owned(), n),
    };
    let x_at = |r: usize| -> f64 {
        match &spec.x {
            XAxis::Time { col, .. } => match rows.cell(r, *col) {
                CellRef::Temporal(t) | CellRef::Text(t) => parse_time(t).unwrap_or(f64::NAN),
                _ => f64::NAN,
            },
            XAxis::Category { .. } => r as f64,
            XAxis::Numeric { col } => y_of(rows.cell(r, *col)),
            XAxis::RowNumber => (r + 1) as f64,
        }
    };
    let xs: Vec<f64> = (0..take).map(x_at).collect();
    let mut series: Vec<Series> = match spec.split_by {
        Some(by) => {
            let y = spec.ys.first().copied().unwrap_or(0);
            let mut order: Vec<String> = Vec::new();
            let mut out: Vec<Series> = Vec::new();
            for (r, &x) in xs.iter().enumerate() {
                let key = label(rows.cell(r, by));
                let i = match order.iter().position(|k| *k == key) {
                    Some(i) => i,
                    None => {
                        order.push(key.clone());
                        out.push(Series {
                            name: key,
                            points: Vec::new(),
                        });
                        order.len() - 1
                    }
                };
                out[i].points.push([x, y_of(rows.cell(r, y))]);
            }
            out
        }
        None => spec
            .ys
            .iter()
            .map(|&c| Series {
                name: name(c),
                points: xs
                    .iter()
                    .enumerate()
                    .map(|(r, &x)| [x, y_of(rows.cell(r, c))])
                    .collect(),
            })
            .collect(),
    };
    let lines = spec.kind != ChartKind::Bar;
    let share = (TOTAL_POINTS / series.len().max(1)).min(MAX_POINTS);
    for s in &mut series {
        s.points.retain(|p| p[0].is_finite());
        if lines {
            if !s.points.windows(2).all(|w| w[0][0] <= w[1][0]) {
                s.points.sort_by(|a, b| a[0].total_cmp(&b[0]));
            }
            if s.points.len() > share {
                s.points = lttb(&s.points, share);
            }
        }
    }
    let categories = match &spec.x {
        XAxis::Category { col } => (0..take).map(|r| label(rows.cell(r, *col))).collect(),
        _ => Vec::new(),
    };
    let finite = |f: fn(&[f64; 2]) -> f64| {
        series
            .iter()
            .flat_map(|s| s.points.iter().map(f))
            .filter(|v| v.is_finite())
            .fold([f64::INFINITY, f64::NEG_INFINITY], |[lo, hi], v| {
                [lo.min(v), hi.max(v)]
            })
    };
    let mut x_range = finite(|p| p[0]);
    let mut y_range = finite(|p| p[1]);
    if kind == XKind::Category {
        x_range = [-0.5, take as f64 - 0.5];
    }
    if !x_range[0].is_finite() {
        x_range = [0.0, 1.0];
    }
    if !y_range[0].is_finite() {
        y_range = [0.0, 1.0];
    }
    if spec.kind != ChartKind::Line {
        y_range = [y_range[0].min(0.0), y_range[1].max(0.0)];
    }
    (
        series,
        AxisInfo {
            x: kind,
            x_title,
            x_range,
            y_range,
            categories,
            total_categories: n,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::super::detect::tests::rows;
    use super::*;

    fn spec(kind: ChartKind, x: XAxis, ys: Vec<usize>) -> ChartSpec {
        ChartSpec {
            kind,
            x,
            ys,
            split_by: None,
        }
    }

    #[test]
    fn nulls_nan_and_inf_are_gaps_and_lines_sort_by_x() {
        let rs = rows(
            "[\"x\",\"y\"]\n[\"Int32\",\"Nullable(Float64)\"]\n[3,1.5]\n[1,null]\n[2,\"nan\"]\n[4,\"inf\"]\n[0,2]\n",
        );
        let (s, ax) = prepare(
            &spec(ChartKind::Line, XAxis::Numeric { col: 0 }, vec![1]),
            &rs,
        );
        let xs: Vec<f64> = s[0].points.iter().map(|p| p[0]).collect();
        assert_eq!(xs, [0.0, 1.0, 2.0, 3.0, 4.0]);
        let gaps = s[0].points.iter().filter(|p| p[1].is_nan()).count();
        assert_eq!(gaps, 3);
        assert_eq!(ax.y_range, [1.5, 2.0]);
        assert_eq!(ax.x_range, [0.0, 4.0]);
    }

    #[test]
    fn bars_keep_row_order_include_zero_and_cap_categories() {
        let mut b = String::from("[\"k\",\"v\"]\n[\"String\",\"Int64\"]\n");
        for i in 0..250 {
            b.push_str(&format!("[\"c{i}\",{}]\n", 10 + i % 3));
        }
        let rs = rows(&b);
        let (s, ax) = prepare(
            &spec(ChartKind::Bar, XAxis::Category { col: 0 }, vec![1]),
            &rs,
        );
        assert_eq!(s[0].points.len(), MAX_CATEGORIES);
        assert_eq!(ax.categories.len(), MAX_CATEGORIES);
        assert_eq!(ax.total_categories, 250);
        assert_eq!(ax.categories[0], "c0");
        assert_eq!(ax.y_range, [0.0, 12.0]);
    }

    #[test]
    fn long_series_downsample_to_an_equal_share() {
        let mut b = String::from("[\"t\",\"a\",\"b\"]\n[\"DateTime\",\"UInt64\",\"Float32\"]\n");
        for i in 0..10_000u64 {
            let (d, h, m) = (1 + i / 1440, (i / 60) % 24, i % 60);
            b.push_str(&format!(
                "[\"2026-01-{d:02} {h:02}:{m:02}:00\",{i},{}]\n",
                i % 7
            ));
        }
        let rs = rows(&b);
        let (s, ax) = prepare(
            &spec(
                ChartKind::Area,
                XAxis::Time { col: 0, tz: None },
                vec![1, 2],
            ),
            &rs,
        );
        assert!(s.iter().all(|s| s.points.len() == MAX_POINTS));
        assert_eq!(ax.y_range[0], 0.0, "areas include zero");
        assert!(matches!(ax.x, XKind::Time { .. }));
        let many: Vec<usize> = (1..=2).cycle().take(7).collect();
        let (s, _) = prepare(
            &spec(ChartKind::Line, XAxis::Time { col: 0, tz: None }, many),
            &rs,
        );
        assert!(s.iter().all(|s| s.points.len() == TOTAL_POINTS / 7));
    }
}
