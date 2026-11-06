//! `cloud_services` (WB-017): ClickHouse Cloud organizations and their services in the sidebar
//! with live state, and the Service page with its Overview.
//!
//! - Refresh is WB-006's: `cloud org list` (every 10 min here, [`orgs::ORG_INTERVAL`]) and
//!   `cloud service list --org-id <org>` per org (30 s focused, 90 s unfocused), in WB-016's
//!   `cloud_cwd()`. While a service of an org is transitional, its list is boosted (2–5 s).
//! - Rows: status dot, name, env badge (or WB-022's suggestion), detail ([`rows::row_detail`]);
//!   a warehouse's members sit under its primary. Rows keep their keys across refreshes.
//!   Selecting a row fills the inspector; double-clicking it, pressing it again (or Return) or
//!   "Open" opens its Service page ([`page`]), one tab per service.
//! - A stale org keeps its rows, dimmed, with a "Couldn't refresh" footer and Retry.
//!
//! Keys: `cloud_services/section/<org>`, `cloud_services/row/<target key>` (`…/env`,
//! `…/env-suggest`), `cloud_services/empty/<org>`, `cloud_services/stale/<org>` (`…/retry`),
//! `cloud_services/inspector` (`…/https`, `…/open`, `…/actions`), `cloud_services/page/<target
//! key>`, `cloud_services/page/{header,pill,env,refresh,tabs,overview,loading,error,status,
//! location,scaling,idle,warehouse,security,tags,endpoints,network,open-to-all,raw,command,gone}`,
//! `cloud_services/page/endpoint/<protocol>` (`…/copy-host`, `…/copy-user`, `…/copy-url`),
//! `cloud_services/page/ip/<i>`, `cloud_services/page/command/copy`, `cloud_services/page/gone/close`.
//!
//! Collapsed org sections (their ClickHouse and Postgres rows alike) are saved in
//! `workspace.json` under `extra.cloud_services` ([`save_to`], [`restore`]; FU-06), the way
//! `local_servers` keeps `extra.local_servers`. Toggling a section saves at once.

pub mod inspector;
pub mod orgs;
pub mod overview;
pub mod page;
pub mod rows;
pub mod scenes;
pub mod sidebar;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use rune::Tx;
use serde::{Deserialize, Serialize};
use wb_core::TargetId;
use wb_core::persist::WorkspaceFile;

use crate::action::Action;
use crate::feature::{Feature, Selection, SidebarSpec, TabSpec};
use crate::shell::TabId;
use crate::state::AppState;

pub const FEATURE_ID: &str = "cloud_services";

pub static FEATURE: Feature = Feature {
    id: FEATURE_ID,
    tabs: &[TabSpec {
        kind: page::KIND,
        singleton: false,
        title: page::title,
        view: page::view,
        save: page::save,
        restore: page::restore,
        close: page::close,
    }],
    // Cloud (200), after WB-016's signed-out section.
    sidebar: Some(SidebarSpec {
        order: 200,
        sections: sidebar::sections,
    }),
    inspector: Some(inspector::inspect),
    poll: Some(poll),
    ..Feature::NONE
};

/// `cloud.open-service`: opens the selected Cloud service's page.
pub static OPEN_SERVICE: Action = Action {
    id: "cloud.open-service",
    title: "Open service page",
    section: "Cloud",
    keywords: &["service", "overview", "endpoints", "cloud"],
    command_preview: Some(|s| {
        let TargetId::CloudService { org, id } = selected_service(s)? else {
            return None;
        };
        Some(page::get_command(&org, &id))
    }),
    enabled: |s| {
        selected_service(s)
            .map(|_| ())
            .ok_or("Select a Cloud service first")
    },
    run: |s, tx| {
        if let Some(id) = selected_service(s) {
            page::open(s, &id);
            tx.wake_after(Duration::ZERO);
        }
    },
    ..Action::BASE
};

/// The selected Cloud service, whichever feature selected it.
pub fn selected_service(s: &AppState) -> Option<TargetId> {
    let Selection::Item { id, .. } = &s.shell.selection else {
        return None;
    };
    let id = TargetId::from_key(id)?;
    (matches!(id, TargetId::CloudService { .. }) && s.inventory.store.get(&id).is_some())
        .then_some(id)
}

/// `AppState::cloud_services`.
#[derive(Default)]
pub struct State {
    /// App time of the last `poll` (ages in the stale footer and the Overview).
    pub now: f64,
    /// Collapsed sections, by org id.
    pub collapsed: BTreeSet<String>,
    /// Orgs whose service list this feature boosts.
    pub boosted: BTreeSet<String>,
    /// Open Service pages, by tab.
    pub pages: BTreeMap<TabId, page::Page>,
    generation: u64,
    seen: u64,
}

impl State {
    /// Something this feature draws changed.
    pub fn changed(&mut self) {
        self.generation += 1;
    }
}

/// The `workspace.json` `extra` key for this feature's saved state.
pub const EXTRA_KEY: &str = "cloud_services";

/// What `workspace.json` keeps: the collapsed org sections, by org id.
#[derive(Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    collapsed: BTreeSet<String>,
}

/// Restores the collapsed sections from `ws.extra` (`persist::start`).
pub fn restore(s: &mut AppState, ws: &WorkspaceFile) {
    if let Some(v) = ws
        .extra
        .get(EXTRA_KEY)
        .and_then(|v| serde_json::from_value::<Saved>(v.clone()).ok())
    {
        s.cloud_services.collapsed = v.collapsed;
    }
}

/// Writes the collapsed sections into `ws.extra` (`persist::save_workspace`).
pub fn save_to(st: &State, ws: &mut WorkspaceFile) {
    let saved = Saved {
        collapsed: st.collapsed.clone(),
    };
    if let Ok(v) = serde_json::to_value(&saved) {
        ws.extra.insert(EXTRA_KEY.to_owned(), v);
    }
}

/// Collapses or expands `org`'s section, and saves.
pub fn toggle_collapsed(s: &mut AppState, org: &str) {
    let c = &mut s.cloud_services.collapsed;
    if !c.remove(org) {
        c.insert(org.to_owned());
    }
    s.cloud_services.changed();
    crate::persist::save_workspace(s);
}

fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    s.cloud_services.now = now;
    orgs::set_cadence(&mut s.inventory);
    let st = &mut s.cloud_services;
    orgs::sync_boosts(&mut s.inventory, &mut st.boosted, now);
    let changed = page::poll(s, now, tx);
    let st = &mut s.cloud_services;
    let moved = st.generation != st.seen;
    st.seen = st.generation;
    changed || moved
}

#[cfg(test)]
mod tests;
