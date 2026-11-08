//! The palette's toolbar field and its modal overlay: a 640 pt panel, top-centre over a
//! scrim, with the query field, the ranked rows and a key hint footer.

use rune::{Color, Cx, El, ScrollSpec, col, el, icon, row, text};
use rune_kit::{Keybind, KeybindVariant, Spinner, TextInput};

use super::{PaletteItem, close, edited, field_key};
use crate::action::Chord;
use crate::feature::ViewCtx;
use crate::state::AppState;
use crate::theme;

/// The panel's width, and how far below the window's top it sits.
const WIDTH: f32 = 640.0;
const TOP: f32 = 72.0;
/// The list's height at most: about nine rows.
const LIST_MAX: f32 = 440.0;
const ROW: f32 = 34.0;
const ROW_TALL: f32 = 50.0;

/// `palette/item/<provider>/<id>`, with any `/` in the id escaped.
pub fn item_key(it: &PaletteItem) -> String {
    format!("palette/item/{}/{}", it.provider, it.id.replace('/', "%2F"))
}

fn keybind(k: &rune_kit::Kit, shortcut: &str, ghost: bool) -> Option<El> {
    // A bare in-tab key ("M", from a title's "(M)": FU-19) is one keycap; anything else a chord.
    let caps = match (shortcut.chars().next(), shortcut.chars().nth(1)) {
        (Some(c), None) if c.is_ascii_alphanumeric() => vec![c.to_ascii_uppercase().to_string()],
        _ => Chord::parse(shortcut).ok()?.keycaps(),
    };
    let v = if ghost {
        KeybindVariant::Ghost
    } else {
        KeybindVariant::Neutral
    };
    Some(Keybind::new(&caps).variant(v).build(k))
}

/// The toolbar's centre: a button drawn as a search field that opens the palette.
pub fn field(s: &AppState, vcx: &mut ViewCtx<'_>) -> Option<El> {
    let k = vcx.th.kit;
    let mut r = row()
        .key("palette/field")
        .role("button")
        .label("Command palette")
        .help("Search actions, targets and tabs (⌘K)")
        .w(340.0)
        .h(28.0)
        .pl(10.0)
        .pr(6.0)
        .gap(8.0)
        .center_y()
        .radius(k.radius.md)
        .fill(k.c.bg_deep)
        .border(1.0, k.c.border_muted)
        .focusable(true)
        .child(
            icon(k.glyph.search, 14.0)
                .color(k.c.icon_faint)
                .a11y_hidden(),
        )
        .child(
            text("Search or run a command")
                .font(k.ty.ui_compact)
                .color(k.c.text_faint)
                .grow(1.0)
                .shrink()
                .truncate()
                .a11y_hidden(),
        );
    if let Some(kb) = keybind(k, "cmd+k", false) {
        r = r.child(kb);
    }
    let r = r
        .hover(k.c.hover)
        .expanded(s.palette.open)
        .on_press(|s: &mut AppState| super::open(s));
    Some(r)
}

/// The palette's overlay, built into the shell's layer while it is open.
pub fn overlay(s: &AppState, _: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    if !s.palette.open {
        return;
    }
    let th = vcx.th;
    let k = th.kit;
    let ps = &s.palette;
    let active_key = ps.active.and_then(|i| ps.results.get(i)).map(item_key);
    let input = TextInput::new(&ps.edit)
        .plain()
        .leading_icon(k.glyph.search)
        .height(44.0)
        .width(None)
        .text_style(k.ty.body)
        .label("Search actions, targets and tabs")
        .placeholder("Search actions, targets and tabs   > actions  @ targets  : tabs")
        .active_descendant(active_key)
        .on_edit(|s: &mut AppState| &mut s.palette.edit)
        .on_change(edited)
        .on_key(field_key)
        .build(k)
        .key("palette/input");

    let mut rows = Vec::with_capacity(ps.results.len());
    // The list ends on a row boundary: a tall row is never cut between its title and its
    // command line (FU-19); the rest scroll.
    let mut height: f32 = 0.0;
    let mut full = true;
    for (i, it) in ps.results.iter().enumerate() {
        let tall = it.command.is_some() || it.disabled.is_some();
        let h = if tall { ROW_TALL } else { ROW };
        if full && height + h <= LIST_MAX {
            height += h;
        } else {
            full = false;
        }
        rows.push(item_row(th, it, ps.active == Some(i), i, ps.results.len()));
    }
    let pending = ps.is_pending();
    let list = col()
        .key("palette/list")
        .role("listbox")
        .label("Results")
        .w_full()
        .h(height)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .clip_soft(0.0)
        .instant_changes()
        .child(col().w_full().px(6.0).children(rows));

    let mut body = col().w_full().py(6.0).child(list);
    if pending {
        body = body.child(
            row()
                .key("palette/pending")
                .w_full()
                .h(ROW)
                .px(16.0)
                .gap(10.0)
                .center_y()
                .live_region(rune::LiveRegion::Polite)
                .child(Spinner::new().size(14.0).build(k))
                .child(
                    text("Searching…")
                        .font(k.ty.ui_compact)
                        .color(k.c.text_muted),
                ),
        );
    } else if ps.results.is_empty() {
        let q = ps.edit.text.trim();
        let msg = if q.is_empty() {
            "Nothing to show yet".to_owned()
        } else {
            format!("No matches for “{q}”")
        };
        body = body.child(
            col()
                .key("palette/empty")
                .w_full()
                .px(16.0)
                .py(14.0)
                .gap(4.0)
                .child(text(msg).font(k.ty.ui_medium).color(k.c.text_muted))
                .child(text(narrow_hint(s)).font(k.ty.small).color(k.c.text_faint)),
        );
    }

    let hint = |keys: &[&str], what: &str| {
        row()
            .gap(4.0)
            .center_y()
            .child(Keybind::new(keys).variant(KeybindVariant::Ghost).build(k))
            .child(text(what.to_owned()).font(k.ty.small).color(k.c.text_faint))
    };
    let footer = row()
        .key("palette/footer")
        .w_full()
        .h(30.0)
        .px(14.0)
        .gap(14.0)
        .center_y()
        .fill(k.c.bg_deep)
        .child(hint(&["↑", "↓"], "move"))
        .child(hint(&["↩"], "run"))
        .child(hint(&["⌘", "↩"], "run, keep open"))
        .child(el().grow(1.0))
        .child(hint(&["esc"], "close"));

    let mut panel = col()
        .key("palette/root")
        .role("dialog")
        .label("Command palette")
        .w_full()
        .max_w(WIDTH)
        .radius(8.0)
        .clip_rounded(8.0)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_base)
        .child(row().w_full().px(8.0).child(input))
        .child(el().w_full().h(1.0).fill(k.c.border_muted))
        .child(body)
        .child(el().w_full().h(1.0).fill(k.c.border_muted))
        .child(footer)
        .token_motion(k.motion.overlay);
    for sh in k.shadow_layers(&k.elevation.overlay) {
        panel = panel.box_shadow(sh);
    }
    let panel = panel.modal(true, close);
    vcx.layer.push(
        el().key("palette/scrim")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(k.c.scrim)
            .token_motion(k.motion.overlay)
            .a11y_hidden(),
    );
    vcx.layer.push(
        col()
            .key("palette/layer")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .pt(TOP)
            .px(16.0)
            .items_center()
            .child(panel),
    );
}

/// "Narrow with > Actions · @ Targets · : Open tabs", from the registered providers.
fn narrow_hint(s: &AppState) -> String {
    let parts: Vec<String> = s
        .palette
        .providers
        .iter()
        .filter_map(|p| p.prefix.map(|c| format!("{c} {}", p.title)))
        .collect();
    format!("Narrow with {}", parts.join("  ·  "))
}

fn item_row(th: &theme::Theme, it: &PaletteItem, active: bool, i: usize, n: usize) -> El {
    let k = th.kit;
    let tall = it.command.is_some() || it.disabled.is_some();
    let lead: El = match it.status {
        Some(hue) => el()
            .w(16.0)
            .center()
            .child(theme::status_dot(th.t, hue, false))
            .a11y_hidden(),
        None => el()
            .w(16.0)
            .center()
            .child(
                text(match it.provider {
                    "actions" => ">",
                    "tabs" => ":",
                    "tables" => "#",
                    "queries" => "?",
                    _ => "@",
                })
                .font(k.ty.mono)
                .color(k.c.text_faint),
            )
            .a11y_hidden(),
    };
    let mut head = row().gap(8.0).center_y().child(
        text(it.title.clone())
            .font(k.ty.ui)
            .color(if active {
                k.c.text_strong
            } else {
                k.c.text_base
            })
            .shrink()
            .truncate(),
    );
    if let Some(sub) = &it.subtitle {
        head = head.child(
            text(sub.clone())
                .font(k.ty.small)
                .color(k.c.text_faint)
                .grow(1.0)
                .shrink()
                .truncate(),
        );
    }
    let mut lines = col().grow(1.0).shrink().min_w(0.0).gap(2.0).child(head);
    if let Some(reason) = it.disabled {
        lines = lines.child(
            text(format!("Unavailable: {reason}"))
                .key("reason")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate(),
        );
    } else if let Some(cmd) = &it.command {
        lines = lines.child(
            text(cmd.clone())
                .key("command")
                .font(k.ty.mono)
                .color(k.c.text_faint)
                .truncate(),
        );
    }
    let description = it
        .disabled
        .map(|r| format!("Unavailable: {r}"))
        .or_else(|| it.command.clone())
        .unwrap_or_default();
    let mut r = row()
        .key(item_key(it))
        .role("option")
        .label(it.title.clone())
        .description(description)
        .position_in_set(i + 1, n)
        .w_full()
        .h(if tall { ROW_TALL } else { ROW })
        .px(10.0)
        .gap(10.0)
        .center_y()
        .radius(6.0)
        .fill(if active {
            k.c.hover
        } else {
            Color::TRANSPARENT
        })
        .child(lead)
        .child(lines);
    if active {
        r = r.border(1.0, k.c.border_muted);
    }
    // ⌃` draws as the dock row's chip: rune-kit's 11 pt caps shrink the backtick to a speck.
    if it.shortcut == Some("ctrl+`") {
        r = r.child(crate::shell::ctrl_backtick_keybind(k, "keybind"));
    } else if let Some(kb) = it.shortcut.and_then(|sc| keybind(k, sc, !active)) {
        r = r.child(kb);
    }
    if it.disabled.is_some() {
        return r.dim(0.5).disabled(true).on_press(|_: &mut AppState| {});
    }
    let provider = it.provider;
    let id = it.id.clone();
    r.on_hover(move |s: &mut AppState| s.palette.active = Some(i))
        .on_press_tx(move |s: &mut AppState, tx| {
            let keep = tx.mods().cmd;
            let item = s
                .palette
                .results
                .iter()
                .find(|x| x.provider == provider && x.id == id)
                .cloned();
            if let Some(item) = item {
                super::choose(s, &item, keep, tx);
            }
        })
}
