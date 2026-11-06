//! The `theme-gallery` scene: the brand palette, every status dot and env badge, the buttons,
//! a focused field, mono text, a selected row and the prod frame, so each later screen can be
//! checked against them. Rows are keyed `theme/brand`, `theme/status/<hue>`, `theme/env/<hue>`,
//! `theme/buttons`, `theme/mono`, `theme/selection` and `theme/prod-frame`.
//!
//! The theme has no state (WB-002), so the scene sets a process-wide flag the root view reads;
//! `--snap-all` runs each scene in its own process.

use std::sync::atomic::{AtomicBool, Ordering};

use rune::{El, TextEdit, TextStyle, col, el, row, text};
use rune_kit::{Button, ButtonVariant, State, TextInput};

use crate::state::AppState;
use crate::theme::{self, StatusHue, TagHue, Theme, brand};

static SHOWN: AtomicBool = AtomicBool::new(false);

/// The scene: show the gallery instead of the app.
pub fn scene(_: &mut AppState) {
    SHOWN.store(true, Ordering::Relaxed);
}

/// Whether the `theme-gallery` scene is on.
pub fn shown() -> bool {
    SHOWN.load(Ordering::Relaxed)
}

const VARIANTS: [(ButtonVariant, &str); 10] = [
    (ButtonVariant::Submit, "Submit"),
    (ButtonVariant::Neutral, "Neutral"),
    (ButtonVariant::Contrast, "Contrast"),
    (ButtonVariant::Outline, "Outline"),
    (ButtonVariant::Danger, "Danger"),
    (ButtonVariant::Warning, "Warning"),
    (ButtonVariant::Ghost, "Ghost"),
    (ButtonVariant::GhostMuted, "Ghost muted"),
    (ButtonVariant::GhostFaint, "Ghost faint"),
    (ButtonVariant::Loading, "Loading"),
];

fn status_label(hue: StatusHue) -> &'static str {
    match hue {
        StatusHue::Running => "running",
        StatusHue::Transition => "idle · starting · stopping",
        StatusHue::Stopped => "stopped",
        StatusHue::Failed => "failed · unreachable",
        StatusHue::Unknown => "unknown",
    }
}

/// One labelled gallery row: a muted caption column, then the content.
fn section(th: &Theme, key: &str, caption: &str, content: El) -> El {
    let k = th.kit;
    row()
        .key(key)
        .w_full()
        .gap(16.0)
        .items_start()
        .child(
            text(caption)
                .font(k.ty.small_medium)
                .color(k.c.text_muted)
                .w(120.0)
                .pt(2.0),
        )
        .child(content.grow(1.0))
}

/// A labelled row whose items are its direct children, so they are found as `<key>/<item>`.
fn section_items<const N: usize>(
    th: &Theme,
    key: &str,
    caption: &str,
    gap: f32,
    items: [El; N],
) -> El {
    let k = th.kit;
    let caption = text(caption)
        .font(k.ty.small_medium)
        .color(k.c.text_muted)
        .w(120.0 - gap + 16.0);
    row()
        .key(key)
        .w_full()
        .gap(gap)
        .center_y()
        .child(caption)
        .children(items)
}

fn swatch(th: &Theme, name: &str, hex: &str, color: rune::Color) -> El {
    let k = th.kit;
    col()
        .w(88.0)
        .gap(4.0)
        .child(
            el().w(88.0)
                .h(28.0)
                .radius(6.0)
                .fill(color)
                .border(1.0, k.c.border_muted),
        )
        .child(text(name).font(k.ty.small).color(k.c.text_base))
        .child(text(hex).font(k.ty.mono).color(k.c.text_muted))
}

fn brand_row(th: &Theme) -> El {
    let swatches = brand::ALL
        .iter()
        .map(|&(name, hex, color)| swatch(th, name, hex, color));
    row().flex_wrap().gap(8.0).children(swatches)
}

fn status_row(th: &Theme) -> El {
    let items = status_items(th);
    section_items(th, "status", "Status", 24.0, items)
}

fn status_items(th: &Theme) -> [El; 5] {
    let k = th.kit;
    // Held still here so each hue reads at full strength; the selection list shows the pulse.
    StatusHue::ALL.map(|hue| {
        row()
            .key(hue.key())
            .gap(6.0)
            .center_y()
            .child(theme::status_dot(th.t, hue, false))
            .child(text(status_label(hue)).font(k.ty.ui).color(k.c.text_base))
    })
}

fn env_row(th: &Theme) -> El {
    let items = env_items(th);
    section_items(th, "env", "Environment", 12.0, items)
}

fn env_items(th: &Theme) -> [El; 5] {
    TagHue::ALL.map(|hue| {
        let label = if hue == TagHue::Custom {
            "analytics"
        } else {
            hue.key()
        };
        row().key(hue.key()).child(theme::tag_badge(th, hue, label))
    })
}

fn buttons_row(th: &Theme) -> El {
    let k = th.kit;
    let buttons = VARIANTS.map(|(v, label)| Button::new(label).variant(v).build(k));
    row().flex_wrap().gap(8.0).children(buttons)
}

fn input_row(th: &Theme) -> El {
    let k = th.kit;
    let focused = TextInput::new(&TextEdit::new("analytics.events"))
        .label("Focused field")
        .state(State::Focus)
        .build(k);
    let rest = TextInput::new(&TextEdit::new(""))
        .placeholder("Search actions, targets, tables…")
        .build(k);
    row().gap(16.0).center_y().child(focused).child(rest)
}

fn mono_block(th: &Theme) -> El {
    let k = th.kit;
    let line = |s: &str, c| text(s).font(k.ty.mono).color(c);
    // The table's lines sit flush (no gap), so its rules join from row to row.
    let table = [
        "┌─────────────────────┬─────────┐",
        "│ h                   │ count() │",
        "├─────────────────────┼─────────┤",
        "│ 2026-11-06 00:00:00 │   51204 │",
        "└─────────────────────┴─────────┘",
    ]
    .into_iter()
    .fold(col(), |c, l| c.child(line(l, k.c.text_base)));
    col()
        .gap(2.0)
        .padding(12.0)
        .radius(6.0)
        .fill(k.c.bg_deep)
        .border(1.0, k.c.border_muted)
        .child(line(
            "SELECT toStartOfHour(ts) AS h, count() FROM events GROUP BY h",
            k.c.text_base,
        ))
        .child(line(
            "$ clickhousectl local clickhouse list --json",
            k.c.text_muted,
        ))
        .child(line("0123456789  -> != <=  ░▒▓█ ╞═╡ ╰─", k.c.text_base))
        .child(table.mt(4.0))
}

/// Sidebar-like rows: one selected (the yellow-tinted active row), with status and env.
fn selection_block(th: &Theme) -> El {
    let k = th.kit;
    let item = |name: &str, hue: StatusHue, tag: Option<TagHue>, selected: bool| {
        let mut r = row()
            .w(300.0)
            .h(28.0)
            .px(10.0)
            .gap(8.0)
            .center_y()
            .radius(6.0)
            .child(theme::status_dot(th.t, hue, hue == StatusHue::Transition))
            .child(
                text(name)
                    .font(k.ty.ui)
                    .color(if selected {
                        k.c.text_strong
                    } else {
                        k.c.text_base
                    })
                    .grow(1.0),
            );
        if let Some(tag) = tag {
            r = r.child(theme::tag_badge(th, tag, tag.key()));
        }
        if selected {
            r = r.fill(brand::PRIMARY_800).border(1.0, k.c.border_focus);
        }
        r
    };
    let selected_text = row()
        .gap(0.0)
        .child(text("selected ").font(k.ty.ui).color(k.c.text_base))
        .child(
            text("text highlight")
                .font(k.ty.ui)
                .color(k.c.text_base)
                .fill(k.selection()),
        );
    col()
        .gap(2.0)
        .padding(6.0)
        .radius(8.0)
        .fill(k.c.bg_deep)
        .child(item(
            "local-dev",
            StatusHue::Running,
            Some(TagHue::Dev),
            false,
        ))
        .child(item(
            "prod-eu",
            StatusHue::Running,
            Some(TagHue::Prod),
            true,
        ))
        .child(item(
            "staging",
            StatusHue::Transition,
            Some(TagHue::Staging),
            false,
        ))
        .child(item("ch-shard-b", StatusHue::Failed, None, false))
        .child(selected_text.px(10.0).py(6.0))
}

/// A prod query editor: the 2 pt red top edge and the read-only chip.
fn prod_frame(th: &Theme) -> El {
    let k = th.kit;
    let chip = row()
        .h(18.0)
        .px(6.0)
        .center()
        .radius(4.0)
        .fill(k.c.danger.bg)
        .child(
            text("read-only")
                .font(TextStyle {
                    line_height: 12.0,
                    ..k.ty.small_medium
                })
                .color(k.c.danger.fg),
        );
    let header = row()
        .gap(8.0)
        .center_y()
        .child(theme::status_dot(th.t, StatusHue::Running, false))
        .child(text("prod-eu").font(k.ty.ui_medium).color(k.c.text_strong))
        .child(theme::tag_badge(th, TagHue::Prod, "prod"))
        .child(el().grow(1.0))
        .child(chip);
    let body = col()
        .gap(2.0)
        .child(
            text("1  SELECT count() FROM events")
                .font(k.ty.mono)
                .color(k.c.text_base),
        )
        .child(
            text("2  WHERE ts > now() - INTERVAL 1 DAY")
                .font(k.ty.mono)
                .color(k.c.text_base),
        );
    col()
        .w(420.0)
        .radius(6.0)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(el().w_full().h(2.0).fill(th.t.prod_frame))
        .child(col().gap(10.0).padding(12.0).child(header).child(body))
}

/// The gallery page, keyed `theme`.
pub fn view() -> El {
    let th = theme::theme();
    let k = th.kit;
    let title = col()
        .gap(2.0)
        .child(
            text("ClickHouse Workbench theme")
                .font(TextStyle::new(20.0, 600.0))
                .color(k.c.text_strong),
        )
        .child(
            text("Dark brand palette from clickhouse.com · Inter and Inconsolata · WB-002")
                .font(k.ty.ui)
                .color(k.c.text_muted),
        );
    // A wrapping row: full-width sections stack; selection and the prod frame sit side by side.
    row()
        .key("theme")
        .flex_wrap()
        .items_start()
        .w_full()
        .h_full()
        .padding(24.0)
        .gap(14.0)
        .fill(k.c.page)
        .child(title.w_full())
        .child(section(&th, "brand", "Brand", brand_row(&th)))
        .child(status_row(&th))
        .child(env_row(&th))
        .child(section(&th, "buttons", "Buttons", buttons_row(&th)))
        .child(section(&th, "input", "Focus", input_row(&th)))
        .child(section(&th, "mono", "Mono", mono_block(&th)))
        .child(section(&th, "selection", "Selection", selection_block(&th)).w(460.0))
        .child(section(&th, "prod-frame", "Prod frame", prod_frame(&th)).w(600.0))
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    fn gallery(_: &(), _: &mut rune::Cx<()>) -> rune::El {
        super::view()
    }

    #[test]
    fn the_gallery_has_every_row() {
        let env = Env {
            system_dark: true,
            scale: 2.0,
        };
        let mut rt = Runtime::new((), gallery, (1280.0, 800.0), env);
        rt.frame(0.0);
        let mut keys: Vec<String> = ["brand", "buttons", "mono", "selection", "prod-frame"]
            .map(|k| format!("theme/{k}"))
            .into();
        keys.extend(crate::theme::StatusHue::ALL.map(|h| format!("theme/status/{}", h.key())));
        keys.extend(crate::theme::TagHue::ALL.map(|h| format!("theme/env/{}", h.key())));
        for key in keys {
            assert!(rt.find(&key).is_some(), "no {key}");
        }
    }
}
