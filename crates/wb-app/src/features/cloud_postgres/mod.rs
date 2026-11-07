//! `cloud_postgres` (WB-020): ClickHouse Cloud managed Postgres services (Beta) in each
//! organization's sidebar section, a Postgres Overview on WB-017's Service page, and create,
//! restart, delete and reset password.
//!
//! - [`source`]: `cloud postgres list --org-id <org>` per organization (WB-006's scheduler, kind
//!   `RefreshKind::CloudPostgres { org }`), every 30 s, every 10 s while a service of the org is
//!   transitional, paused with WB-016. Targets are `TargetId::CloudPostgres`, `Engine::Postgres`.
//! - [`status`]: WB-020's state table (`pg_status`) and the row detail.
//! - [`rows`]: the rows WB-017's org sections get through its `ORG_ROWS` hook: after the
//!   ClickHouse rows, a `PG` badge, read replicas the app has no link for under "Read replicas".
//! - [`page`]: the Postgres Overview, a `ServicePageTab` on WB-017's page shell.
//! - [`create`]: the create dialog (`cloud.pg.create`), run as a mutating call, then the
//!   password reveal and a job following the service until `running`.
//! - [`actions`]: restart, delete and reset password, their jobs (`pg_job_for`) and confirms.
//!
//! Keys: `cloud_postgres/row/<target key>` (`…/env`, `…/env-suggest`),
//! `cloud_postgres/replicas/<org>`, `cloud_postgres/stale/<org>` (`…/retry`),
//! `cloud_postgres/inspector` (`…/open`, `…/delete-error`), `cloud_postgres/page/<target key>`,
//! `cloud_postgres/page/{status,connection,location,access,rule/<i>,tags,restore,raw,command,
//! loading,error,note,reset-link}`, `cloud_postgres/{restart,delete,reset-password}` (buttons),
//! `cloud_postgres/create` (the dialog's body; the dialog is `cloud_postgres/create-dialog`) and
//! `cloud_postgres/create/{name,provider,region,size,version,ha,access,access/all,access/only,
//! access/block,access/ack,rule/<i>,rule/add,tag/<i>,tag/add,preview,submit,error,cancel,
//! refresh,readonly}`, `secret_reveal/…` (WB-018's widget).

pub mod actions;
pub mod create;
pub mod create_view;
pub mod page;
mod page_cards;
pub mod rows;
pub mod scenes;
pub mod source;
pub mod status;

use std::collections::BTreeMap;
use std::sync::Arc;

use rune::{Cx, Tx};
use wb_core::secrets::{SecretStore, store_from_env};
use wb_core::{JobId, TargetId};

use crate::feature::{Feature, Selection, ViewCtx};
use crate::features::cloud_auth::WriteAbility;
use crate::shell::TabId;
use crate::state::AppState;
use crate::widgets::secret_reveal::{self, SecretReveal};

pub use actions::{CREATE, DELETE, OPEN, RESET_PASSWORD, RESTART};

pub const FEATURE_ID: &str = "cloud_postgres";

pub static FEATURE: Feature = Feature {
    id: FEATURE_ID,
    inspector: Some(rows::inspect),
    overlays: Some(overlays),
    poll: Some(poll),
    ..Feature::NONE
};

/// WB-016's write-ability tooltip.
pub const NEEDS_KEY: &str = crate::features::cloud_services::sidebar::NEEDS_KEY;

/// A job this feature started, followed for its ending.
pub struct Followed {
    pub job: JobId,
    pub target: TargetId,
    pub name: String,
    pub action: actions::PgAction,
}

/// `AppState::cloud_postgres`.
#[derive(Default)]
pub struct State {
    /// App time of the last `poll`.
    pub now: f64,
    /// Replica → primary links the app recorded (`workspace.json` → `cloud_postgres.replica_of`,
    /// written when the app creates a replica: a follow-up, so empty in M1).
    pub replica_of: BTreeMap<String, String>,
    /// Orgs whose Postgres list this feature watches.
    pub watched: Vec<String>,
    /// Open Postgres Overviews, by the Service page's tab.
    pub pages: BTreeMap<TabId, page::PgPage>,
    pub create: Option<create::Dialog>,
    pub reveal: Option<SecretReveal>,
    /// A reset-password call in flight: `(target, name, call)`.
    pub resetting: Option<actions::Resetting>,
    pub followed: Vec<Followed>,
    /// The last job ending per target key ("Restart accepted…"), shown on its page.
    pub notes: BTreeMap<String, String>,
    /// The last failed delete's message per target key (the inspector shows it).
    pub delete_errors: BTreeMap<String, String>,
    /// Where passwords are saved: the keychain in a window, memory headless and in tests.
    pub secrets: Option<Arc<dyn SecretStore>>,
    /// What a text field edits when the dialog has just closed.
    pub scratch: rune::TextEdit,
    generation: u64,
    seen: u64,
}

impl State {
    pub fn changed(&mut self) {
        self.generation += 1;
    }
}

/// The store "Save to keychain" uses, built on first use.
pub fn secret_store(s: &mut AppState) -> Arc<dyn SecretStore> {
    s.cloud_postgres
        .secrets
        .get_or_insert_with(|| store_from_env(rune::is_headless() || cfg!(test)))
        .clone()
}

/// `Ok` when the credentials can write (an API key, or not known yet: chctl decides).
pub fn can_write(s: &AppState) -> Result<(), &'static str> {
    match s.cloud_auth.write_ability() {
        WriteAbility::NeedsApiKey | WriteAbility::SignedOut => Err(NEEDS_KEY),
        WriteAbility::Yes | WriteAbility::Unknown => Ok(()),
    }
}

/// The selected Cloud Postgres service, whichever feature selected it.
pub fn selected(s: &AppState) -> Option<TargetId> {
    let Selection::Item { id, .. } = &s.shell.selection else {
        return None;
    };
    let id = TargetId::from_key(id)?;
    (matches!(id, TargetId::CloudPostgres { .. }) && s.inventory.store.get(&id).is_some())
        .then_some(id)
}

/// Selects `id` in the sidebar.
pub fn select(s: &mut AppState, id: &TargetId) {
    s.shell.selection = Selection::Item {
        feature: FEATURE_ID,
        id: id.key(),
    };
}

fn reveal_slot(s: &mut AppState) -> &mut Option<SecretReveal> {
    &mut s.cloud_postgres.reveal
}

fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    s.cloud_postgres.now = now;
    let mut changed = source::sync(s);
    changed |= create::land(s, now);
    changed |= actions::land_reset(s);
    if let Some(r) = s.cloud_postgres.reveal.as_mut() {
        changed |= r.poll();
    }
    changed |= actions::follow(s, now);
    changed |= page::poll(s, now, tx);
    if changed {
        // A create or a confirm may have started a job: let it tick this frame.
        tx.wake_after(std::time::Duration::ZERO);
    }
    let st = &mut s.cloud_postgres;
    let moved = st.generation != st.seen;
    st.seen = st.generation;
    changed || moved
}

fn overlays(s: &AppState, cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    if let Some(d) = &s.cloud_postgres.create
        && !s.cloud_auth.key.open
    {
        create::overlay(s, d, cx, vcx);
    }
    if let Some(r) = &s.cloud_postgres.reveal {
        secret_reveal::overlay(r, reveal_slot, vcx);
    }
}

#[cfg(test)]
mod org_tests;
#[cfg(test)]
mod tests;
