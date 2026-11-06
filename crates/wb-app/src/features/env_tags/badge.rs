//! Env badges: a thin wrapper over WB-002's `theme::tag_badge` (fixed hues: `dev` neutral, `test`
//! blue, `staging` purple, `prod` red, custom `TagHue::Custom`). Untagged draws nothing.

use rune::{El, TextStyle, col, el, row, text};
use wb_core::EnvTag;

use crate::theme::{self, TagHue, Theme};

/// The badge hue for `tag`.
pub fn hue(tag: &EnvTag) -> TagHue {
    match tag {
        EnvTag::Dev => TagHue::Dev,
        EnvTag::Test => TagHue::Test,
        EnvTag::Staging => TagHue::Staging,
        EnvTag::Prod => TagHue::Prod,
        EnvTag::Custom(_) => TagHue::Custom,
    }
}

/// The badge for `tag`, or nothing when untagged.
pub fn env_badge(tag: Option<&EnvTag>, th: &Theme) -> Option<El> {
    tag.map(|t| theme::tag_badge(th, hue(t), t.label()))
}

/// [`env_badge`] keyed `<row key>/env`, for row builders.
pub fn row_badge(row_key: &str, tag: Option<&EnvTag>, th: &Theme) -> Option<El> {
    env_badge(tag, th).map(|b| b.key(format!("{row_key}/env")))
}

/// Dashes per edge: enough for the longest custom label; the badge clips the rest.
const DASHES_ACROSS: usize = 40;
const DASHES_DOWN: usize = 4;

/// A suggestion badge: the tag's hue on no fill, a dashed border (drawn as segments: Rune has no
/// dashed strokes at the pinned rev, D-07), and a trailing `?` ("prod?").
pub fn dashed_badge(th: &Theme, tag: &EnvTag) -> El {
    let colors = th.t.env(hue(tag));
    let ink = colors.border.unwrap_or(colors.fg);
    let font = TextStyle {
        line_height: 12.0,
        ..th.kit.ty.small_medium
    };
    let label = format!("{}?", tag.label());
    let dash_x = || el().size(3.0, 1.0).fill(ink);
    let dash_y = || el().size(1.0, 3.0).fill(ink);
    let across = || {
        row()
            .gap(2.0)
            .children((0..DASHES_ACROSS).map(|_| dash_x()))
    };
    let down = || col().gap(2.0).children((0..DASHES_DOWN).map(|_| dash_y()));
    let edges = el()
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .a11y_hidden()
        .child(across().pin(Some(1.0), Some(0.0), Some(0.0), None).h(1.0))
        .child(across().pin(Some(1.0), None, Some(0.0), Some(0.0)).h(1.0))
        .child(down().pin(Some(0.0), Some(1.0), None, Some(0.0)).w(1.0))
        .child(down().pin(None, Some(1.0), Some(0.0), Some(0.0)).w(1.0));
    row()
        .label(label.clone())
        .center()
        .h(18.0)
        .px(6.0)
        .radius(4.0)
        .clip_rounded(4.0)
        .child(text(label).font(font).color(colors.fg).a11y_hidden())
        .child(edges)
}
