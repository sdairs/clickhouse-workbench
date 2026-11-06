//! The Use popover: "Use <v> as the default", the "Update ~/.local/bin/clickhouse symlink"
//! checkbox (off adds `--no-global`) and what changing the default does to running servers. It
//! hangs from whichever Use button opened it (`UsePopover::anchor`).

use rune::{col, el, row, text};
use rune_kit::{ButtonVariant, Checkbox, Placement, popover};

use super::jobs;
use super::page::small;
use crate::feature::ViewCtx;
use crate::state::AppState;

/// The Use popover, anchored to the button that opened it.
pub fn overlay(s: &AppState, vcx: &mut ViewCtx<'_>) {
    let Some(p) = &s.versions.use_popover else {
        return;
    };
    let k = vcx.th.kit;
    let st = &s.versions;
    let installed = st.is_installed(&p.version);
    let mut body = col()
        .key("versions/use-popover")
        .role("dialog")
        .label(format!("Use {} as the default", p.version))
        .w(300.0)
        .padding(12.0)
        .gap(10.0)
        .child(
            text(format!("Use {} as the default", p.version))
                .font(k.ty.ui_medium)
                .color(k.c.text_strong)
                .a11y_hidden(),
        )
        .child(
            Checkbox::new(st.use_global)
                .label("Update ~/.local/bin/clickhouse symlink")
                .on_toggle(|s: &mut AppState| s.versions.use_global ^= true)
                .build(k)
                .key("versions/use-popover/global"),
        )
        .child(
            text(
                "Running servers keep their version. New starts without --version use the new \
                 default.",
            )
            .font(k.ty.small)
            .color(k.c.text_muted)
            .wrap(),
        );
    if !installed {
        body = body.child(
            text("Not installed yet: chctl downloads it first.")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .wrap(),
        );
    }
    let v = p.version.clone();
    body = body.child(
        row()
            .w_full()
            .gap(8.0)
            .justify_end()
            .child(
                small("Cancel", ButtonVariant::Ghost)
                    .on_press(|s: &mut AppState| s.versions.use_popover = None)
                    .build(k)
                    .key("versions/use-popover/cancel"),
            )
            .child(
                small("Set as default", ButtonVariant::Contrast)
                    .on_press(move |s: &mut AppState| {
                        jobs::use_version(s, &v);
                    })
                    .build(k)
                    .key("versions/use-popover/confirm"),
            ),
    );
    vcx.layer.push(
        el().key("versions/use-popover-scrim")
            .role("none")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .on_press(|s: &mut AppState| s.versions.use_popover = None),
    );
    vcx.layer.push(popover::anchored(
        k,
        popover::raised(k, body, k.radius.md),
        &p.anchor,
        Placement::BottomEnd,
        4.0,
    ));
}
