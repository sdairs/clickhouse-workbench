//! Series colours: six categorical hues that hold contrast on the dark brand theme (WB-002 has no
//! chart tokens). The accent leads. None is a status hue (green, amber, red) or the faint
//! neutrals, so a series never reads as a target's status (FU-04/FU-05).

use rune::Color;

use crate::theme::brand;

/// The series colours, in order.
pub const SERIES: [Color; 6] = [
    brand::PRIMARY_400,
    brand::BLUE_400,
    brand::srgb(0xC27AFF), // purple-400, the staging badge's hue
    brand::srgb(0x2DD4BF), // teal-400
    brand::srgb(0xF472B6), // pink-400
    brand::NEUTRAL_200,
];

/// The colour of series `i` (cycling past six).
pub fn series(i: usize) -> Color {
    SERIES[i % SERIES.len()]
}

/// `c` at `a` alpha (area fills).
pub fn alpha(c: Color, a: f32) -> Color {
    Color { a: c.a * a, ..c }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lum(c: Color) -> f32 {
        // Rune colours are linear already.
        0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b
    }

    #[test]
    fn every_series_colour_holds_contrast_on_the_page_and_is_distinct() {
        let page = lum(brand::PAGE);
        for c in SERIES {
            let ratio = (lum(c) + 0.05) / (page + 0.05);
            assert!(ratio >= 4.5, "{c:?} contrast {ratio}");
        }
        for (i, a) in SERIES.iter().enumerate() {
            for b in &SERIES[i + 1..] {
                let d = (a.r - b.r).abs() + (a.g - b.g).abs() + (a.b - b.b).abs();
                assert!(d > 0.25, "{a:?} and {b:?} too close");
            }
        }
    }
}
