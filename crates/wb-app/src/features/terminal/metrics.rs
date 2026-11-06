//! The terminal's cell metrics: one monospace cell's advance and height, measured from the font
//! as the window lays it out.
//!
//! The grid is set in the mono slot (Inconsolata, D-16) at 13 pt. Its line height is the cell
//! height, and it is 17 pt rather than the kit's 18 pt code line: Inconsolata's box-drawing
//! glyphs (U+2500–U+257F) run from −0.4 em to 1.0 em, so with the half-leading Rune lays text
//! out with, a vertical line (│ ║ ┃) reaches both cell edges only while the line height is at
//! most ≈ 1.33 em (17.3 pt at 13 pt). At 18 pt they stop 0.35 pt short of each edge and a
//! stack of `│` shows a seam between rows; at 17 pt they overlap the next row slightly and
//! join. 17 pt is also a whole number of device pixels at 1× and 2×, so rows never land on
//! half pixels.

use std::cell::Cell;

use rune::TextStyle;

/// Point size of the grid text.
pub const FONT_SIZE: f32 = 13.0;
/// Line height = cell height (see the module docs for why it isn't the kit's 18 pt).
pub const LINE_HEIGHT: f32 = 17.0;

/// The grid's text style: the mono slot, regular weight, the cell height as its line height.
pub fn style() -> TextStyle {
    TextStyle::new(FONT_SIZE, 400.0).mono().lh(LINE_HEIGHT)
}

/// One cell, in points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    pub cell_w: f32,
    pub cell_h: f32,
    /// `rune::text::font_epoch()` when measured: changes when the fonts behind the slots do.
    pub epoch: u64,
}

impl Metrics {
    /// A hashable stand-in for the metrics, for memo versions.
    pub fn key(self) -> (u32, u32, u64) {
        (self.cell_w.to_bits(), self.cell_h.to_bits(), self.epoch)
    }

    /// The cell under a point in grid coordinates, clamped into a `cols` × `rows` grid.
    pub fn cell_at(self, x: f32, y: f32, cols: u16, rows: u16) -> (u16, u16) {
        let clamp = |v: f32, n: u16| (v.max(0.0) as u32).min(n.saturating_sub(1) as u32) as u16;
        (
            clamp((x / self.cell_w).floor(), cols),
            clamp((y / self.cell_h).floor(), rows),
        )
    }

    /// How many whole cells fit in `w` × `h` points.
    pub fn fit(self, w: f32, h: f32) -> (u16, u16) {
        let n = |v: f32, c: f32| (v / c).floor().clamp(1.0, u16::MAX as f32) as u16;
        (n(w, self.cell_w), n(h, self.cell_h))
    }
}

/// The probe the view lays out to read the advance the renderer really uses: `rune::text::
/// measure` runs on its own text system, whose mono slot need not be the window's (in headless
/// runs and tests it measures the sans face), so the grid measures itself instead.
pub const PROBE_KEY: &str = "terminal/probe";
/// The probe's text: long, so rounding its width to a device pixel moves a cell by < 0.01 pt.
pub const PROBE: &str = "MMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMM";

thread_local! {
    static PROBED: Cell<Option<(f32, u64)>> = const { Cell::new(None) };
}

/// Records the probe's laid-out width (from `Cx::layout_size` in the view).
pub fn observe(width: Option<f32>) {
    if let Some(w) = width.filter(|w| *w > 0.0) {
        PROBED.set(Some((w / PROBE.len() as f32, rune::text::font_epoch())));
    }
}

/// The current cell metrics: the probe's advance once the view has laid it out (until the
/// fonts change), else half an em, Inconsolata's advance.
pub fn current() -> Metrics {
    let epoch = rune::text::font_epoch();
    let cell_w = PROBED
        .get()
        .filter(|(_, e)| *e == epoch)
        .map_or(FONT_SIZE * 0.5, |(w, _)| w);
    Metrics {
        cell_w,
        cell_h: LINE_HEIGHT,
        epoch,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_fit_and_clamp() {
        let m = Metrics {
            cell_w: 6.5,
            cell_h: 17.0,
            epoch: 0,
        };
        assert_eq!(m.fit(520.0, 408.0), (80, 24));
        assert_eq!(m.fit(523.0, 410.0), (80, 24));
        assert_eq!(m.fit(1.0, 1.0), (1, 1));
        assert_eq!(m.cell_at(13.1, 34.5, 80, 24), (2, 2));
        assert_eq!(m.cell_at(-4.0, 9999.0, 80, 24), (0, 23));
    }

    #[test]
    fn the_measured_cell_is_a_positive_monospace_advance() {
        let m = current();
        assert!(m.cell_w > 3.0 && m.cell_w < 13.0, "{m:?}");
        assert_eq!(m.cell_h, LINE_HEIGHT);
        // Box glyphs reach −0.4 em … 1.0 em: they join only while the line is ≤ 1.33 em.
        const { assert!(LINE_HEIGHT <= FONT_SIZE * 1.33) };
    }
}
