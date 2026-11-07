//! Hover: the nearest X by binary search, a crosshair that moves by a `Live` offset, and the value
//! card. A pointer move that stays in the same X bucket only sets the `Live` value and says
//! `tx.live_only()`, so the view does not re-run; crossing to another bucket commits and the card
//! re-renders.

use std::collections::BTreeSet;

use rune::{El, Tx, col, el, row, text};

use super::draw::Drawn;
use super::palette;
use super::prepare::XKind;
use super::ticks::Civil;
use crate::feature::ViewCtx;
use crate::features::results::entries::spaced;
use crate::shell::TabId;
use crate::state::AppState;

/// The card's width.
pub const CARD_W: f32 = 200.0;

/// The index of the value in `xs` (sorted) nearest `x`.
pub fn nearest(xs: &[f32], x: f32) -> Option<usize> {
    if xs.is_empty() {
        return None;
    }
    let i = xs.partition_point(|v| *v < x);
    if i == 0 {
        return Some(0);
    }
    if i >= xs.len() {
        return Some(xs.len() - 1);
    }
    Some(if x - xs[i - 1] <= xs[i] - x { i - 1 } else { i })
}

/// A pointer move over the plot (local points).
pub fn on_move(s: &mut AppState, key: (TabId, usize), x: f32, y: f32, tx: &mut Tx) {
    let Some(c) = s.chart.entries.get_mut(&key) else {
        tx.live_only();
        return;
    };
    let Some(d) = c.cache.as_ref() else {
        tx.live_only();
        return;
    };
    let [rx, ry, rw, rh] = d.rect;
    let inside = x >= rx - 6.0 && x <= rx + rw + 6.0 && y >= ry - 6.0 && y <= ry + rh + 6.0;
    let b = if inside {
        nearest(&d.bucket_px, x)
    } else {
        None
    };
    if let Some(i) = b {
        c.crosshair.set([d.bucket_px[i].round(), ry]);
    }
    if b == c.hover {
        tx.live_only();
    } else {
        c.hover = b;
    }
}

/// The value of `points` (sorted by x) at `x`: the point there, else none.
fn value_at(points: &[[f64; 2]], x: f64) -> Option<f64> {
    let i = points.partition_point(|p| p[0] < x);
    let p = points.get(i).filter(|p| p[0] == x)?;
    p[1].is_finite().then_some(p[1])
}

/// `51 204`, `0.0412`, `-3.5`.
pub fn value_text(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 9.0e15 {
        let n = v.abs() as u64;
        let sign = if v < 0.0 { "-" } else { "" };
        return format!("{sign}{}", spaced(n));
    }
    let s = format!("{v:.6}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    s.to_owned()
}

/// The X label the card leads with.
pub fn x_text(d: &Drawn, b: usize) -> String {
    let Some(&x) = d.buckets.get(b) else {
        return String::new();
    };
    match &d.axis.x {
        XKind::Time { .. } => {
            let c = Civil::from_secs(x);
            if c.hour == 0 && c.min == 0 && c.sec == 0 {
                format!("{}-{:02}-{:02}", c.year, c.month, c.day)
            } else {
                format!(
                    "{}-{:02}-{:02} {:02}:{:02}:{:02}",
                    c.year, c.month, c.day, c.hour, c.min, c.sec
                )
            }
        }
        XKind::Category => d.axis.categories.get(b).cloned().unwrap_or_default(),
        XKind::Numeric => value_text(x),
        XKind::RowNumber => format!("row {}", spaced(x as u64)),
    }
}

/// The value card at bucket `b`: the X label, then one row per shown series.
pub fn card(d: &Drawn, hidden: &BTreeSet<usize>, b: usize, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let px = d.bucket_px.get(b).copied().unwrap_or(d.rect[0]);
    let right = d.rect[0] + d.rect[2];
    let left = if px + 12.0 + CARD_W > right {
        (px - 12.0 - CARD_W).max(0.0)
    } else {
        px + 12.0
    };
    let x = d.buckets.get(b).copied().unwrap_or(f64::NAN);
    let mut c = col()
        .key("chart/card")
        .role("status")
        .w(CARD_W)
        .padding(8.0)
        .gap(4.0)
        .radius(k.radius.md)
        .fill(k.c.surface_raised)
        .border(1.0, k.c.border_weak)
        .absolute(left, d.rect[1] + 4.0)
        .inert()
        .child(
            text(x_text(d, b))
                .key("chart/card/x")
                .font(k.ty.small_medium)
                .color(k.c.text_strong)
                .truncate(),
        );
    for (i, s) in d.series.iter().enumerate() {
        if hidden.contains(&i) {
            continue;
        }
        let v = value_at(&s.points, x).map_or_else(|| "—".to_owned(), value_text);
        c = c.child(
            row()
                .key(format!("chart/card/{i}"))
                .w_full()
                .gap(6.0)
                .center_y()
                .child(el().size(8.0, 8.0).radius(4.0).fill(palette::series(i)))
                .child(
                    text(s.name.clone())
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .truncate()
                        .grow(1.0)
                        .shrink(),
                )
                .child(text(v).font(k.ty.mono).color(k.c.text_base)),
        );
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_by_binary_search() {
        let xs = [10.0, 20.0, 40.0];
        assert_eq!(nearest(&xs, 0.0), Some(0));
        assert_eq!(nearest(&xs, 14.9), Some(0));
        assert_eq!(nearest(&xs, 15.1), Some(1));
        assert_eq!(nearest(&xs, 31.0), Some(2));
        assert_eq!(nearest(&xs, 99.0), Some(2));
        assert_eq!(nearest(&[], 1.0), None);
    }

    #[test]
    fn values_read_exactly() {
        assert_eq!(value_text(51204.0), "51 204");
        assert_eq!(value_text(0.0412), "0.0412");
        assert_eq!(value_text(-3.5), "-3.5");
        let pts = [[1.0, 5.0], [2.0, f64::NAN], [3.0, 7.0]];
        assert_eq!(value_at(&pts, 3.0), Some(7.0));
        assert_eq!(value_at(&pts, 2.0), None);
        assert_eq!(value_at(&pts, 2.5), None);
    }
}
