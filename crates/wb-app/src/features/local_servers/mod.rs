//! `local_servers` (WB-012): chctl-managed local ClickHouse servers in the sidebar, per open
//! project and in "Local · all projects".
//!
//! - Project rows come from WB-006's `RefreshKind::LocalProject(path)` (watched per open project
//!   by WB-011), whose ClickHouse lane runs `local clickhouse list --json` with cwd = the project,
//!   never `local status`. WB-011's sections ask [`sections::fill`] for their rows.
//! - "Local · all projects" ([`sections::sections`], collapsed by default, kept in
//!   `workspace.json`'s `extra.local_servers`) watches `RefreshKind::LocalGlobal` (`local clickhouse
//!   list --global --json`, 15 s focused / 60 s unfocused, 20 s timeout) only while it is open
//!   (or WB-014's Versions page, which needs running servers everywhere, is: [`global_wanted`]).
//!   A global server of an open project shows in that project's section only; the rest are
//!   grouped by project path.
//! - Rows: status dot, name, version, env badge (WB-022); a WB-010 job starting or stopping a
//!   server overlays Starting/Stopping and its step. Row builders are looked up by engine
//!   ([`rows::BUILDERS`]), so WB-015's Postgres rows appear in the same sections.
//! - Selecting a row fills the inspector ([`inspector`]); right-click (or ⇧F10) opens the Target
//!   menu ([`actions`]).
//!
//! Keys: `local_servers/row/<target key>` (`…/dot`, `…/env`, `…/env-suggest`),
//! `local_servers/loading/<project-id>`, `local_servers/empty/<project-id>`,
//! `local_servers/stale/<project-id>` (`…/retry`, `…/copy`), `local_servers/section/global`,
//! `local_servers/global/<target key>`, `local_servers/global/project/<project-id>`,
//! `local_servers/global/{loading,empty}`, `local_servers/stale/global`, `local_servers/menu`,
//! `local_servers/inspector` (`…/project`, `…/status`, `…/version`, `…/pid`, `…/http-port`,
//! `…/url`, `…/url/copy`, `…/tcp-port`, `…/persists`, `…/error`, `…/guidance/<i>`). The project
//! sections themselves are WB-011's `projects/section/<project-id>`.

pub mod actions;
pub mod inspector;
pub mod rows;
pub mod scenes;
pub mod sections;

use rune::{Cx, PointerPress, Tx};
use serde::{Deserialize, Serialize};
use wb_core::persist::WorkspaceFile;
use wb_core::{RefreshKind, Scope, Source, TargetId, Update};

use crate::feature::{Feature, SidebarSpec, ViewCtx};
use crate::state::AppState;

pub use actions::{COPY_COMMAND, COPY_HTTP_URL, SHOW_DETAILS};

pub const FEATURE_ID: &str = "local_servers";

/// The kind "all projects" watches.
pub const GLOBAL: RefreshKind = RefreshKind::LocalGlobal;

/// `workspace.json`'s `extra` key.
pub const EXTRA_KEY: &str = "local_servers";

pub static FEATURE: Feature = Feature {
    id: FEATURE_ID,
    // Local (100): after WB-011's project sections.
    sidebar: Some(SidebarSpec {
        order: 110,
        sections: sections::sections,
    }),
    inspector: Some(inspector::inspect),
    overlays: Some(overlays),
    poll: Some(poll),
    on_key: Some(actions::on_key),
    ..Feature::NONE
};

/// The open Target menu: on `target`, at the pointer (`None`: from the keyboard, under the row).
#[derive(Clone, Debug, PartialEq)]
pub struct MenuOpen {
    pub target: TargetId,
    pub at: Option<PointerPress>,
}

/// `AppState::local_servers`.
#[derive(Default)]
pub struct State {
    /// "Local · all projects" is open: `LocalGlobal` is watched.
    pub global_open: bool,
    /// App time of the last `poll` (the stale footer's age).
    pub now: f64,
    pub menu: Option<MenuOpen>,
    /// `inventory.store.generation()` last checked for global rows while closed.
    checked_store: u64,
}

/// What `workspace.json` keeps.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    global_open: bool,
}

/// Reads the section state from `workspace.json` (`persist::start`).
pub fn restore(s: &mut AppState, ws: &WorkspaceFile) {
    if let Some(v) = ws
        .extra
        .get(EXTRA_KEY)
        .and_then(|v| serde_json::from_value::<Saved>(v.clone()).ok())
    {
        s.local_servers.global_open = v.global_open;
    }
}

/// Writes the section state into `ws.extra` (`persist::save_workspace`).
pub fn save_to(st: &State, ws: &mut WorkspaceFile) {
    let saved = Saved {
        global_open: st.global_open,
    };
    if let Ok(v) = serde_json::to_value(&saved) {
        ws.extra.insert(EXTRA_KEY.to_owned(), v);
    }
}

/// Opens or closes "all projects": watches the global list only while open, and saves.
pub fn set_global_open(s: &mut AppState, open: bool) {
    if s.local_servers.global_open == open {
        return;
    }
    s.local_servers.global_open = open;
    sync_global(s);
    crate::persist::save_workspace(s);
}

/// Whether the global list is wanted: "all projects" is open, or the Versions page (WB-014),
/// which shows which running servers in any project use a version.
pub fn global_wanted(s: &AppState) -> bool {
    s.local_servers.global_open || crate::features::versions::is_open(s)
}

/// Watches `LocalGlobal` exactly while [`global_wanted`]; unwatching drops the rows only the
/// global list found (an in-flight answer that lands later is dropped by `poll`).
fn sync_global(s: &mut AppState) -> bool {
    let want = global_wanted(s);
    let sched = &mut s.inventory.scheduler;
    if want == sched.is_watched(&GLOBAL) {
        return false;
    }
    if want {
        sched.watch(GLOBAL);
    } else {
        sched.unwatch(&GLOBAL);
        drop_global_rows(s);
    }
    true
}

fn drop_global_rows(s: &mut AppState) {
    s.inventory.store.apply(Update {
        scope: Scope::LocalGlobal,
        targets: Vec::new(),
        at: s.local_servers.now,
    });
    s.local_servers.checked_store = s.inventory.store.generation();
}

/// The `FEATURE` poll: the clock, the global watch, stray global rows, a menu on a gone target.
fn poll(s: &mut AppState, now: f64, _tx: &mut Tx) -> bool {
    s.local_servers.now = now;
    let mut changed = false;
    changed |= sync_global(s);
    let g = s.inventory.store.generation();
    if !s.inventory.scheduler.is_watched(&GLOBAL) && g != s.local_servers.checked_store {
        let stray = s
            .inventory
            .store
            .iter()
            .any(|t| t.source == Source::LocalGlobal);
        if stray {
            drop_global_rows(s);
            changed = true;
        }
        s.local_servers.checked_store = s.inventory.store.generation();
    }
    if let Some(m) = &s.local_servers.menu
        && s.inventory.store.get(&m.target).is_none()
    {
        s.local_servers.menu = None;
        changed = true;
    }
    changed
}

fn overlays(s: &AppState, cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    actions::overlay(s, cx, vcx);
}

#[cfg(test)]
mod tests;
