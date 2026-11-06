//! ClickHouse's dark brand palette, as clickhouse.com's stylesheets set it (read 2026-11-06:
//! Tailwind custom properties and the `body` rule). These are the only base colours the theme
//! uses; the kit and the app tokens derive everything else from them. If brand guidelines from
//! design differ, they win, and this file and WB-002's source table change together.

use rune::Color;

/// `body` background (the site lays a `#292924 → #0f0f0f` gradient over it; the app stays flat).
pub const PAGE: Color = srgb(0x131312);
/// Deepest background: sidebar and dock behind the main pane.
pub const NEUTRAL_950: Color = srgb(0x0A0A0A);
/// Panels.
pub const NEUTRAL_900: Color = srgb(0x151515);
/// Raised panels.
pub const NEUTRAL_800: Color = srgb(0x1D1D1D);
/// Warm raised surface.
pub const NEUTRAL_750: Color = srgb(0x1F1F1C);
/// Cards, inputs.
pub const NEUTRAL_725: Color = srgb(0x282828);
/// Borders, hover fills.
pub const NEUTRAL_700: Color = srgb(0x414141);
/// Faint text, strong borders (2.9:1 on `PAGE`: decoration and disabled text only).
pub const NEUTRAL_600: Color = srgb(0x606060);
/// Muted text (`--lead-color`).
pub const NEUTRAL_400: Color = srgb(0xA0A0A0);
/// Body text (`body { color }`).
pub const NEUTRAL_200: Color = srgb(0xDFDFDF);
/// Headings (`--heading-color`).
pub const WHITE: Color = srgb(0xFFFFFF);
/// ClickHouse yellow: primary buttons, accents, focus. Never a status.
pub const PRIMARY_300: Color = srgb(0xFAFF69);
/// Yellow hover.
pub const PRIMARY_400: Color = srgb(0xEEF400);
/// Yellow pressed / dimmed.
pub const PRIMARY_500: Color = srgb(0x9FA300);
/// Yellow-tinted dark surface: selection, the active row.
pub const PRIMARY_800: Color = srgb(0x1F2014);
/// Text on yellow buttons.
pub const INK_ON_YELLOW: Color = srgb(0x161517);
/// Success.
pub const GREEN_500: Color = srgb(0x00C758);
/// Warning.
pub const AMBER_500: Color = srgb(0xF99C00);
/// Danger.
pub const RED_500: Color = srgb(0xFB2C36);
/// Danger text.
pub const RED_400: Color = srgb(0xFF6568);
/// Info, links.
pub const BLUE_400: Color = srgb(0x54A2FF);

/// Every brand colour with its site name and hex, in the source table's order (the gallery's
/// swatches).
pub const ALL: &[(&str, &str, Color)] = &[
    ("page", "#131312", PAGE),
    ("neutral-950", "#0A0A0A", NEUTRAL_950),
    ("neutral-900", "#151515", NEUTRAL_900),
    ("neutral-800", "#1D1D1D", NEUTRAL_800),
    ("neutral-750", "#1F1F1C", NEUTRAL_750),
    ("neutral-725", "#282828", NEUTRAL_725),
    ("neutral-700", "#414141", NEUTRAL_700),
    ("neutral-600", "#606060", NEUTRAL_600),
    ("neutral-400", "#A0A0A0", NEUTRAL_400),
    ("neutral-200", "#DFDFDF", NEUTRAL_200),
    ("white", "#FFFFFF", WHITE),
    ("primary-300", "#FAFF69", PRIMARY_300),
    ("primary-400", "#EEF400", PRIMARY_400),
    ("primary-500", "#9FA300", PRIMARY_500),
    ("primary-800", "#1F2014", PRIMARY_800),
    ("ink on yellow", "#161517", INK_ON_YELLOW),
    ("green-500", "#00C758", GREEN_500),
    ("amber-500", "#F99C00", AMBER_500),
    ("red-500", "#FB2C36", RED_500),
    ("red-400", "#FF6568", RED_400),
    ("blue-400", "#54A2FF", BLUE_400),
];

/// An opaque sRGB `0xRRGGBB` as Rune's linear [`Color`], at compile time: the same transfer
/// function as `rune::color::hex`, with `x^2.4` as `x² · ⁵√x²` (Newton's method, in `f64`).
pub const fn srgb(rgb: u32) -> Color {
    Color {
        r: decode((rgb >> 16) as u8),
        g: decode((rgb >> 8) as u8),
        b: decode(rgb as u8),
        a: 1.0,
    }
}

const fn decode(v: u8) -> f32 {
    let c = v as f64 / 255.0;
    if c <= 0.040_45 {
        return (c / 12.92) as f32;
    }
    let x = (c + 0.055) / 1.055;
    let sq = x * x;
    // Newton's method for y⁵ = sq converges from above for sq in (0, 1].
    let mut y = 1.0_f64;
    let mut i = 0;
    while i < 64 {
        let y4 = y * y * y * y;
        y -= (y4 * y - sq) / (5.0 * y4);
        i += 1;
    }
    (sq * y) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WB-002's source table, typed out again: guards accidental edits to the constants.
    const SOURCE: &[(&str, &str)] = &[
        ("page", "#131312"),
        ("neutral-950", "#0a0a0a"),
        ("neutral-900", "#151515"),
        ("neutral-800", "#1d1d1d"),
        ("neutral-750", "#1f1f1c"),
        ("neutral-725", "#282828"),
        ("neutral-700", "#414141"),
        ("neutral-600", "#606060"),
        ("neutral-400", "#a0a0a0"),
        ("neutral-200", "#dfdfdf"),
        ("white", "#ffffff"),
        ("primary-300", "#faff69"),
        ("primary-400", "#eef400"),
        ("primary-500", "#9fa300"),
        ("primary-800", "#1f2014"),
        ("ink on yellow", "#161517"),
        ("green-500", "#00c758"),
        ("amber-500", "#f99c00"),
        ("red-500", "#fb2c36"),
        ("red-400", "#ff6568"),
        ("blue-400", "#54a2ff"),
    ];

    #[test]
    fn brand_constants_equal_the_source_table() {
        assert_eq!(ALL.len(), SOURCE.len());
        for ((name, hex, color), (want_name, want_hex)) in ALL.iter().zip(SOURCE) {
            assert_eq!(name, want_name);
            assert_eq!(hex.to_ascii_lowercase(), *want_hex, "{name}");
            assert_eq!(color.hex(), format!("{want_hex}ff"), "{name}");
        }
    }

    #[test]
    fn compile_time_decoding_matches_rune() {
        for v in 0..=255u8 {
            let rgb = u32::from(v) * 0x01_01_01;
            let want = rune::color::hex(&format!("#{v:02x}{v:02x}{v:02x}"))
                .unwrap_or_else(|| panic!("hex {v}"));
            let got = srgb(rgb);
            assert!(
                (got.r - want.r).abs() < 1e-6,
                "{v}: {} vs {}",
                got.r,
                want.r
            );
            assert_eq!(got.hex(), want.hex());
        }
    }
}
