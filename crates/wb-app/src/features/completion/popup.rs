//! The completion popup: a `rune_kit::PopupList` under the line being typed, at the fragment's
//! start. `PopupList` anchors to an element, not a caret point, and Rune gives a view no caret
//! rect, so a zero-width `completion/caret` marker covering the caret line is placed in the
//! overlay layer at the editor field's laid-out rect plus the fragment's position (the mono text
//! before it measured with `rune::text::measure`, wrapped at the field's width). The popup sits
//! below the marker, or above it when the window has no room below: either way off the line.

use rune::{Align, Cx, El, Side, TextStyle, el, row, text};
use rune_kit::{PopupItem, PopupList};
use wb_query::complete::{Completion, ItemKind};

use crate::feature::ViewCtx;
use crate::state::AppState;
use crate::theme::{TagHue, Theme};

/// The popup's key; PopupList names its parts after it.
pub const KEY: &str = "completion/popup";
/// The caret-line marker the popup anchors to.
pub const CARET: &str = "completion/caret";
/// The editor field's key (WB-025).
const FIELD: &str = "query/editor-input";

/// The trailing row's id while the index loads (`completion/popup-option-loading`).
pub const LOADING_ID: &str = "loading";

pub const WIDTH: f32 = 420.0;
pub const MAX_HEIGHT: f32 = 280.0;

/// The badge hue of a kind: functions blue, schema objects and table functions (row sources,
/// offered after FROM) purple, the rest neutral.
fn hue(kind: ItemKind) -> TagHue {
    match kind {
        ItemKind::Function | ItemKind::Aggregate => TagHue::Test,
        ItemKind::Database | ItemKind::Table | ItemKind::Column | ItemKind::TableFunction => {
            TagHue::Staging
        }
        _ => TagHue::Dev,
    }
}

/// The badge word: wb-query's, except that a table function reads `tf`, not a scalar `fn`
/// (`eval`, `file`, `s3` after FROM are table functions).
pub fn badge_word(kind: ItemKind) -> &'static str {
    match kind {
        ItemKind::TableFunction => "tf",
        k => k.badge(),
    }
}

/// The kind badge (`fn`, `tf`, `agg`, `tbl`, `mv`, `col`, …): `kind`'s hue, `word` on it.
pub fn badge(th: &Theme, kind: ItemKind, word: &str) -> El {
    let colors = th.t.env(hue(kind));
    let font = TextStyle {
        line_height: 12.0,
        ..th.kit.ty.small_medium
    };
    row()
        .w(32.0)
        .h(16.0)
        .center()
        .radius(3.0)
        .fill(colors.bg)
        .a11y_hidden()
        .child(text(word.to_owned()).font(font).color(colors.fg))
}

/// A schema object's badge word by what it is: wb-query gives every object `ItemKind::Table`
/// and names its kind first in the detail ("materialized view · …", from its `ObjectKind`), so
/// the chip says `mv`, `view` or `dict` as the detail does (FU-16 item 13).
pub fn object_word(c: &Completion) -> &'static str {
    if c.kind != ItemKind::Table {
        return badge_word(c.kind);
    }
    let what = c.detail.split(" · ").next().unwrap_or_default();
    match what {
        "materialized view" => "mv",
        "view" => "view",
        "dictionary" => "dict",
        _ => badge_word(c.kind),
    }
}

/// One popup row.
pub fn item(th: &Theme, i: usize, c: &Completion) -> PopupItem {
    PopupItem::new(i.to_string(), &c.label)
        .description(&c.detail)
        .leading(badge(th, c.kind, object_word(c)))
}

fn line_height(style: TextStyle) -> f32 {
    if style.line_height > 0.0 {
        style.line_height
    } else {
        style.size * 1.25
    }
}

/// Where byte `at` of `text` starts in a field `width` wide set in `style`: `(x, y)` of the top
/// of its line, relative to the field, and the line height.
pub fn caret_point(text: &str, at: usize, width: f32, style: TextStyle) -> (f32, f32, f32) {
    let at = at.min(text.len());
    let lh = line_height(style);
    let width = width.max(lh);
    let line_start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let mut y = 0.0;
    if line_start > 0 {
        y = rune::text::measure(&text[..line_start - 1], &[], style, Some(width)).1;
    }
    let prefix = &text[line_start..at];
    if prefix.is_empty() {
        return (0.0, y, lh);
    }
    let (_, h) = rune::text::measure(prefix, &[], style, Some(width));
    let rows = (h / lh).round().max(1.0);
    y += (rows - 1.0) * lh;
    let (w, _) = rune::text::measure(prefix, &[], style, None);
    let x = if rows > 1.0 { w % width } else { w };
    (x.min(width), y, lh)
}

/// The popup, when open on the active query tab (Feature::overlays).
pub fn overlay(s: &AppState, cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    let st = &s.completion;
    let Some(tab) = st.tab.filter(|_| st.open) else {
        return;
    };
    if crate::features::query::active(s) != Some(tab) {
        return;
    }
    let Some(t) = s.query.tabs.get(&tab) else {
        return;
    };
    // Before the field has a rect (the first frame), there is nowhere to open yet.
    let Some(field) = cx.window_layout(FIELD) else {
        return;
    };
    let th = *vcx.th;
    let k = th.kit;
    let (x, y, lh) = caret_point(&t.edit.text, st.anchor, field[2], k.ty.mono);
    vcx.layer.push(
        el().key(CARET)
            .absolute(field[0] + x, field[1] + y)
            .size(1.0, lh)
            .a11y_hidden(),
    );
    let loading = super::loading(s);
    let mut items: Vec<PopupItem> = st
        .items
        .iter()
        .enumerate()
        .map(|(i, c)| item(&th, i, c))
        .collect();
    // Keywords and the catalog complete while the target's functions load: say so under them,
    // with the spinner every loading state shows (alone when nothing is in yet).
    if loading {
        let spinner = rune_kit::Spinner::new()
            .size(12.0)
            .color(th.t.status(crate::theme::StatusHue::Transition))
            .build(k);
        items.push(
            PopupItem::new(LOADING_ID, "Loading…")
                .leading(spinner)
                .disabled(true),
        );
    }
    let empty = if loading {
        "Loading completions…"
    } else {
        "No completions"
    };
    PopupList::new(KEY, CARET)
        .anchored(CARET, Side::Bottom, Align::Start, 2.0)
        .items(items)
        .active(st.active)
        .width(WIDTH)
        .max_height(MAX_HEIGHT)
        .empty_message(empty)
        .label("Completions")
        .on_active(|s: &mut AppState, i| s.completion.active = Some(i))
        .on_choose(move |s: &mut AppState, id: &str, _tx| {
            if let Ok(i) = id.parse() {
                super::accept(s, tab, i);
            }
        })
        .build(k, vcx.layer);
}
