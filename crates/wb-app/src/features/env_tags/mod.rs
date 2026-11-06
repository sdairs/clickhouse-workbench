//! `env_tags` (WB-022): environment tags on every target, their badges, the "Set environment"
//! menu and picker, suggestions, the prod-removal confirmation, and the typed-name confirmation
//! dialog lifecycle features share (`confirm::request`).
//!
//! - Tags live in `env-tags.toml` on the app's store (WB-007, `Persist::store`: `$WB_HOME`, else
//!   `~/.clickhouse/workbench/`; memory when headless without `WB_HOME`), read on the first
//!   `poll` and again on focus when its bytes changed, and queued on every change (the store
//!   writes atomically, 0600). A file that doesn't parse is shown and never overwritten.
//! - `poll` hands the tags to the `InventoryStore`, so `Target.env` is always current. Tag changes
//!   never run chctl.
//! - Row builders (WB-012, WB-015, WB-017, WB-020, WB-021) call [`badge::row_badge`] /
//!   [`suggest_ui::row_suggestion`] and [`menu::trigger`]; until those rows exist, the
//!   "Environments" tab ([`page`]) lists every target with its tag.
//!
//! Keys: `env_tags/page`, `env_tags/row/<target key>` (`…/env`, `…/env-suggest`, `…/set-env`),
//! `env_tags/menu`, `env_tags/menu/<none|dev|test|staging|prod|custom>`, `env_tags/custom-input`,
//! `env_tags/picker`, `env_tags/suggest-menu` (`…/accept`, `…/dismiss`), `env_tags/confirm`,
//! `env_tags/confirm/typed`, `env_tags/confirm/command/<i>`, `env_tags/confirm/ok`,
//! `env_tags/confirm/cancel`, `env_tags/error`.

pub mod badge;
pub mod confirm;
pub mod menu;
mod page;
pub mod picker;
pub mod scenes;
pub mod suggest_ui;

use std::sync::Arc;

use rune::{Cx, Tx};
use wb_core::env_tags::EnvTags;
use wb_core::persist::{FileKind, RawStore};
use wb_core::{Confirmation, EnvTag, SafetyPolicy, Target, TargetId, Visibility};

use crate::action::Action;
use crate::feature::{Feature, Selection, TabSpec, ViewCtx};
use crate::state::AppState;

pub static FEATURE: Feature = Feature {
    id: "env_tags",
    tabs: &[TabSpec {
        kind: page::KIND,
        singleton: true,
        title: page::title,
        view: page::view,
        save: page::save,
        restore: page::restore,
        close: page::close,
    }],
    inspector: Some(page::inspector),
    overlays: Some(overlays),
    poll: Some(poll),
    ..Feature::NONE
};

/// `env.set`: opens the Environments tab with the tag menu on the selected target.
pub static SET: Action = Action {
    id: "env.set",
    title: "Set environment…",
    section: "Environments",
    keywords: &["tag", "env", "prod", "staging", "dev"],
    enabled: set_enabled,
    run: run_set,
    ..Action::BASE
};

/// `env.clear`: untags the selected target (taking prod away asks first).
pub static CLEAR: Action = Action {
    id: "env.clear",
    title: "Clear environment tag",
    section: "Environments",
    keywords: &["tag", "env", "untag", "remove"],
    enabled: clear_enabled,
    run: run_clear,
    ..Action::BASE
};

/// The selected target, whichever feature selected it (the Environments tab, the palette's `@`).
pub fn selected_target(s: &AppState) -> Option<TargetId> {
    let Selection::Item { id, .. } = &s.shell.selection else {
        return None;
    };
    let id = TargetId::from_key(id)?;
    target(s, &id).map(|_| id)
}

fn set_enabled(s: &AppState) -> Result<(), &'static str> {
    selected_target(s)
        .map(|_| ())
        .ok_or("Select a target first")
}

fn run_set(s: &mut AppState, _tx: &mut Tx) {
    let Some(id) = selected_target(s) else { return };
    open_page(s);
    let anchor = format!("{}/set-env", page::row_key(&id));
    menu::open(s, id, anchor);
}

fn clear_enabled(s: &AppState) -> Result<(), &'static str> {
    let id = selected_target(s).ok_or("Select a target first")?;
    if s.env_tags.tags.get(&id).is_some() || s.env_tags.tags.unrecognised(&id).is_some() {
        Ok(())
    } else {
        Err("The selected target has no tag")
    }
}

fn run_clear(s: &mut AppState, _tx: &mut Tx) {
    if let Some(id) = selected_target(s) {
        set(s, &id, None);
    }
}

/// `AppState::env_tags`.
#[derive(Default)]
pub struct State {
    pub tags: EnvTags,
    /// Where tags are saved; `None` keeps them in memory.
    store: Option<Arc<dyn RawStore>>,
    loaded: bool,
    /// The file's bytes as last read or written, to tell an outside edit on focus.
    bytes: Option<Vec<u8>>,
    /// The file couldn't be read: shown, and the file is never overwritten.
    pub error: Option<String>,
    /// `tags.generation()` last handed to the inventory.
    applied: Option<u64>,
    last_visibility: Option<Visibility>,
    pub menu: Option<menu::MenuState>,
    /// The open suggestion menu: its target and the badge it hangs from.
    pub suggest_menu: Option<(TargetId, String)>,
    /// The target whose picker (`Select`) is open.
    pub picker: Option<TargetId>,
    pub confirm: confirm::State,
}

impl State {
    /// Keeps tags on `store` (`None`: in memory only), loading them now. Scenes and tests call
    /// it; the first `poll` uses the app's store otherwise.
    pub fn use_store(&mut self, store: Option<Arc<dyn RawStore>>) {
        self.store = store;
        self.loaded = true;
        self.reload();
    }

    /// Whether tags persist to a file (a disk store), rather than living for this run only.
    pub fn persists(&self) -> bool {
        self.store.as_ref().is_some_and(|s| s.root().is_some())
    }

    fn read_bytes(&self) -> Option<Vec<u8>> {
        self.store
            .as_ref()
            .and_then(|s| s.read(FileKind::EnvTags).ok().flatten())
    }

    fn reload(&mut self) {
        let Some(store) = &self.store else {
            return;
        };
        match EnvTags::load_from(store.as_ref()) {
            Ok(tags) => {
                self.tags = tags;
                self.error = None;
            }
            Err(e) => self.error = Some(e.to_string()),
        }
        self.bytes = self.read_bytes();
        // The inventory re-applies whatever was read.
        self.applied = None;
    }

    fn save(&mut self) {
        if self.error.is_some() {
            return;
        }
        let Some(store) = &self.store else {
            return;
        };
        self.tags.save_to(store.as_ref());
        self.bytes = Some(self.tags.to_toml().into_bytes());
    }

    /// The safety policy over these tags.
    #[allow(
        dead_code,
        reason = "the lifecycle features (WB-013, WB-019, WB-020) read it"
    )]
    pub fn policy(&self) -> SafetyPolicy<'_> {
        SafetyPolicy::new(&self.tags)
    }
}

/// The `FEATURE` poll: load once from the app's store, re-read on focus when the file changed,
/// and keep the inventory's tags current.
fn poll(s: &mut AppState, _now: f64, _tx: &mut Tx) -> bool {
    let mut changed = false;
    if !s.env_tags.loaded {
        let store = s.store.store().clone();
        s.env_tags.use_store(Some(store));
        changed = true;
    }
    let st = &mut s.env_tags;
    let v = s.inventory.scheduler.visibility();
    if st.last_visibility != Some(v) {
        let refocused = v == Visibility::Focused && st.last_visibility.is_some();
        st.last_visibility = Some(v);
        if refocused && st.store.is_some() && st.read_bytes() != st.bytes {
            st.reload();
            changed = true;
        }
    }
    changed | sync_inventory(s)
}

/// Hands the tags to the inventory when they changed since the last time.
fn sync_inventory(s: &mut AppState) -> bool {
    let g = s.env_tags.tags.generation();
    if s.env_tags.applied == Some(g) {
        return false;
    }
    s.env_tags.applied = Some(g);
    !s.inventory.store.set_env_tags(&s.env_tags.tags).is_empty()
}

fn overlays(s: &AppState, _cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    menu::overlay(s, vcx);
    suggest_ui::overlay(s, vcx);
    confirm::overlay(s, vcx);
}

/// The target `id` from the inventory.
pub fn target<'a>(s: &'a AppState, id: &TargetId) -> Option<&'a Target> {
    s.inventory.store.get(id)
}

/// The name people see for `id`: the target's display name, else its key.
pub fn name_of(s: &AppState, id: &TargetId) -> String {
    target(s, id).map_or_else(|| id.key(), |t| t.display_name.clone())
}

/// Sets (or, with `None`, clears) `id`'s tag: the one way the menu, the picker and suggestions
/// change a tag. Taking prod away asks "Remove prod protections from <name>?" first; setting prod
/// asks nothing.
pub fn set(s: &mut AppState, id: &TargetId, tag: Option<EnvTag>) {
    let current = s.env_tags.tags.get(id).cloned();
    if current.as_ref().is_some_and(EnvTag::is_prod) && !tag.as_ref().is_some_and(EnvTag::is_prod) {
        let name = name_of(s, id);
        let to = tag
            .as_ref()
            .map_or_else(|| "untagged".to_owned(), |t| t.label().to_owned());
        let id = id.clone();
        confirm::request(
            s,
            confirm::ConfirmRequest {
                title: format!("Remove prod protections from {name}?"),
                body: vec![
                    format!("{name} will be {to}."),
                    "Stopping, scaling and deleting it will no longer ask for its name, and its \
                     queries will no longer start read-only."
                        .to_owned(),
                ],
                confirm_label: "Remove protections".to_owned(),
                ..confirm::ConfirmRequest::new(Confirmation::Simple, name, move |s, ok| {
                    if ok {
                        apply(s, &id, tag);
                    }
                })
            },
        );
        return;
    }
    apply(s, id, tag);
}

/// Writes the change, saves, and re-applies it to the inventory at once.
fn apply(s: &mut AppState, id: &TargetId, tag: Option<EnvTag>) {
    let before = s.env_tags.tags.generation();
    match tag {
        Some(t) => s.env_tags.tags.set(id, t),
        None => s.env_tags.tags.clear(id),
    }
    if s.env_tags.tags.generation() != before {
        s.env_tags.save();
        sync_inventory(s);
    }
}

/// Dismisses `id`'s suggestion `tag` for good.
pub fn dismiss(s: &mut AppState, id: &TargetId, tag: &EnvTag) {
    let before = s.env_tags.tags.generation();
    s.env_tags.tags.dismiss(id, tag);
    if s.env_tags.tags.generation() != before {
        s.env_tags.save();
    }
}

/// Opens the Environments tab.
#[allow(
    dead_code,
    reason = "WB-009's palette opens it; scenes and tests do today"
)]
pub fn open_page(s: &mut AppState) -> crate::shell::TabId {
    s.shell.tabs.open(page::KIND)
}

#[cfg(test)]
mod tests;
