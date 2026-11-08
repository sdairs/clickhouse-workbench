//! Node cards (WB-035 "Node cards"): 160–260 pt wide by name, 56 pt tall; a kind glyph and tint,
//! the name (middle-truncated), a second line (engine or summary), a size chip and a state badge.
//! `Missing` cards are dashed and faint; cards outside the lit set drop to 35% opacity, and
//! out-of-filter context cards are faint. Press selects; a double press opens the object.

use rune::{Color, El, col, el, row, text};
use wb_lineage::{Node, NodeKind, NodeState};

use super::{LineageTab, Shown};
use crate::shell::TabId;
use crate::state::AppState;
use crate::theme::{Theme, brand};

/// Transforms' tint: the palette's purple (the `staging` badge hue).
const PURPLE_400: Color = brand::srgb(0xC27AFF);

pub const HEIGHT: f32 = 56.0;
pub const MIN_W: f32 = 160.0;
pub const MAX_W: f32 = 260.0;
/// Opacity of a card outside the lit set.
pub const DIM: f32 = 0.35;
/// Opacity of an out-of-filter context card.
pub const CONTEXT: f32 = 0.55;

/// Fixed horizontal chrome: tint bar, glyph, gaps and padding.
const CHROME_W: f32 = 72.0;
/// Approximate advance of the name font (`small_medium`) and the `text_xsmall` lines.
const NAME_CH: f32 = 7.5;
const SMALL_CH: f32 = 6.0;
/// A chip's padding plus its gap from the text before it.
const CHIP_PAD: f32 = 16.0;
/// The widest metrics text a refreshable MV's card takes: its last run, the next run appended to
/// its schedule, and a short cadence line as a whole.
const RMV_LAST: &str = "last 999 ms";
const RMV_NEXT: &str = " · next 00:00";
const RMV_CADENCE: &str = "every 12 h · next 00:00";

/// A card's size, for the layout: wide enough for the name plus its size chip, and the
/// second line plus its state badge, clamped to 160–260.
pub fn size(n: &Node) -> [f32; 2] {
    let chars = |s: &str| s.chars().count() as f32;
    let chip = n
        .stats
        .bytes
        .filter(|b| *b > 0)
        .map_or(0.0, |b| chars(&bytes(b)) * SMALL_CH + 6.0);
    let badge = badge(n).map_or(0.0, |(l, _)| chars(l) * SMALL_CH + CHIP_PAD);
    let name = chars(&n.name) * NAME_CH + chip;
    let sub = chars(&subtitle(n)) * SMALL_CH + badge;
    // A refreshable MV under metrics shows its last run beside the name (with the badge) and its
    // whole cadence on the second line (`every 1 h · next 10:00`), so its card is sized for both
    // whether or not metrics are on, and the layout stays put when they turn on (FU-10).
    let w = if n.kind == NodeKind::RefreshableView {
        let name = name + chars(RMV_LAST) * SMALL_CH + 6.0 + badge;
        let cadence = (chars(&subtitle(n)) + chars(RMV_NEXT)).max(chars(RMV_CADENCE)) * SMALL_CH;
        name.max(cadence)
    } else {
        name.max(sub)
    };
    [(w + CHROME_W).clamp(MIN_W, MAX_W), HEIGHT]
}

/// A node id as an element-key part: `/` (Rune's path separator) and `%` percent-encoded.
pub fn key_part(id: &str) -> String {
    id.replace('%', "%25").replace('/', "%2F")
}

pub fn key(id: &str) -> String {
    format!("lineage/node/{}", key_part(id))
}

pub fn glyph(kind: NodeKind) -> &'static str {
    match kind {
        NodeKind::Table => "▦",
        NodeKind::NullTable => "∅",
        NodeKind::MaterializedView => "⚡",
        NodeKind::RefreshableView => "⟳",
        NodeKind::View => "◇",
        NodeKind::Dictionary => "◆",
        NodeKind::Distributed => "⇉",
        NodeKind::Buffer => "≋",
        NodeKind::Merge => "⊕",
        NodeKind::StreamSource | NodeKind::QueueSource | NodeKind::ClickPipe => "⇢",
        NodeKind::ExternalTable | NodeKind::ExternalDatabase => "⇄",
        NodeKind::Endpoint => "◎",
        NodeKind::TableFunction => "ƒ",
        NodeKind::Missing => "?",
    }
}

/// The kind's tint (never yellow, which is the primary action's, FU-05): sources and ClickPipes blue, transforms purple, serving green, tables neutral.
pub fn tint(th: &Theme, kind: NodeKind) -> Color {
    match kind {
        NodeKind::StreamSource
        | NodeKind::QueueSource
        | NodeKind::ExternalTable
        | NodeKind::ExternalDatabase
        | NodeKind::Endpoint
        | NodeKind::TableFunction
        | NodeKind::ClickPipe => brand::BLUE_400,
        NodeKind::MaterializedView | NodeKind::RefreshableView | NodeKind::View => PURPLE_400,
        NodeKind::Dictionary | NodeKind::Distributed | NodeKind::Merge => brand::GREEN_500,
        NodeKind::Missing => th.kit.c.text_faint,
        NodeKind::Table | NodeKind::NullTable | NodeKind::Buffer => th.kit.c.text_muted,
    }
}

/// "every 1 hour" from `EVERY 1 HOUR`.
fn schedule(s: &str) -> String {
    s.to_lowercase()
}

/// The card's second line.
pub fn subtitle(n: &Node) -> String {
    let d = |k: &str| n.detail.get(k).cloned();
    let engine = n.engine.clone().unwrap_or_default();
    match n.kind {
        NodeKind::MaterializedView => "MV".into(),
        NodeKind::RefreshableView => {
            d("schedule").map_or_else(|| "refreshable MV".into(), |s| schedule(&s))
        }
        NodeKind::View => "view".into(),
        NodeKind::Distributed => match d("cluster") {
            Some(c) => format!("Distributed · {c}"),
            None => "Distributed".into(),
        },
        NodeKind::Dictionary => match d("layout").filter(|l| !l.is_empty()) {
            Some(l) => format!("dictionary · {}", l.to_lowercase()),
            None => "dictionary".into(),
        },
        // A paused pipe's badge says "paused": don't also print its raw state (FU-05).
        NodeKind::ClickPipe => match (
            d("source"),
            d("pipe_state").filter(|_| n.state != NodeState::Paused),
        ) {
            (Some(src), Some(st)) => {
                format!("ClickPipe · {src} · {}", wb_lineage::pipe_state_word(&st))
            }
            (Some(src), None) => format!("ClickPipe · {src}"),
            _ => "ClickPipe".into(),
        },
        NodeKind::Endpoint | NodeKind::TableFunction => n.label.clone(),
        NodeKind::Missing => "not found".into(),
        NodeKind::ExternalDatabase => format!("database · {engine}"),
        _ if !engine.is_empty() => engine,
        _ => format!("{:?}", n.kind),
    }
}

/// `12.3 MiB`.
pub fn bytes(b: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = b as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{b} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

/// A paused node's word: a ClickPipe's from the shared pipe vocabulary, else "paused".
pub fn paused_word(n: &Node) -> String {
    n.detail
        .get("pipe_state")
        .map_or_else(|| "paused".to_owned(), |st| wb_lineage::pipe_state_word(st))
}

/// The state badge: refresh failed, dictionary failed, missing, paused or stopped.
pub fn badge(n: &Node) -> Option<(&'static str, bool)> {
    match (&n.state, n.kind) {
        (_, NodeKind::Missing) => Some(("missing", true)),
        (NodeState::Failed { .. }, NodeKind::RefreshableView) => Some(("refresh failed", true)),
        (NodeState::Failed { .. }, NodeKind::Dictionary) => Some(("dictionary failed", true)),
        (NodeState::Failed { .. }, _) => Some(("failed", true)),
        // A stopped ClickPipe says "stopped", as the map does (FU-19).
        (NodeState::Paused, NodeKind::ClickPipe) if paused_word(n) == "stopped" => {
            Some(("stopped", false))
        }
        (NodeState::Paused, _) => Some(("paused", false)),
        _ if n.flags.missing_target => Some(("target missing", true)),
        _ => None,
    }
}

pub fn card(
    s: &AppState,
    id: TabId,
    tab: &LineageTab,
    sh: &Shown,
    n: &Node,
    r: [f32; 4],
    th: &Theme,
) -> El {
    let k = th.kit;
    let selected = tab.selected.as_ref() == Some(&n.id);
    let lit = tab.lit.as_ref().is_none_or(|l| l.nodes.contains(&n.id));
    let context = sh.context.contains(&n.id);
    let missing = n.kind == NodeKind::Missing;
    let mut opacity: f32 = 1.0;
    if context {
        opacity = CONTEXT;
    }
    if missing {
        opacity = opacity.min(0.7);
    }
    if !lit {
        opacity = DIM;
    }
    let tint = tint(th, n.kind);
    let mut name_row = row().w_full().gap(6.0).center_y().child(
        text(n.name.clone())
            .font(k.ty.small_medium)
            .color(if missing {
                k.c.text_muted
            } else {
                k.c.text_strong
            })
            .truncate_middle()
            .grow(1.0)
            .shrink()
            .min_w(0.0),
    );
    name_row = name_row.children(super::metrics_view::card_name_chip(s, id, n, th));
    if let Some(b) = n.stats.bytes.filter(|b| *b > 0) {
        name_row = name_row.child(text(bytes(b)).font(k.ty.text_xsmall).color(k.c.text_faint));
    }
    let sub = super::metrics_view::card_subtitle(s, id, n).unwrap_or_else(|| subtitle(n));
    // A refreshable MV's cadence is its own line, cut at the end, and its badge moves up beside
    // the name so the cadence keeps the width (FU-10).
    let cadence = super::metrics_view::is_cadence(s, id, n);
    let sub_text = text(sub.clone())
        .font(k.ty.text_xsmall)
        .color(k.c.text_muted)
        .grow(1.0)
        .shrink()
        .min_w(0.0);
    let sub_text = if cadence {
        sub_text.truncate().help_when_truncated(sub)
    } else {
        sub_text.truncate_middle()
    };
    let mut sub_row = row().w_full().gap(6.0).center_y().child(sub_text);
    sub_row = sub_row.children(super::metrics_view::card_chip(s, id, n, th));
    if let Some((label, danger)) = badge(n) {
        let (fg, bg) = if danger {
            (k.c.danger.fg, k.c.danger.bg)
        } else {
            (k.c.text_muted, k.c.layer_03)
        };
        let b = row()
            .key(format!("{}/badge", key(n.id.as_str())))
            .h(16.0)
            .px(5.0)
            .radius(4.0)
            .center()
            .fill(bg)
            .child(text(label).font(k.ty.text_xsmall_medium).color(fg));
        if cadence {
            name_row = name_row.child(b);
        } else {
            sub_row = sub_row.child(b);
        }
    }
    let body = col()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .py(8.0)
        .pr(10.0)
        .gap(3.0)
        .center_y()
        .child(name_row)
        .child(sub_row);
    let mut card = row()
        .key(key(n.id.as_str()))
        .role("button")
        .label(format!("{} {}", subtitle(n), n.id))
        .pin(Some(r[0]), Some(r[1]), None, None)
        .size(r[2], r[3])
        .radius(k.radius.md)
        .fill(if context { k.c.layer_01 } else { k.c.layer_02 })
        .opacity(opacity)
        .gap(8.0)
        .child(el().w(3.0).h_full().fill(tint).radius(1.5).a11y_hidden())
        .child(
            text(super::cards::glyph(n.kind))
                .font(k.ty.ui_medium)
                .color(tint)
                .w(16.0)
                .a11y_hidden(),
        )
        .child(body);
    card = if selected {
        card.border(1.5, k.c.border_focus)
    } else if missing {
        card.border(1.0, k.c.text_faint).border_dash(4.0, 3.0)
    } else {
        card.border(1.0, k.c.border_base)
    };
    let nid = n.id.clone();
    let open = n.id.clone();
    card.on_press(move |s: &mut AppState| super::select(s, id, Some(nid.clone())))
        .on_double_press(move |s: &mut AppState| super::view::open_object(s, id, &open))
}
