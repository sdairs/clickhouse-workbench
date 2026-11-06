//! `env_tags` (WB-022): environment tags on every target, their badges, the "Set environment"
//! menu and picker, suggestions, the prod-removal confirmation, and the typed-name confirmation
//! dialog lifecycle features share (`confirm::request`).
//!
//! - Tags live in `env-tags.toml` under the workbench root (`$WB_HOME`, else
//!   `~/.clickhouse/workbench/`), read on the first `poll` and again on focus when the file's
//!   mtime changed, and written atomically on every change. Headless runs and tests keep them in
//!   memory unless `WB_HOME` is set (WB-007's rule). The file I/O is `wb_core::env_tags`'s small
//!   helper until WB-007's store replaces it.
//! - `poll` hands the tags to the `InventoryStore`, so `Target.env` is always current. Tag changes
//!   never run chctl.
//! - Row builders (WB-012, WB-015, WB-017, WB-020, WB-021) call [`badge::row_badge`] /
//!   [`suggest_ui::row_suggestion`] and [`menu::trigger`]; until those rows exist, the
//!   "Environments" tab ([`page`]) lists every target with its tag.
//!
//! Keys: `env_tags/page`, `env_tags/row/<target key>` (`…/env`, `…/env-suggest`, `…/set-env`),
//! `env_tags/menu`, `env_tags/menu/<none|dev|test|staging|prod|custom>`, `env_tags/custom-input`,
//! `env_tags/picker`, `env_tags/suggest-menu` (`…/accept`, `…/dismiss`), `env_tags/confirm`,
//! `env_tags/confirm/typed`, `env_tags/confirm/ok`, `env_tags/confirm/cancel`, `env_tags/error`.

pub mod badge;
pub mod confirm;
pub mod menu;
mod page;
pub mod picker;
pub mod scenes;
pub mod suggest_ui;

use std::path::PathBuf;
use std::time::SystemTime;

use rune::{Cx, Tx};
use wb_core::env_tags::{self as core_tags, EnvTags};
use wb_core::{Confirmation, EnvTag, SafetyPolicy, Target, TargetId, Visibility};

use crate::feature::{Feature, TabSpec, ViewCtx};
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

/// The palette's actions (WB-009 registers them once its `Action` type lands): set a target's
/// tag (opens the menu on the selected target), clear it.
#[allow(dead_code, reason = "WB-009's registry reads these")]
pub const ACTIONS: [&str; 2] = ["env.set", "env.clear"];

/// `AppState::env_tags`.
#[derive(Default)]
pub struct State {
    pub tags: EnvTags,
    /// Where tags are saved; `None` keeps them in memory.
    file: Option<PathBuf>,
    loaded: bool,
    mtime: Option<SystemTime>,
    /// The file couldn't be read: shown, and the file is never overwritten.
    pub error: Option<String>,
    /// The last save failed.
    pub save_error: Option<String>,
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
    /// Uses `file` for tags (`None`: in memory), loading it now. Scenes and tests call it.
    pub fn use_file(&mut self, file: Option<PathBuf>) {
        self.file = file;
        self.loaded = true;
        self.reload();
    }

    /// The tags file, if tags persist.
    pub fn file(&self) -> Option<&PathBuf> {
        self.file.as_ref()
    }

    fn reload(&mut self) {
        let Some(path) = &self.file else {
            return;
        };
        self.mtime = mtime(path);
        match EnvTags::load(path) {
            Ok(tags) => {
                self.tags = tags;
                self.error = None;
            }
            Err(e) => self.error = Some(e.to_string()),
        }
        // The inventory re-applies whatever was read.
        self.applied = None;
    }

    fn save(&mut self) {
        if self.error.is_some() {
            return;
        }
        let Some(path) = &self.file else {
            return;
        };
        match self.tags.save(path) {
            Ok(()) => {
                self.save_error = None;
                self.mtime = mtime(path);
            }
            Err(e) => {
                self.save_error = Some(format!("{} could not be saved: {e}", core_tags::FILE))
            }
        }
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

fn mtime(p: &std::path::Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// Where tags persist by default: `$WB_HOME/env-tags.toml`; else, in a window,
/// `~/.clickhouse/workbench/env-tags.toml`; headless and tests keep them in memory.
fn default_file() -> Option<PathBuf> {
    let wb_home = std::env::var_os("WB_HOME").is_some_and(|h| !h.is_empty());
    if !wb_home && (cfg!(test) || rune::is_headless()) {
        return None;
    }
    core_tags::root_from_env().map(|r| r.join(core_tags::FILE))
}

/// The `FEATURE` poll: load once, re-read on focus when the file changed, and keep the
/// inventory's tags current.
fn poll(s: &mut AppState, _now: f64, _tx: &mut Tx) -> bool {
    let mut changed = false;
    let st = &mut s.env_tags;
    if !st.loaded {
        st.loaded = true;
        st.file = default_file();
        st.reload();
        changed = true;
    }
    let v = s.inventory.scheduler.visibility();
    if st.last_visibility != Some(v) {
        let refocused = v == Visibility::Focused && st.last_visibility.is_some();
        st.last_visibility = Some(v);
        if refocused
            && let Some(path) = &st.file
            && mtime(path) != st.mtime
        {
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
