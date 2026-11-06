//! Named scenes for `--scene`, `--snap` and `--snap-all`.
//!
//! Registration point (design/06-swarm-playbook.md): append one `("<feature>/<state>", fn),` line
//! per scene, sorted after `empty`. A scene is a plain `fn(&mut AppState)` applied to the initial
//! state before setup; it cannot await, so prime chctl data synchronously (WB-005).

pub mod theme_gallery;

use crate::state::AppState;

/// A named scene: `(name, apply)`, Rune's `AppSpec::scenes` item type.
pub type Scene = (&'static str, fn(&mut AppState));

#[rustfmt::skip]
pub static SCENES: &[Scene] = &[
    ("empty", |_| {}),
    ("theme-gallery", theme_gallery::scene),
];
