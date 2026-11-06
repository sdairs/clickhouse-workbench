//! The app's own tokens on top of the kit: status dots, environment-tag badges, the prod editor
//! frame and the accent glow (WB-002 "App tokens", 02-ux "Status vocabulary").
//!
//! Status is told apart from env by shape as well as hue: status is an 8 pt dot, ring or glyph;
//! env is a text badge. Yellow is never a status.

use rune::Color;

use super::brand;

/// Tailwind purple-400 for `staging` badges: not a clickhouse.com colour (proposed in WB-002).
pub const PURPLE_400: Color = brand::srgb(0xC27AFF);

/// A target's status as one of five dots (02-ux "Status vocabulary").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusHue {
    /// ● running.
    Running,
    /// ◐ idle / starting / stopping / awaking / provisioning (pulses).
    Transition,
    /// ○ stopped (hollow).
    Stopped,
    /// ✕ failed / unreachable / degraded.
    Failed,
    /// ? unknown (not yet refreshed, auth needed).
    Unknown,
}

impl StatusHue {
    pub const ALL: [StatusHue; 5] = [
        StatusHue::Running,
        StatusHue::Transition,
        StatusHue::Stopped,
        StatusHue::Failed,
        StatusHue::Unknown,
    ];

    /// Index into [`WbTokens::status`].
    pub const fn index(self) -> usize {
        self as usize
    }

    /// The element-key part and accessible name: `running`, `transition`, ….
    pub const fn key(self) -> &'static str {
        match self {
            StatusHue::Running => "running",
            StatusHue::Transition => "transition",
            StatusHue::Stopped => "stopped",
            StatusHue::Failed => "failed",
            StatusHue::Unknown => "unknown",
        }
    }
}

/// An environment tag's badge hue (02-ux: `dev` neutral, `test` blue, `staging` purple,
/// `prod` red, user tags neutral).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TagHue {
    Dev,
    Test,
    Staging,
    Prod,
    Custom,
}

impl TagHue {
    pub const ALL: [TagHue; 5] = [
        TagHue::Dev,
        TagHue::Test,
        TagHue::Staging,
        TagHue::Prod,
        TagHue::Custom,
    ];

    /// Index into [`WbTokens::env`].
    pub const fn index(self) -> usize {
        self as usize
    }

    /// The element-key part: `dev`, `test`, `staging`, `prod`, `custom`.
    pub const fn key(self) -> &'static str {
        match self {
            TagHue::Dev => "dev",
            TagHue::Test => "test",
            TagHue::Staging => "staging",
            TagHue::Prod => "prod",
            TagHue::Custom => "custom",
        }
    }
}

/// A badge's ink, fill and optional 1 pt border.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BadgeColors {
    pub fg: Color,
    pub bg: Color,
    pub border: Option<Color>,
}

/// The app's tokens. Index `status` by [`StatusHue::index`] and `env` by [`TagHue::index`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WbTokens {
    pub status: [Color; 5],
    pub env: [BadgeColors; 5],
    /// The 2 pt top edge of a prod query editor.
    pub prod_frame: Color,
    /// Yellow at 20 %: the focused graph node, the active tab underline.
    pub accent_glow: Color,
}

impl WbTokens {
    pub fn status(&self, hue: StatusHue) -> Color {
        self.status[hue.index()]
    }

    pub fn env(&self, hue: TagHue) -> BadgeColors {
        self.env[hue.index()]
    }
}

/// `t` of the way from `base` toward `hue` in OKLab, opaque.
pub fn mix_oklab(base: Color, hue: Color, t: f32) -> Color {
    let (a, b) = (base.to_oklab(), hue.to_oklab());
    Color::from_oklab(std::array::from_fn(|i| {
        if i == 3 {
            1.0
        } else {
            a[i] + (b[i] - a[i]) * t
        }
    }))
}

/// A badge foreground's tint: `fg` mixed over the page colour in OKLab.
fn tint(fg: Color, t: f32) -> Color {
    mix_oklab(brand::PAGE, fg, t)
}

pub(super) fn build() -> WbTokens {
    let badge = |fg: Color, bg: Color| BadgeColors {
        fg,
        bg,
        border: None,
    };
    WbTokens {
        status: [
            brand::GREEN_500,
            brand::AMBER_500,
            brand::NEUTRAL_400,
            brand::RED_500,
            brand::NEUTRAL_600,
        ],
        env: [
            badge(brand::NEUTRAL_400, brand::NEUTRAL_725),
            badge(brand::BLUE_400, tint(brand::BLUE_400, 0.16)),
            badge(PURPLE_400, tint(PURPLE_400, 0.16)),
            BadgeColors {
                border: Some(brand::RED_500),
                ..badge(brand::RED_400, tint(brand::RED_400, 0.18))
            },
            badge(brand::NEUTRAL_200, brand::NEUTRAL_725),
        ],
        prod_frame: brand::RED_500,
        // Straight alpha, as authored for the window's default sRGB blending.
        accent_glow: brand::PRIMARY_300.alpha(0.20),
    }
}
