//! The `app-icon` scene (WB-050): the placeholder app icon the bundle script renders
//! (`--scene app-icon --size 512x512 --scale 2` → 1024 px, then `sips` and `iconutil`). A rounded
//! square in ClickHouse yellow with a four-bar ClickHouse-style mark in near-black, centred, no
//! text, on a transparent canvas with macOS's icon-grid margin. A designer replaces it later.
//!
//! The scene sets a process-wide flag the root view reads, like `theme-gallery`.

use std::sync::atomic::{AtomicBool, Ordering};

use rune::{El, col, el, row};

use crate::state::AppState;
use crate::theme::brand;

static SHOWN: AtomicBool = AtomicBool::new(false);

/// The share of the canvas the square takes (macOS's grid: 824 of 1024).
pub const BODY: f32 = 824.0 / 1024.0;
/// The square's corner radius, as a share of its side (the macOS app-icon shape's).
pub const RADIUS: f32 = 0.225;

/// The scene: show the icon instead of the app.
pub fn scene(_: &mut AppState) {
    SHOWN.store(true, Ordering::Relaxed);
}

/// Whether the `app-icon` scene is on.
pub fn shown() -> bool {
    SHOWN.load(Ordering::Relaxed)
}

/// A headless `--scene app-icon` run renders on a transparent window, so the PNG keeps the
/// corners clear for `iconutil`; every other run is unchanged.
pub fn canvas(app: rune::App<AppState>) -> rune::App<AppState> {
    let args: Vec<String> = std::env::args().collect();
    let icon = args
        .windows(2)
        .any(|w| w[0] == "--scene" && w[1] == "app-icon");
    if icon && rune::is_headless() {
        app.window_options(rune::WindowOptions {
            transparent: true,
            ..Default::default()
        })
    } else {
        app
    }
}

/// The icon's side in the scene, in points: the bundle script renders the scene at 512 × 512.
pub const SIDE: f32 = 512.0 * BODY;

/// The whole canvas: the icon centred with the grid margin, nothing painted around it.
pub fn view() -> El {
    col()
        .key("app-icon")
        .role("img")
        .label("ClickHouse Workbench icon")
        .w_full()
        .h_full()
        .center()
        .child(mark(SIDE))
}

/// The yellow square with the bars at `side` points (the scene, and the no-chctl page's
/// header). Bars are shares of the side, so the mark scales cleanly: three tall bars and a short
/// fourth, after ClickHouse's own mark.
pub fn mark(side: f32) -> El {
    let bar = side * 0.088;
    let gap = side * 0.058;
    let tall = side * 0.47;
    let short = tall * 0.32;
    let bars = (0..4).fold(row().gap(gap).center_y(), |r, i| {
        r.child(
            el().w(bar)
                .h(if i == 3 { short } else { tall })
                .radius(bar * 0.12)
                .fill(brand::INK_ON_YELLOW),
        )
    });
    el().w(side)
        .h(side)
        .radius(side * RADIUS)
        .fill(brand::PRIMARY_300)
        .center()
        .child(bars)
        .a11y_hidden()
}
