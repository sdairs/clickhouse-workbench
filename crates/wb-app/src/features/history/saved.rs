//! The Saved side pane (`history/saved/…`): a Cloud service's saved queries through
//! `clickhousectl cloud saved-query` (03-chctl-contract "Cloud"), run in WB-016's `cloud_cwd()`.
//!
//! - **List**: `list SERVICE --org-id O --limit 100 --json`, following `nextCursor` with
//!   `--cursor` until it is absent; cached per service for 60 s, Refresh re-reads it.
//! - **Open**: `get` → a new tab titled `★ <name>` on the service with its database, SQL and
//!   parameter defaults ([`super::params::prefill`]).
//! - **Save / Update / Delete**: a dialog, then `create` / `update` (SQL on stdin, every
//!   `--param`), or a confirm, then `delete`. Writes need an API key (WB-016's write ability):
//!   under OAuth the buttons are disabled with [`READ_ONLY`]. Exit 4 goes to WB-016's sign-in
//!   flow; other errors show the envelope's message, details and guidance. Never retried.
//!
//! Keys: `history/saved/pane`, `history/saved/list`, `history/saved/row/<id>` (+ `/open`,
//! `/delete`), `history/saved/refresh`, `history/saved/save`, `history/saved/readonly`,
//! `history/saved/use-key`, `history/saved/list-error`, `history/saved/retry`,
//! `history/saved/state`, `history/saved/error`, `history/saved/dialog` (+ `/name`, `/database`,
//! `/sql`, `/params`, `/error`, `/cancel`, `/submit`), `history/saved/confirm-delete` (+
//! `/cancel`, `/confirm`).

use std::collections::{BTreeMap, HashMap, HashSet};

use rune::TextEdit;
use wb_chctl::models::saved_query::{
    self as sq, SavedQuery, SavedQueryItem, SavedQueryPage, SavedQueryWrite,
};
use wb_chctl::{ChctlError, Output};
use wb_core::TargetId;

use crate::features::cloud_auth::status::{Backend, Call};
use crate::features::cloud_auth::{self, WriteAbility};
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::shell::TabId;

pub use super::saved_view::{overlays, view};
use crate::state::AppState;

/// A cached list is re-read after this long (seconds).
pub const CACHE_SECS: f64 = 60.0;
/// Shown while writes can't run (signed in with OAuth).
pub const READ_ONLY: &str = "Saved-query writes need an API key; OAuth is read-only";

/// The saved query a tab holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedRef {
    pub org: String,
    pub service: String,
    pub id: String,
    pub name: String,
}

/// A chctl error as the pane shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ErrorView {
    pub message: String,
    pub details: Option<String>,
    /// Guidance messages and commands, as text.
    pub guidance: Vec<String>,
}

impl ErrorView {
    pub fn of(e: &ChctlError) -> ErrorView {
        let mut v = ErrorView {
            message: match e {
                ChctlError::Runtime { message, .. } | ChctlError::AuthRequired { message, .. } => {
                    message.clone()
                }
                other => other.to_string(),
            },
            ..ErrorView::default()
        };
        if let Some(env) = e.envelope() {
            // chctl's network failure says only "HTTP request failed"; the reason is the last
            // part of its details ("… : connection refused (os error 61)") (FU-16 item 14).
            if let (ChctlError::Runtime { code, .. }, Some(d)) = (e, env.details.as_deref())
                && code == "network_error"
            {
                let reason = d.rsplit(": ").next().unwrap_or(d).trim();
                if !reason.is_empty() {
                    v.message = format!("Couldn't reach the Cloud API: {reason}");
                }
            }
            v.details = env.details;
            v.guidance = env
                .guidance
                .into_iter()
                .filter_map(|g| match (g.message, g.command) {
                    (Some(m), Some(c)) => Some(format!("{m}: {c}")),
                    (m, c) => m.or(c),
                })
                .collect();
        }
        v
    }
}

/// One service's list.
#[derive(Clone, Debug, PartialEq)]
pub enum ListState {
    Loading,
    Ready { items: Vec<SavedQueryItem>, at: f64 },
    Failed(ErrorView),
}

/// A list being read, page by page.
pub struct Fetch {
    pub org: String,
    pub service: String,
    pub items: Vec<SavedQueryItem>,
    /// Cursors already followed: an empty or repeated `nextCursor` fails the list (as chctl does).
    pub seen: HashSet<String>,
    pub call: Call,
}

/// A write in flight.
pub enum Write {
    Create {
        tab: TabId,
        org: String,
        service: String,
    },
    Update {
        tab: TabId,
        org: String,
        service: String,
    },
    Delete(SavedRef),
}

/// The Save / Update dialog.
pub struct SaveDialog {
    pub tab: TabId,
    pub org: String,
    pub service: String,
    pub service_name: String,
    pub name: TextEdit,
    pub database: TextEdit,
    pub sql: String,
    pub params: BTreeMap<String, String>,
    /// Updating this saved query, else creating one.
    pub update: Option<SavedRef>,
    pub error: Option<ErrorView>,
}

#[derive(Default)]
pub struct SavedState {
    pub backend: Option<Backend>,
    /// By service id.
    pub lists: HashMap<String, ListState>,
    pub fetch: Option<Fetch>,
    pub get: Option<(String, String, Call)>,
    pub write: Option<(Write, Call)>,
    pub dialog: Option<SaveDialog>,
    pub confirm_delete: Option<SavedRef>,
    /// The saved query each tab holds.
    pub refs: HashMap<TabId, SavedRef>,
    /// The selected row.
    pub cursor: Option<String>,
    /// The last open or delete error, in the pane.
    pub error: Option<ErrorView>,
    /// The error envelopes' Details are expanded.
    pub details_open: bool,
    pub now: f64,
}

/// The tab's Cloud service: `(org, service id)`.
pub fn service_of(s: &AppState, tab: TabId) -> Option<(String, String)> {
    match s.query.tabs.get(&tab)?.target.as_ref()? {
        TargetId::CloudService { org, id } => Some((org.clone(), id.clone())),
        _ => None,
    }
}

pub(super) fn service_name(s: &AppState, org: &str, service: &str) -> String {
    let id = TargetId::CloudService {
        org: org.to_owned(),
        id: service.to_owned(),
    };
    s.inventory
        .store
        .get(&id)
        .map_or_else(|| "this service".to_owned(), |t| t.display_name.clone())
}

/// Why writes can't run now, if they can't.
pub fn write_block(s: &AppState) -> Option<&'static str> {
    match s.cloud_auth.write_ability() {
        WriteAbility::NeedsApiKey => Some(READ_ONLY),
        WriteAbility::SignedOut => {
            Some("Sign in to ClickHouse Cloud with an API key to save queries")
        }
        WriteAbility::Yes | WriteAbility::Unknown => None,
    }
}

/// `history.save_to_cloud`'s predicate.
pub fn can_save(s: &AppState) -> Result<(), &'static str> {
    let tab = crate::features::query::active(s).ok_or("no query tab is active")?;
    service_of(s, tab).ok_or("the tab's target is not a ClickHouse Cloud service")?;
    match write_block(s) {
        Some(why) => Err(why),
        None => Ok(()),
    }
}

/// The title a tab holding a saved query shows (`★ <name>`).
pub fn title(s: &AppState, tab: TabId) -> Option<String> {
    s.history
        .saved
        .refs
        .get(&tab)
        .map(|r| format!("★ {}", r.name))
}

/// "Save to Cloud…" / "Update …": opens the dialog for the active tab.
pub fn open_dialog(s: &mut AppState) {
    let Some(tab) = crate::features::query::active(s) else {
        return;
    };
    let Some((org, service)) = service_of(s, tab) else {
        return;
    };
    let Some(t) = s.query.tabs.get(&tab) else {
        return;
    };
    let (a, b) = t.edit.range();
    let sql = if a < b {
        t.edit.text[a..b].to_owned()
    } else {
        t.edit.text.clone()
    };
    let database = t.database.clone().unwrap_or_else(|| "default".to_owned());
    let update = s.history.saved.refs.get(&tab).cloned();
    let name = update.as_ref().map(|r| r.name.clone()).unwrap_or_default();
    let mut name = TextEdit::new(&name);
    name.focused = true;
    s.history.saved.dialog = Some(SaveDialog {
        tab,
        service_name: service_name(s, &org, &service),
        org,
        service,
        name,
        database: TextEdit::new(&database),
        sql,
        params: super::params::values(s, tab),
        update,
        error: None,
    });
}

fn cwd(s: &AppState) -> Option<std::path::PathBuf> {
    cloud_auth::cloud_cwd(s)
}

fn backend(s: &mut AppState) -> bool {
    if s.history.saved.backend.is_none() {
        s.history.saved.backend = crate::features::cloud_auth::status::backend(s);
    }
    s.history.saved.backend.is_some()
}

fn run(s: &AppState, inv: wb_chctl::Invocation) -> Option<Call> {
    s.history.saved.backend.as_ref().map(|b| b.run(inv))
}

/// Starts reading `service`'s list (dropping any read in flight).
pub fn refresh(s: &mut AppState, org: &str, service: &str) {
    if !backend(s) {
        return;
    }
    let inv = sq::list(service, org, None, cwd(s));
    let Some(call) = run(s, inv) else {
        return;
    };
    s.history
        .saved
        .lists
        .insert(service.to_owned(), ListState::Loading);
    s.history.saved.fetch = Some(Fetch {
        org: org.to_owned(),
        service: service.to_owned(),
        items: Vec::new(),
        seen: HashSet::new(),
        call,
    });
}

/// Opens saved query `id` in a new tab (after `get`).
pub fn open(s: &mut AppState, org: &str, service: &str, id: &str) {
    if !backend(s) {
        return;
    }
    let inv = sq::get(service, id, org, cwd(s));
    if let Some(call) = run(s, inv) {
        s.history.saved.get = Some((org.to_owned(), service.to_owned(), call));
        s.history.saved.error = None;
    }
}

/// Runs the dialog's create or update.
pub fn submit(s: &mut AppState) {
    if write_block(s).is_some() || s.history.saved.write.is_some() || !backend(s) {
        return;
    }
    let Some(d) = s.history.saved.dialog.as_ref() else {
        return;
    };
    let w = SavedQueryWrite {
        name: d.name.text.trim().to_owned(),
        database: d.database.text.trim().to_owned(),
        sql: d.sql.clone(),
        parameters: d.params.clone(),
    };
    if w.name.is_empty() || w.database.is_empty() {
        return;
    }
    let (org, service, tab) = (d.org.clone(), d.service.clone(), d.tab);
    let (inv, kind) = match &d.update {
        Some(r) => (
            sq::update(&service, &r.id, &org, &w, cwd(s)),
            Write::Update {
                tab,
                org: org.clone(),
                service: service.clone(),
            },
        ),
        None => (
            sq::create(&service, &org, &w, cwd(s)),
            Write::Create {
                tab,
                org: org.clone(),
                service: service.clone(),
            },
        ),
    };
    if let Some(call) = run(s, inv) {
        s.history.saved.write = Some((kind, call));
    }
}

pub(super) fn delete(s: &mut AppState, r: SavedRef) {
    if write_block(s).is_some() || s.history.saved.write.is_some() || !backend(s) {
        return;
    }
    let inv = sq::delete(&r.service, &r.id, &r.org, cwd(s));
    if let Some(call) = run(s, inv) {
        s.history.saved.write = Some((Write::Delete(r), call));
    }
}

fn decode<T: serde::de::DeserializeOwned>(r: Result<Output, ChctlError>) -> Result<T, ChctlError> {
    r.and_then(|o| wb_chctl::decode(&o.stdout))
}

/// Exit 4 goes to WB-016's flow; true when it was one.
fn auth(s: &mut AppState, e: &ChctlError, mutating: bool) -> bool {
    if let ChctlError::AuthRequired { message, .. } = e {
        cloud_auth::on_auth_required(s, mutating, message.clone());
        return true;
    }
    false
}

/// Lands calls and starts the reads the shown pane needs. True when anything shown changed.
pub fn poll(s: &mut AppState, now: f64) -> bool {
    s.history.saved.now = now;
    s.history
        .saved
        .refs
        .retain(|t, _| s.shell.tabs.contains(*t));
    let mut changed = false;
    // An inline backend answers at once: a few rounds settle pagination in one poll.
    for _ in 0..8 {
        let landed = land_fetch(s) | land_get(s) | land_write(s);
        changed |= landed;
        if !landed {
            break;
        }
    }
    if let Some(tab) = crate::features::query::active(s)
        && super::shows(s, tab, super::SAVED_PANE_ID)
        && let Some((org, service)) = service_of(s, tab)
    {
        let stale = match s.history.saved.lists.get(&service) {
            None => true,
            Some(ListState::Ready { at, .. }) => now - at > CACHE_SECS,
            Some(_) => false,
        };
        let busy = s
            .history
            .saved
            .fetch
            .as_ref()
            .is_some_and(|f| f.service == service);
        if stale && !busy {
            refresh(s, &org, &service);
            changed = true;
            changed |= land_fetch(s);
            for _ in 0..8 {
                if !land_fetch(s) {
                    break;
                }
            }
        }
    }
    changed
}

fn land_fetch(s: &mut AppState) -> bool {
    let Some(f) = s.history.saved.fetch.as_mut() else {
        return false;
    };
    let Some(r) = f.call.take() else {
        return false;
    };
    let Some(mut f) = s.history.saved.fetch.take() else {
        return false;
    };
    let failed = |message: &str| {
        ListState::Failed(ErrorView {
            message: message.to_owned(),
            ..ErrorView::default()
        })
    };
    let state = match decode::<SavedQueryPage>(r) {
        Ok(page) => {
            f.items.extend(page.result);
            match page.next_cursor {
                None => Some(ListState::Ready {
                    items: std::mem::take(&mut f.items),
                    at: s.history.saved.now,
                }),
                Some(c) if c.is_empty() || !f.seen.insert(c.clone()) => Some(failed(
                    "The saved-query list returned an empty or repeated cursor",
                )),
                Some(c) => {
                    let inv = sq::list(&f.service, &f.org, Some(&c), cwd(s));
                    match run(s, inv) {
                        Some(call) => {
                            f.call = call;
                            None
                        }
                        None => Some(failed("The saved-query list could not be read further")),
                    }
                }
            }
        }
        Err(e) => {
            auth(s, &e, false);
            Some(ListState::Failed(ErrorView::of(&e)))
        }
    };
    match state {
        Some(state) => {
            s.history.saved.lists.insert(f.service, state);
        }
        None => s.history.saved.fetch = Some(f),
    }
    true
}

fn land_get(s: &mut AppState) -> bool {
    let Some((_, _, call)) = s.history.saved.get.as_mut() else {
        return false;
    };
    let Some(r) = call.take() else {
        return false;
    };
    let Some((org, service, _)) = s.history.saved.get.take() else {
        return false;
    };
    match decode::<SavedQuery>(r) {
        Ok(q) => {
            let target = TargetId::CloudService {
                org: org.clone(),
                id: service.clone(),
            };
            let tab = super::open_sql(s, target, q.database.clone(), &q.sql);
            super::params::prefill(s, tab, &q.parameters);
            s.history.saved.refs.insert(
                tab,
                SavedRef {
                    org,
                    service,
                    id: q.id,
                    name: q.name,
                },
            );
        }
        Err(e) => {
            if !auth(s, &e, false) {
                s.history.saved.error = Some(ErrorView::of(&e));
            }
        }
    }
    true
}

fn land_write(s: &mut AppState) -> bool {
    let Some((_, call)) = s.history.saved.write.as_mut() else {
        return false;
    };
    let Some(r) = call.take() else {
        return false;
    };
    let Some((w, _)) = s.history.saved.write.take() else {
        return false;
    };
    match w {
        Write::Create { tab, org, service } | Write::Update { tab, org, service } => {
            match decode::<SavedQuery>(r) {
                Ok(q) => {
                    let name = service_name(s, &org, &service);
                    s.toasts.push(ToastSpec {
                        key: "history-saved".into(),
                        title: format!("Saved “{}” to {name}", q.name),
                        body: None,
                        kind: ToastKind::Success,
                        action: None,
                    });
                    s.history.saved.refs.insert(
                        tab,
                        SavedRef {
                            org,
                            service: service.clone(),
                            id: q.id,
                            name: q.name,
                        },
                    );
                    s.history.saved.lists.remove(&service);
                    s.history.saved.dialog = None;
                }
                Err(e) => {
                    let auth4 = auth(s, &e, true);
                    if let Some(d) = s.history.saved.dialog.as_mut() {
                        d.error = Some(ErrorView::of(&e));
                    }
                    if auth4 && write_block(s).is_some() {
                        s.history.saved.dialog = None;
                    }
                }
            }
        }
        Write::Delete(rf) => match r {
            Ok(_) => {
                s.toasts.push(ToastSpec {
                    key: "history-saved-deleted".into(),
                    title: format!("Deleted saved query “{}”", rf.name),
                    body: None,
                    kind: ToastKind::Success,
                    action: None,
                });
                s.history.saved.refs.retain(|_, r| r.id != rf.id);
                s.history.saved.lists.remove(&rf.service);
                s.history.saved.cursor = None;
            }
            Err(e) => {
                if !auth(s, &e, true) {
                    s.history.saved.error = Some(ErrorView::of(&e));
                }
            }
        },
    }
    true
}
