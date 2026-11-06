//! The `Feature` registration API (WB-003): how a feature plugs into the shell without editing
//! it. A feature is one `static FEATURE: Feature` in `features/<name>/`, registered with one
//! line in `features/mod.rs`'s `FEATURES`.
//!
//! ```ignore
//! pub static FEATURE: Feature = Feature {
//!     id: "fleet",
//!     tabs: &[TabSpec { kind: "fleet", singleton: true, title, view, save, restore, close }],
//!     sidebar: Some(SidebarSpec { order: 100, sections }),
//!     ..Feature::NONE
//! };
//! ```
//!
//! Every literal ends with `..Feature::NONE`, so a field added here never breaks another
//! feature. Element keys a feature builds start with its `id`: `"<id>/…"`. A dynamic key part
//! never contains `/` (Rune reads it as a path separator): use ids or `TargetId::key()`.

use rune::{Cx, El, KeyEvent, Tx};

use crate::features::FEATURES;
use crate::shell::TabId;
use crate::state::AppState;
use crate::theme::{TagHue, Theme};

/// What a feature's view fns get besides the state: the theme, and the overlay layer that
/// `rune_kit` overlays (`Select`, `Dialog`, `Popover`, …) build into.
pub struct ViewCtx<'a> {
    pub th: &'a Theme,
    pub layer: &'a mut Vec<El>,
}

/// Seconds since start, from `poll` (virtual when headless). The same as `wb_core::AppTime`
/// once WB-006 defines it.
pub type AppTime = f64;

/// A feature's inspector: its content for the selection, or `None` when it isn't its.
pub type InspectFn = fn(&AppState, &Selection, &mut ViewCtx<'_>) -> Option<Inspector>;

/// One feature's registrations. Every field but `id` is optional.
pub struct Feature {
    /// The feature's name, and the element-key prefix of everything it builds: `"<id>/…"`.
    #[allow(
        dead_code,
        reason = "read by features and tests; the shell itself needs no name"
    )]
    pub id: &'static str,
    /// The main-pane tab kinds it owns.
    pub tabs: &'static [TabSpec],
    /// Items in the bottom dock's tab row.
    pub dock: Option<DockSpec>,
    /// Sidebar sections.
    pub sidebar: Option<SidebarSpec>,
    /// Toolbar items.
    pub toolbar: &'static [ToolbarSpec],
    /// The inspector's content for a selection: the first feature returning `Some` wins.
    pub inspector: Option<InspectFn>,
    /// Overlays (dialogs, popovers) built into `ViewCtx::layer`, after the shell's own.
    pub overlays: Option<fn(&AppState, &mut Cx<AppState>, &mut ViewCtx<'_>)>,
    /// Called before every frame; returns whether it changed anything the view shows. Must
    /// return false when nothing changed (WB-052).
    pub poll: Option<fn(&mut AppState, AppTime, &mut Tx) -> bool>,
    /// Keys nothing focused took, after the shell's own; returns whether it took the key.
    pub on_key: Option<fn(&mut AppState, &KeyEvent, &mut Tx) -> bool>,
}

impl Feature {
    /// No registrations: the base of every `Feature` literal (`..Feature::NONE`).
    pub const NONE: Feature = Feature {
        id: "",
        tabs: &[],
        dock: None,
        sidebar: None,
        toolbar: &[],
        inspector: None,
        overlays: None,
        poll: None,
        on_key: None,
    };
}

/// A main-pane tab kind. The tab's content state belongs to the feature, keyed by `TabId`.
pub struct TabSpec {
    /// Unique across features; saved in the shell snapshot.
    pub kind: &'static str,
    /// Opening it again re-activates the open tab (Fleet, Activity, Settings).
    pub singleton: bool,
    pub title: fn(&AppState, TabId) -> TabTitle,
    pub view: fn(&AppState, TabId, &mut Cx<AppState>, &mut ViewCtx<'_>) -> El,
    /// The tab's state for the snapshot; `None` leaves the tab out of it (a transient tab).
    #[allow(
        dead_code,
        reason = "the persistence API: WB-007 wires it, the tests cover it"
    )]
    pub save: fn(&AppState, TabId) -> Option<serde_json::Value>,
    /// Rebuilds the tab's state under a fresh `TabId` from what `save` returned; false drops
    /// the tab.
    #[allow(
        dead_code,
        reason = "the persistence API: WB-007 wires it, the tests cover it"
    )]
    pub restore: fn(&mut AppState, TabId, &serde_json::Value) -> bool,
    /// Asked before the tab closes. `Close` means the feature has let go of the tab's state;
    /// `Confirm` asks the person first, and a confirmed close removes the tab without asking
    /// again, so the feature drops state for tabs no longer in `shell.tabs` when it next looks.
    pub close: fn(&mut AppState, TabId) -> CloseVerdict,
}

/// What a tab shows in the strip.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TabTitle {
    pub text: String,
    /// Unsaved changes: a dot before the title.
    pub dirty: bool,
    /// An environment badge after the title.
    pub tag: Option<(TagHue, String)>,
    /// Work in flight: a spinner in place of the dot.
    pub busy: bool,
}

impl TabTitle {
    /// A plain title.
    pub fn new(text: impl Into<String>) -> TabTitle {
        TabTitle {
            text: text.into(),
            ..TabTitle::default()
        }
    }
}

/// A tab's answer to a close request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloseVerdict {
    Close,
    /// Ask first, with this message (`shell/close-confirm`).
    Confirm(String),
}

/// A feature's items in the bottom dock.
pub struct DockSpec {
    /// The items, in order: dynamic (one per terminal session, say). Ids are unique across
    /// features and never contain `/`.
    pub items: fn(&AppState) -> Vec<DockItem>,
    /// The active item's view, given its id.
    pub view: fn(&AppState, &str, &mut Cx<AppState>, &mut ViewCtx<'_>) -> El,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DockItem {
    pub id: String,
    pub title: String,
    /// A count or short status after the title ("2").
    pub badge: Option<String>,
}

/// A feature's sidebar sections. Features sort by `order`: Local 100, Cloud 200, Remote 300,
/// Agents 400.
pub struct SidebarSpec {
    pub order: u16,
    pub sections: fn(&AppState, &mut ViewCtx<'_>) -> Vec<rune_kit::SidebarSection>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolbarSlot {
    Leading,
    /// Reserved for the palette field (WB-009).
    Center,
    Trailing,
}

/// One toolbar item. Items in a slot sort by `order`; `build` returning `None` hides it.
pub struct ToolbarSpec {
    pub slot: ToolbarSlot,
    pub order: u16,
    pub build: fn(&AppState, &mut ViewCtx<'_>) -> Option<El>,
}

/// What the inspector shows: set by sidebar rows, graph nodes, job rows and so on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Selection {
    #[default]
    None,
    /// An item of `feature`, by an id the feature understands.
    Item { feature: &'static str, id: String },
}

/// The inspector's content: a title, the feature's body, then the CLI commands behind it,
/// each with a copy button.
pub struct Inspector {
    pub title: String,
    pub body: El,
    pub commands: Vec<String>,
}

/// The tab kind `kind`, from whichever registered feature owns it.
pub fn tab_spec(kind: &str) -> Option<&'static TabSpec> {
    FEATURES
        .iter()
        .flat_map(|f| f.tabs.iter())
        .find(|t| t.kind == kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    static BARE: Feature = Feature {
        id: "bare",
        ..Feature::NONE
    };

    #[test]
    fn a_bare_feature_compiles_and_registers_nothing() {
        let f = &BARE;
        assert_eq!(f.id, "bare");
        assert!(f.tabs.is_empty() && f.toolbar.is_empty());
        assert!(f.dock.is_none() && f.sidebar.is_none() && f.inspector.is_none());
        assert!(f.overlays.is_none() && f.poll.is_none() && f.on_key.is_none());
    }

    #[test]
    fn tab_kinds_are_unique_across_features() {
        let mut kinds: Vec<&str> = FEATURES
            .iter()
            .flat_map(|f| f.tabs.iter().map(|t| t.kind))
            .collect();
        let n = kinds.len();
        kinds.sort_unstable();
        kinds.dedup();
        assert_eq!(kinds.len(), n, "a tab kind is registered twice");
        assert!(tab_spec("demo").is_some());
        assert!(tab_spec("no-such-kind").is_none());
    }
}
