//! Named scenes for `--scene`, `--snap` and `--snap-all`.
//!
//! Registration point (design/06-swarm-playbook.md): append one `("<feature>/<state>", fn),` line
//! per scene, sorted after `empty`. A scene is a plain `fn(&mut AppState)` applied to the initial
//! state before setup; it cannot await, so prime chctl data synchronously (WB-005).

pub mod shell;
pub mod theme_gallery;

use crate::state::AppState;

/// A named scene: `(name, apply)`, Rune's `AppSpec::scenes` item type.
pub type Scene = (&'static str, fn(&mut AppState));

#[rustfmt::skip]
pub static SCENES: &[Scene] = &[
    ("empty", |_| {}),
    ("shell-collapsed", shell::collapsed),
    ("shell-dock", shell::dock),
    ("shell-empty", shell::empty),
    ("shell-inspector", shell::inspector),
    ("shell-tabs", shell::tabs),
    ("theme-gallery", theme_gallery::scene),
];
