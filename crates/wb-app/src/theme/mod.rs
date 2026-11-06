//! ClickHouse's dark brand theme on `rune_kit::Kit` (WB-002, D-16): dark only, whatever the
//! system appearance. Every screen reads colours and type from here.
//!
//! ```ignore
//! let th = theme::theme();
//! row().child(theme::status_dot(th.t, StatusHue::Running, false))
//!      .child(theme::tag_badge(&th, TagHue::Prod, "prod"))
//! ```

pub mod brand;
mod fonts;
mod tokens;

use std::sync::OnceLock;

use rune::{El, Icon, LoopSpec, TextStyle, el, icon, row, text};
use rune_kit::{Kit, PaletteFocus, PaletteSeed, StateColors};

pub use fonts::{FAMILIES, FONTS};
pub use tokens::{BadgeColors, StatusHue, TagHue, WbTokens, mix_oklab};

/// The kit and the app tokens together, both built once.
#[derive(Clone, Copy)]
pub struct Theme {
    pub kit: &'static Kit,
    pub t: &'static WbTokens,
}

pub fn theme() -> Theme {
    Theme {
        kit: kit(),
        t: tokens(),
    }
}

/// The one kit. Views use it whatever `cx.system_dark()` says (D-16).
pub fn kit() -> &'static Kit {
    static KIT: OnceLock<Kit> = OnceLock::new();
    KIT.get_or_init(build_kit)
}

pub fn tokens() -> &'static WbTokens {
    static TOKENS: OnceLock<WbTokens> = OnceLock::new();
    TOKENS.get_or_init(tokens::build)
}

/// `from_palette_focus` with the yellow focus ring, then the fields where derivation would drift
/// from the brand pinned to it. Hover and press stay as `from_palette` derives them.
fn build_kit() -> Kit {
    use brand::*;
    let seed = PaletteSeed {
        bg: PAGE,
        fg: NEUTRAL_200,
        accent: PRIMARY_300,
    };
    let mut k = Kit::from_palette_focus(seed, PaletteFocus::Accent);
    let c = &mut k.c;
    (c.page, c.bg_base, c.bg_deep) = (PAGE, PAGE, NEUTRAL_950);
    (c.layer_01, c.layer_02, c.layer_03, c.layer_04) =
        (NEUTRAL_900, NEUTRAL_800, NEUTRAL_750, NEUTRAL_725);
    (c.text_base, c.text_muted, c.text_faint) = (NEUTRAL_200, NEUTRAL_400, NEUTRAL_600);
    (c.icon_base, c.icon_muted, c.icon_faint) = (NEUTRAL_200, NEUTRAL_400, NEUTRAL_600);
    // Headings and field text: rune-kit reads `text_strong` for them.
    c.text_strong = WHITE;
    // `text_contrast` is the ink on `bg_contrast` and on accent badges, so it stays dark.
    (c.text_contrast, c.icon_contrast) = (INK_ON_YELLOW, INK_ON_YELLOW);
    (c.border_muted, c.border_base, c.border_strong) = (NEUTRAL_725, NEUTRAL_700, NEUTRAL_600);
    // Submit buttons fill with `bg_icon_button_contrast`; the sheen and hover sit on it.
    (c.bg_accent, c.bg_icon_button_contrast) = (PRIMARY_300, PRIMARY_300);
    (c.submit_highlight, c.submit_hover) = (PRIMARY_300, PRIMARY_400);
    (c.submit_fg, c.submit_icon) = (INK_ON_YELLOW, INK_ON_YELLOW);
    (c.text_accent, c.icon_accent, c.border_focus) = (PRIMARY_300, PRIMARY_300, PRIMARY_300);
    let state = |fg, icon| StateColors {
        fg,
        icon,
        bg: mix_oklab(PAGE, fg, 0.12),
        border: mix_oklab(PAGE, fg, 0.35),
    };
    c.success = state(GREEN_500, GREEN_500);
    c.warning = state(AMBER_500, AMBER_500);
    c.danger = state(RED_400, RED_500);
    c.info = state(BLUE_400, BLUE_400);
    // Inconsolata sets small next to Inter: one point up keeps code at Inter's x-height.
    k.ty.mono = TextStyle::new(13.0, 400.0).mono().lh(18.0);
    k
}

/// ● filled.
static DOT: Icon = Icon {
    name: "wb-status-dot",
    view: 8.0,
    body: r#"<circle cx="4" cy="4" r="3.5"/>"#,
};
/// ◐ a ring with its right half filled.
static HALF: Icon = Icon {
    name: "wb-status-half",
    view: 8.0,
    body: r#"<circle cx="4" cy="4" r="3.1" stroke="currentColor" stroke-width="1.3" fill="none"/><path d="M4 0.9A3.1 3.1 0 0 1 4 7.1Z"/>"#,
};
/// ○ hollow.
static RING: Icon = Icon {
    name: "wb-status-ring",
    view: 8.0,
    body: r#"<circle cx="4" cy="4" r="3.1" stroke="currentColor" stroke-width="1.4" fill="none"/>"#,
};
/// ✕ a cross.
static CROSS: Icon = Icon {
    name: "wb-status-cross",
    view: 8.0,
    body: r#"<path d="M1.4 1.4L6.6 6.6M6.6 1.4L1.4 6.6" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>"#,
};
/// ? a question mark.
static QUESTION: Icon = Icon {
    name: "wb-status-question",
    view: 8.0,
    body: r#"<path d="M2.3 2.6C2.3 1.6 3.1 0.9 4 0.9C4.9 0.9 5.7 1.6 5.7 2.5C5.7 3.7 4 3.8 4 5.1" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" fill="none"/><circle cx="4" cy="6.9" r="0.8"/>"#,
};

/// The 8 pt status glyph. `pulsing` (transitional states) loops its opacity; Rune holds it
/// still under Reduce Motion.
pub fn status_dot(t: &WbTokens, hue: StatusHue, pulsing: bool) -> El {
    let glyph = match hue {
        StatusHue::Running => &DOT,
        StatusHue::Transition => &HALF,
        StatusHue::Stopped => &RING,
        StatusHue::Failed => &CROSS,
        StatusHue::Unknown => &QUESTION,
    };
    let dot = el()
        .role("image")
        .label(hue.key())
        .size(8.0, 8.0)
        .child(icon(glyph, 8.0).color(t.status(hue)).a11y_hidden());
    if pulsing {
        dot.looping(LoopSpec::opacity(1.4, 0.0, 0.5, 1.0))
    } else {
        dot
    }
}

/// An environment-tag badge (rune-kit's `Badge` has no custom colours): the label on a rounded
/// tint, a 1 pt border for `prod`.
pub fn tag_badge(th: &Theme, hue: TagHue, label: &str) -> El {
    let BadgeColors { fg, bg, border } = th.t.env(hue);
    let font = TextStyle {
        line_height: 12.0,
        ..th.kit.ty.small_medium
    };
    let e = row()
        .label(label)
        .center()
        .h(18.0)
        .px(6.0)
        .radius(4.0)
        .fill(bg)
        .child(text(label).font(font).color(fg).a11y_hidden());
    match border {
        Some(b) => e.border(1.0, b),
        None => e,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Color, Env, Runtime};

    fn contrast(a: Color, b: Color) -> f32 {
        let (a, b) = (a.luminance(), b.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn text_status_and_badges_meet_their_contrast_floors() {
        let (k, t) = (kit(), tokens());
        let bg = k.c.bg_base;
        assert!(contrast(k.c.text_base, bg) >= 7.0);
        assert!(contrast(k.c.text_muted, bg) >= 4.5);
        for hue in StatusHue::ALL {
            let r = contrast(t.status(hue), bg);
            if hue != StatusHue::Unknown {
                assert!(r >= 3.0, "{} is {r:.2}:1", hue.key());
            }
        }
        for hue in TagHue::ALL {
            let b = t.env(hue);
            let r = contrast(b.fg, b.bg);
            assert!(r >= 4.5, "{} badge is {r:.2}:1", hue.key());
        }
        assert!(contrast(k.c.submit_fg, k.c.bg_accent) >= 7.0);
    }

    #[test]
    fn the_kit_is_pinned_to_the_brand() {
        let c = &kit().c;
        let hex = |c: Color| c.hex();
        assert_eq!(hex(c.page), "#131312ff");
        assert_eq!(hex(c.bg_deep), "#0a0a0aff");
        assert_eq!(
            [c.layer_01, c.layer_02, c.layer_03, c.layer_04].map(hex),
            ["#151515ff", "#1d1d1dff", "#1f1f1cff", "#282828ff"]
        );
        assert_eq!(hex(c.border_focus), "#faff69ff");
        assert_eq!(hex(c.bg_icon_button_contrast), "#faff69ff");
        assert_eq!(hex(c.submit_fg), "#161517ff");
        assert_eq!(hex(c.danger.fg), "#ff6568ff");
    }

    #[test]
    fn status_and_env_never_share_the_accent() {
        let (k, t) = (kit(), tokens());
        let accent = k.c.bg_accent.hex();
        assert!(t.status.iter().all(|c| c.hex() != accent));
        assert!(t.env.iter().all(|b| b.fg.hex() != accent));
        // A prod badge and a failed dot never look alike: different shape, and the badge
        // carries the lighter red.
        assert_ne!(
            t.env(TagHue::Prod).fg.hex(),
            t.status(StatusHue::Failed).hex()
        );
    }

    #[test]
    fn a_light_system_appearance_still_gets_the_dark_page() {
        let env = Env {
            system_dark: false,
            scale: 2.0,
        };
        let state = crate::state::AppState::default();
        let mut rt = Runtime::new(state, crate::view::view, (1280.0, 800.0), env);
        rt.frame(0.0);
        let app = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("app"))
            .unwrap_or_else(|| panic!("no app element"));
        assert_eq!(app.fill.hex(), "#131312ff");
    }
}
