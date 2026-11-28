//! `remotes` (WB-021): self-hosted ClickHouse servers registered by host, ports, TLS and user,
//! with the password in the keychain (WB-048), a Test connection, and a live health probe.
//!
//! - The registry is `remotes.toml` on the app's store (WB-007: `$WB_HOME`, else
//!   `~/.clickhouse/workbench/`; memory when headless without `WB_HOME`), read on the first `poll`
//!   and again on focus when its bytes changed (hand edits are fine). A file that doesn't parse
//!   keeps the registry as it was, shows a toast with the line and column, and is never
//!   overwritten. CHG-03 will move the registry into clickhousectl.
//! - Each remote is a `Target` in the inventory (`Scope::Remote(id)`), so the palette, the query
//!   tab and WB-022's env tags see it. Its status comes from the probe ([`probe`], WB-021's
//!   table in `wb_core::remotes::status_for`).
//! - Probes: every 30 s while the window is visible, backoff 30 → 300 s, at most four in
//!   flight, all on focus, paused while hidden (`wb_core::remotes::ProbeScheduler`). Retry
//!   probes now.
//! - Sidebar ([`sidebar`]): "Remote · <group>" per group, rows by name; "Register a
//!   self-hosted server…" with no remotes; a row's context menu carries Edit, Retry and Delete. The dialog ([`dialog`]) adds, edits, tests and
//!   deletes.
//!
//! Keys: `remotes/section/<group>` (`…/add`), `remotes/row/<target key>` (`…/env`),
//! `remotes/empty`, `remotes/menu`, `remotes/inspector` (`…/edit`, `…/sql`), `remotes/retry`, `remotes/dialog`,
//! `remotes/dialog/{name,group,host,http-port,native-port,tls,ca,ca-choose,user,password,
//! no-password,env,database,test,test-result,save,delete,cancel,error}`, `remotes/delete-confirm`
//! (`…/ok`, `…/cancel`).

pub mod dialog;
pub mod form;
pub mod inspector;
pub mod probe;
pub mod scenes;
pub mod sidebar;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, SystemTime};

use rune::{Cx, Tx};
use uuid::Uuid;
use wb_core::persist::RawStore;
use wb_core::remotes::{ProbeScheduler, RemoteRegistry};
use wb_core::secrets::{CachedSecrets, store_from_env};
use wb_core::{Scope, TargetId, Update, Visibility};
use wb_query::error::QueryError;

use crate::action::Action;
use crate::feature::{Feature, Selection, SidebarSpec, ViewCtx};
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::state::AppState;

pub const FEATURE_ID: &str = "remotes";

pub static FEATURE: Feature = Feature {
    id: FEATURE_ID,
    // Remote (300), after Cloud.
    sidebar: Some(SidebarSpec {
        order: 300,
        sections: sidebar::sections,
    }),
    inspector: Some(inspector::inspect),
    overlays: Some(overlays),
    poll: Some(poll),
    ..Feature::NONE
};

/// `remotes.add`: the Register dialog.
pub static ADD: Action = Action {
    id: "remotes.add",
    title: "Register a self-hosted server…",
    section: "Remotes",
    keywords: &[
        "remote",
        "self-hosted",
        "on-prem",
        "kubernetes",
        "add",
        "server",
    ],
    run: |s, _| dialog::open_new(s, None),
    ..Action::BASE
};

/// `remotes.edit`: the dialog on the selected remote.
pub static EDIT: Action = Action {
    id: "remotes.edit",
    title: "Edit remote…",
    section: "Remotes",
    keywords: &["remote", "host", "password", "change"],
    enabled: |s| selected(s).map(|_| ()).ok_or("Select a remote first"),
    run: |s, _| {
        if let Some(id) = selected(s) {
            dialog::open_edit(s, id);
        }
    },
    ..Action::BASE
};

/// `remotes.retry`: probes the selected remote now.
pub static RETRY: Action = Action {
    id: "remotes.retry",
    title: "Retry remote",
    section: "Remotes",
    keywords: &["remote", "probe", "health", "reconnect"],
    enabled: |s| selected(s).map(|_| ()).ok_or("Select a remote first"),
    run: |s, tx| {
        if let Some(id) = selected(s) {
            retry(s, id);
            tx.wake_after(Duration::ZERO);
        }
    },
    ..Action::BASE
};

/// `remotes.delete`: asks, then forgets the selected remote (the server is not touched).
pub static DELETE: Action = Action {
    id: "remotes.delete",
    title: "Delete remote…",
    section: "Remotes",
    keywords: &["remote", "remove", "forget", "unregister"],
    destructive: true,
    enabled: |s| selected(s).map(|_| ()).ok_or("Select a remote first"),
    run: |s, _| {
        if let Some(id) = selected(s) {
            s.remotes.confirm_delete = Some(id);
            s.remotes.changed();
        }
    },
    ..Action::BASE
};

/// The selected remote, whichever feature selected it (a row, the palette's `@`).
pub fn selected(s: &AppState) -> Option<Uuid> {
    let Selection::Item { id, .. } = &s.shell.selection else {
        return None;
    };
    match TargetId::from_key(id)? {
        TargetId::Remote { id } if s.remotes.registry.by_id(id).is_some() => Some(id),
        _ => None,
    }
}

/// What workers send back.
pub enum Msg {
    Probe {
        id: Uuid,
        result: Result<probe::ProbeOk, QueryError>,
    },
    Test {
        run_id: u64,
        result: Result<probe::ProbeOk, QueryError>,
    },
    /// A keychain write for a save finished.
    Saved {
        remote: Box<wb_core::remotes::RemoteTarget>,
        result: Result<(), wb_core::secrets::SecretError>,
    },
}

/// `AppState::remotes`.
pub struct State {
    pub registry: RemoteRegistry,
    pub probes: ProbeScheduler,
    /// Where the registry is saved; set on the first `poll` (or by [`State::use_store`]).
    store: Option<Arc<dyn RawStore>>,
    loaded: bool,
    /// Passwords: the keychain in a window, memory when headless and in tests.
    pub secrets: Option<Arc<CachedSecrets>>,
    /// How probes connect ([`probe::http_connector`]; tests swap it).
    pub connector: probe::Connector,
    /// The worker runtime for tests; the window's otherwise.
    pub exec: Option<tokio::runtime::Handle>,
    /// A fixed wall clock (scenes, tests); `None` reads the system clock.
    pub clock: Option<SystemTime>,
    pub tx: mpsc::Sender<Msg>,
    rx: mpsc::Receiver<Msg>,
    pub dialog: Option<dialog::Form>,
    /// What a field's accessor edits when the dialog has just closed.
    pub scratch: rune::TextEdit,
    pub scratch_combo: rune_kit::ComboboxState,
    /// The open row context menu: on this remote, at the pointer.
    pub menu: Option<(Uuid, rune::PointerPress)>,
    /// The remote whose delete is being confirmed.
    pub confirm_delete: Option<Uuid>,
    /// Collapsed sections, by group.
    pub collapsed: BTreeSet<String>,
    /// Whether the empty "Remote" section has been expanded by the user (collapsed by default).
    pub empty_expanded: bool,
    /// Remotes put in the inventory, to take back out when deleted.
    synced: BTreeSet<Uuid>,
    /// `(registry generation, probe changes)` last handed to the inventory.
    synced_at: Option<(u64, u64)>,
    probe_changes: u64,
    last_visibility: Option<Visibility>,
    generation: u64,
    seen: u64,
}

impl Default for State {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        State {
            registry: RemoteRegistry::default(),
            probes: ProbeScheduler::default(),
            store: None,
            loaded: false,
            secrets: None,
            connector: probe::http_connector(),
            exec: None,
            clock: None,
            tx,
            rx,
            dialog: None,
            scratch: rune::TextEdit::new(""),
            scratch_combo: rune_kit::ComboboxState::default(),
            menu: None,
            confirm_delete: None,
            collapsed: BTreeSet::new(),
            empty_expanded: false,
            synced: BTreeSet::new(),
            synced_at: None,
            probe_changes: 0,
            last_visibility: None,
            generation: 0,
            seen: 0,
        }
    }
}

impl State {
    /// Something this feature draws changed.
    pub fn changed(&mut self) {
        self.generation += 1;
    }

    /// Keeps the registry on `store`, loading it now (scenes and tests; the first `poll` uses the
    /// app's store otherwise). Returns the parse error, if any.
    pub fn use_store(&mut self, store: Arc<dyn RawStore>) -> Option<String> {
        self.store = Some(store);
        self.loaded = true;
        self.reload(true)
    }

    pub fn store(&self) -> Option<&Arc<dyn RawStore>> {
        self.store.as_ref()
    }

    /// Reads the file (`force`) or re-reads it if its bytes changed; watches every remote.
    fn reload(&mut self, force: bool) -> Option<String> {
        let store = self.store.clone()?;
        let result = if force {
            self.registry.load(store.as_ref())
        } else {
            self.registry.reload_if_changed(store.as_ref())
        };
        self.watch_all();
        self.changed();
        result.err().map(|e| e.to_string())
    }

    /// Probes exactly the registered remotes.
    fn watch_all(&mut self) {
        let ids: BTreeSet<Uuid> = self.registry.iter().map(|r| r.id).collect();
        let gone: Vec<Uuid> = self.probes.watched().filter(|i| !ids.contains(i)).collect();
        for id in gone {
            self.probes.unwatch(id);
        }
        for id in ids {
            self.probes.watch(id);
        }
    }
}

/// The wall clock: the fixed one in scenes and tests.
pub fn now(s: &AppState) -> SystemTime {
    s.remotes.clock.unwrap_or_else(SystemTime::now)
}

/// The password store, built on first use: the keychain in a window, memory headless and in tests.
pub fn secrets(s: &mut AppState) -> Arc<CachedSecrets> {
    s.remotes
        .secrets
        .get_or_insert_with(|| {
            Arc::new(CachedSecrets::new(store_from_env(
                rune::is_headless() || cfg!(test),
            )))
        })
        .clone()
}

/// Probe `id` now.
pub fn retry(s: &mut AppState, id: Uuid) {
    s.remotes.probes.retry(id);
    s.remotes.changed();
}

fn toast_parse_error(s: &mut AppState, e: String) {
    s.toasts.push(ToastSpec {
        key: "remotes-file".into(),
        title: "remotes.toml was not loaded".into(),
        body: Some(format!(
            "{e}. Workbench keeps the remotes it had and won't overwrite the file until it parses."
        )),
        kind: ToastKind::Failure,
        action: None,
    });
}

/// The `FEATURE` poll: load once, re-read on focus, follow visibility, land worker results,
/// start due probes, keep the inventory current, and wake for the next probe.
fn poll(s: &mut AppState, app_now: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    if !s.remotes.loaded {
        let store = s.store.store().clone();
        if let Some(e) = s.remotes.use_store(store) {
            toast_parse_error(s, e);
        }
        changed = true;
    }
    let v = s.inventory.scheduler.visibility();
    if s.remotes.last_visibility != Some(v) {
        let refocused = v == Visibility::Focused && s.remotes.last_visibility.is_some();
        s.remotes.last_visibility = Some(v);
        if refocused && let Some(e) = s.remotes.reload(false) {
            toast_parse_error(s, e);
        }
        changed |= probe::follow_visibility(&mut s.remotes, v);
    }
    changed |= land(s);
    changed |= dialog::poll(s);
    if probe::start_due(s) {
        changed = true;
    }
    changed |= sync_inventory(s, app_now);
    if let Some(d) = s.remotes.probes.next_wake(now(s))
        && probe_runtime(s)
    {
        tx.wake_after(d);
    }
    let st = &mut s.remotes;
    let moved = st.generation != st.seen;
    st.seen = st.generation;
    changed || moved
}

fn probe_runtime(s: &AppState) -> bool {
    s.remotes.exec.is_some() || s.services.runtime_handle().is_some()
}

/// Lands what the workers sent.
fn land(s: &mut AppState) -> bool {
    let msgs: Vec<Msg> = s.remotes.rx.try_iter().collect();
    if msgs.is_empty() {
        return false;
    }
    let at = now(s);
    for m in msgs {
        match m {
            Msg::Probe { id, result } => {
                if probe::land(&mut s.remotes, id, result, at) {
                    s.remotes.probe_changes += 1;
                }
            }
            Msg::Test { run_id, result } => dialog::land_test(s, run_id, result),
            Msg::Saved { remote, result } => dialog::land_saved(s, *remote, result),
        }
    }
    s.remotes.changed();
    true
}

/// Puts every remote in the inventory with its probe status, and takes deleted ones out.
fn sync_inventory(s: &mut AppState, at: f64) -> bool {
    let stamp = (s.remotes.registry.generation(), s.remotes.probe_changes);
    if s.remotes.synced_at == Some(stamp) {
        return false;
    }
    s.remotes.synced_at = Some(stamp);
    let mut changed = false;
    let ids: BTreeSet<Uuid> = s.remotes.registry.iter().map(|r| r.id).collect();
    for r in s.remotes.registry.iter() {
        let t = r.to_target(s.remotes.probes.health(r.id), at);
        let u = Update {
            scope: Scope::Remote(r.id),
            targets: vec![t],
            at,
        };
        changed |= !s.inventory.store.apply(u).is_empty();
    }
    let gone: Vec<Uuid> = s.remotes.synced.difference(&ids).copied().collect();
    for id in gone {
        let u = Update {
            scope: Scope::Remote(id),
            targets: Vec::new(),
            at,
        };
        changed |= !s.inventory.store.apply(u).is_empty();
    }
    s.remotes.synced = ids;
    changed
}

/// Forgets `id`: its file entry, keychain entries (off the UI thread when a window runs) and
/// env tag. The server is not touched.
pub fn delete(s: &mut AppState, id: Uuid) {
    let Some(store) = s.remotes.store.clone() else {
        return;
    };
    let removed = match s.remotes.registry.delete(id, store.as_ref()) {
        Ok(r) => r,
        Err(e) => {
            s.toasts.push(ToastSpec {
                key: "remotes-delete".into(),
                title: "Remote not deleted".into(),
                body: Some(e.to_string()),
                kind: ToastKind::Failure,
                action: None,
            });
            return;
        }
    };
    let tid = removed.target_id();
    let secrets = secrets(s);
    let forget = move || {
        use wb_core::remotes::Passwords;
        if let Err(e) = secrets.forget(&tid) {
            log::warn!("remotes: keychain entries not removed: {e}");
        }
    };
    match probe_exec(s) {
        Some(h) => {
            h.spawn_blocking(forget);
        }
        None => forget(),
    }
    // Its env tag goes too (never overwriting an env-tags.toml that didn't parse).
    let tid = removed.target_id();
    if s.env_tags.tags.get(&tid).is_some() || s.env_tags.tags.unrecognised(&tid).is_some() {
        s.env_tags.tags.clear(&tid);
        if s.env_tags.error.is_none() {
            s.env_tags.tags.save_to(s.store.store().as_ref());
        }
    }
    s.remotes.probes.unwatch(id);
    if matches!(&s.shell.selection, Selection::Item { id: k, .. } if *k == tid.key()) {
        s.shell.selection = Selection::None;
    }
    s.remotes.confirm_delete = None;
    s.remotes.dialog = None;
    s.remotes.changed();
    s.toasts.push(ToastSpec {
        key: "remotes-delete".into(),
        title: format!("Removed {}", removed.name),
        body: Some("Its saved password is gone too. The server was not touched.".into()),
        kind: ToastKind::Success,
        action: None,
    });
}

/// The runtime keychain work runs on (`None`: run it inline, as headless runs and tests do).
pub(crate) fn probe_exec(s: &AppState) -> Option<tokio::runtime::Handle> {
    s.remotes
        .exec
        .clone()
        .or_else(|| s.services.runtime_handle())
}

fn overlays(s: &AppState, _cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    sidebar::menu_overlay(s, vcx);
    dialog::overlay(s, vcx);
    dialog::delete_overlay(s, vcx);
}

#[cfg(test)]
mod tests;
