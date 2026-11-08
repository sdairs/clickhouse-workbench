//! The preview `Dialog` (WB-040 "Save and open"): what the script does (a count badge per
//! section), its first 40 lines in mono with SQL colours, and Cancel, Copy and Save…. When the
//! left already matches the right it says so and offers nothing to save.

use rune::{Cx, El, ScrollSpec, col, rich, row, text};
use rune_kit::syntax::{SyntaxTheme, highlight};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, Dialog};

use super::Preview;
use super::types::Section;
use crate::feature::ViewCtx;
use crate::state::AppState;

/// Lines of the script the preview shows.
pub const PREVIEW_LINES: usize = 40;

/// The first `n` lines of `sql`, and whether there were more.
pub fn head(sql: &str, n: usize) -> (String, bool) {
    let mut lines = sql.lines();
    let shown: Vec<&str> = lines.by_ref().take(n).collect();
    (shown.join("\n"), lines.next().is_some())
}

fn plural(n: usize, one: &str) -> String {
    if n == 1 {
        format!("{n} {one}")
    } else {
        format!("{n} {one}s")
    }
}

/// The preview's one-line summary: what runs and what is commented.
pub fn summary(p: &Preview) -> String {
    let runs = p.migration.runnable();
    let commented = p.migration.planned.len() - runs;
    format!(
        "{} to run, {} commented out (UNSAFE, DROP, MANUAL, REVIEW), {} ignored",
        plural(runs, "statement"),
        plural(commented, "block"),
        p.migration.ignored_label()
    )
}

fn counts(p: &Preview, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let mut r = row()
        .key("migration/preview/counts")
        .w_full()
        .gap(6.0)
        .center_y()
        .flex_wrap();
    for (section, n) in p.migration.counts() {
        let variant = if section == Section::Commented {
            BadgeVariant::Subtle
        } else {
            BadgeVariant::Neutral
        };
        r = r.child(
            Badge::new(section.count_label(n))
                .variant(variant)
                .build(k)
                .key(format!("migration/preview/count/{}", section.id()))
                .help(section.title()),
        );
    }
    r
}

/// `migration/preview` into the overlay layer, while a preview is open.
pub fn overlay(s: &AppState, _cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    let Some(p) = &s.migration.preview else {
        return;
    };
    let k = vcx.th.kit;
    let nothing = p.migration.planned.is_empty();
    let title = if nothing {
        "Left already matches right".to_owned()
    } else {
        "Migration script".to_owned()
    };
    let description = if nothing {
        format!(
            "Compared {} · {} with {} · {}: there is no script to save.",
            p.left_name, p.left_db, p.right_name, p.right_db
        )
    } else {
        format!(
            "Makes {} · {} match {} · {}. Nothing runs: save it, read it, then run it yourself \
             in the query tab.",
            p.left_name, p.left_db, p.right_name, p.right_db
        )
    };
    let mut body = col()
        .key("migration/preview")
        .role("group")
        .label(title.clone())
        .w_full()
        .px(16.0)
        .pb(16.0)
        .gap(12.0);
    if nothing {
        let m = &p.migration;
        let why = if m.ignored_expected > 0 || m.ignored_db_engine {
            format!(
                "Nothing to change on {}: the only differences ({}) are expected ones.",
                p.left_name,
                m.ignored_label()
            )
        } else {
            format!("Nothing to change on {}.", p.left_name)
        };
        body = body.child(
            text(why)
                .key("migration/preview/nothing")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap(),
        );
    } else {
        let (shown, more) = head(&p.sql, PREVIEW_LINES);
        let spans = SyntaxTheme::from_kit(k).spans(&highlight(Some("sql"), &shown), 0);
        body = body
            .child(counts(p, vcx))
            .child(
                text(summary(p))
                    .key("migration/preview/summary")
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .wrap(),
            )
            .child(
                col()
                    .w_full()
                    .max_h(380.0)
                    .padding(10.0)
                    .radius(k.radius.sm)
                    .fill(k.c.layer_01)
                    .border(1.0, k.c.border_muted)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .child(
                        rich(shown, spans)
                            .key("migration/preview/text")
                            .font(k.ty.mono)
                            .color(k.c.text_base)
                            .selectable(true)
                            .selection_color(k.selection()),
                    ),
            );
        if more {
            body = body.child(
                text(format!(
                    "Showing the first {PREVIEW_LINES} of {} lines; Save or Copy has them all.",
                    p.sql.lines().count()
                ))
                .key("migration/preview/more")
                .font(k.ty.small)
                .color(k.c.text_faint),
            );
        }
    }
    body = body.child(
        row()
            .w_full()
            .gap(8.0)
            .justify_end()
            .flex_wrap()
            .child(
                Button::new("Cancel")
                    .variant(ButtonVariant::Neutral)
                    .on_press(super::cancel)
                    .build(k)
                    .key("migration/cancel"),
            )
            .child(
                Button::new("Copy")
                    .variant(ButtonVariant::Outline)
                    .disabled(nothing)
                    .on_press_tx(super::copy)
                    .build(k)
                    .key("migration/copy")
                    .help("Put the whole script on the clipboard (nothing opens)"),
            )
            .child(
                Button::new("Save…")
                    .disabled(nothing)
                    .on_press_tx(super::save)
                    .build(k)
                    .key("migration/save")
                    .help(format!(
                        "Save the script, then open it in a query tab on {} (nothing runs)",
                        p.left_name
                    )),
            ),
    );
    Dialog::new("migration-preview", title)
        .description(description)
        .width(760.0)
        .fit()
        .open(true)
        .on_close(super::cancel)
        .child(body)
        .build(k, vcx.layer);
}
