//! The one modal dialog frame (FU-12 9): every dialog builds a `rune_kit::Dialog` and mounts it
//! with [`Modal::mount`] (`use crate::widgets::modal::Modal as _;`, then `.mount(k, vcx.layer)`
//! where `.build(k, vcx.layer)` was), so all of them
//!
//! - dim the window behind them with [`scrim`] (the kit's 30 % black scrim barely shows on the
//!   brand's near-black page), and block it: the panel is Rune's modal (focus trapped, the
//!   background inert), and the scrim takes the presses;
//! - hang from a fixed top edge ([`TOP`]) instead of being centred, so a field error that grows
//!   the panel moves only its bottom edge;
//! - when they can grow past the window, put their fields in [`scroll_body`] and their buttons
//!   after it, so the footer stays pinned inside the window (FU-18 3).
//!
//! The scrim is rune-kit's `<key>-scrim`, a full-window layer over the sidebar, toolbar, tabs,
//! inspector and dock alike (FU-18 3's runtime test checks its rect against the window's).

use rune::{Color, Cx, El, ScrollSpec, col, el, row, text};
use rune_kit::{ControlSize, Dialog, IconButton, IconButtonVariant, Kit};

/// The scrim behind every dialog.
pub fn scrim() -> Color {
    Color::BLACK.alpha(0.6)
}
/// The panel's top edge: near the window top, so the tallest dialog (Cloud Postgres create with an
/// error) still fits an 800 pt window.
pub const TOP: f32 = 32.0;

/// What a dialog's own chrome takes from the window's height besides its body: [`TOP`], the
/// bottom margin, the header (title row) and a one-row button footer.
const CHROME_H: f32 = TOP + 16.0 + 52.0 + 48.0;

/// `body` in a vertical scroll bounded by the window's height less the dialog's chrome: a long
/// form scrolls while the footer added after it stays in the window.
pub fn scroll_body<S>(cx: &Cx<S>, key: String, body: El) -> El {
    let window_h = cx.layout("app").map_or(800.0, |r| r[3]);
    col()
        .key(key)
        .w_full()
        .max_h((window_h - CHROME_H).max(160.0))
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_edge_fade(24.0)
        .child(body)
}

/// Mounts `d` into `layer` with the shared scrim and placement. A closed dialog mounts nothing.
pub fn build(d: Dialog, k: &Kit, layer: &mut Vec<El>) {
    let mut mine = Vec::new();
    d.build(k, &mut mine);
    // rune-kit pushes the scrim, then the full-window layer that holds the panel.
    let n = mine.len();
    for (i, e) in mine.into_iter().enumerate() {
        layer.push(match (n, i) {
            (2, 0) => e.fill(scrim()),
            (2, 1) => e.items_start().pt(TOP),
            _ => e,
        });
    }
}

/// A dialog that can't be dismissed while it works (a create in flight, FU-18 9): the same panel
/// as rune-kit's `Dialog` with `fit()` and no click-outside, but its ✕ disabled and Escape doing
/// nothing. rune-kit's `Dialog` has no disabled close at the pinned rev, so this mirrors its
/// build (key `<key>-dialog`, header, `body` children) and mounts it like [`build`].
pub fn mount_locked(
    key: &str,
    title: &str,
    width: f32,
    children: Vec<El>,
    k: &Kit,
    layer: &mut Vec<El>,
) {
    let dismiss = IconButton::new(k.glyph.close)
        .variant(IconButtonVariant::Ghost)
        .control_size(ControlSize::Regular)
        .label("Close")
        .help("Wait for it to finish")
        .disabled(true)
        .build(k)
        .key("close")
        .size(20.0, 20.0)
        .mt(-2.0)
        .mr(-2.0);
    let heading = col().grow(1.0).gap(4.0).child(
        text(title.to_owned())
            .font(k.ty.ui_medium.lh(16.0))
            .color(k.c.text_base),
    );
    let mut panel = col()
        .key(format!("{key}-dialog"))
        .role("dialog")
        .label(title.to_owned())
        .w_full()
        .max_w(width)
        .radius(6.0)
        .fill(k.c.layer_01)
        .child(
            row()
                .key("header")
                .w_full()
                .padding(16.0)
                .items_start()
                .child(heading)
                .child(dismiss),
        )
        .child(col().key("body").w_full().children(children))
        .token_motion(k.motion.overlay);
    for sh in k.shadow_layers(&k.elevation.overlay) {
        panel = panel.box_shadow(sh);
    }
    let panel = panel.modal(false, |_: &mut crate::state::AppState| {});
    layer.push(
        el().key(format!("{key}-scrim"))
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(scrim())
            .token_motion(k.motion.overlay)
            .a11y_hidden(),
    );
    layer.push(
        el().key(format!("{key}-layer"))
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .padding(16.0)
            .center()
            .items_start()
            .pt(TOP)
            .child(panel),
    );
}

/// `Dialog::mount`: [`build`] as a method, so a dialog's builder chain ends the same way.
pub trait Modal {
    fn mount(self, k: &Kit, layer: &mut Vec<El>);
}

impl Modal for Dialog {
    fn mount(self, k: &Kit, layer: &mut Vec<El>) {
        build(self, k, layer);
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use rune::{Env, Runtime};

    use crate::state::AppState;

    const W: f32 = 1280.0;
    const H: f32 = 800.0;

    fn scene(name: &str) -> Runtime<AppState> {
        let (_, apply) = crate::scenes::SCENES
            .iter()
            .find(|(n, _)| *n == name)
            .unwrap_or_else(|| panic!("no scene {name}"));
        let mut s = AppState::default();
        apply(&mut s);
        let env = Env {
            system_dark: true,
            scale: 1.0,
        };
        let mut rt = Runtime::new(s, crate::view::view, (W, H), env);
        rt.on_key = Some(crate::shell::on_key);
        rt.poll = Some(crate::shell::poll);
        for _ in 0..60 {
            rt.frame(1.0 / 60.0);
        }
        rt
    }

    /// FU-18 3: every modal's scrim is the whole window (sidebar and inspector dimmed too), and
    /// the dialog, its footer included, lies inside the window, the longest one too.
    #[test]
    fn the_scrim_is_the_window_and_the_dialog_fits_it() {
        for name in [
            "cloud-create-password",
            "cloud-pg-password",
            "cloud-reset-password",
            "cloud-delete-confirm",
            "cloud-pg-delete",
            "cloud-pg-create-error",
        ] {
            let rt = scene(name);
            let els = rt.elements();
            let scrims: Vec<_> = els
                .iter()
                .filter(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.ends_with("-scrim")))
                .collect();
            assert_eq!(scrims.len(), 1, "{name}: one scrim");
            let r = scrims[0].rect;
            assert!(
                r[0].abs() < 0.5
                    && r[1].abs() < 0.5
                    && (r[2] - W).abs() < 0.5
                    && (r[3] - H).abs() < 0.5,
                "{name}: scrim {r:?} is not the window"
            );
            let dialog = els
                .iter()
                .find(|e| !e.exiting && e.role == "dialog")
                .unwrap_or_else(|| panic!("{name}: no dialog"));
            let d = dialog.rect;
            assert!(
                d[1] >= 0.0 && d[1] + d[3] <= H + 0.5,
                "{name}: dialog {d:?} leaves the window"
            );
            // The last button of the dialog (its footer) is inside the window.
            let prefix = format!("{}/", dialog.path);
            let last = els
                .iter()
                .filter(|e| e.path.starts_with(&prefix) && e.role == "button")
                .map(|e| e.rect[1] + e.rect[3])
                .fold(0.0_f32, f32::max);
            assert!(last > 0.0 && last <= H, "{name}: footer ends at {last}");
        }
    }
}
