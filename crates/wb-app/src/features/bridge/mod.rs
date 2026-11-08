//! `bridge` (WB-044): the context bridge in the app — it starts `wb_bridge::BridgeServer` on
//! the worker runtime, publishes the context snapshot, drains the agents' UI actions, writes the
//! opt-in context file, and draws the "Agent bridge" settings tab.
//!
//! - **Start**: on the first `poll` after `on_ready` started the runtime (never headless), at
//!   `<WB_HOME>/bridge.sock` (`wb_core::persist::Paths`: `$WB_HOME`, else
//!   `~/.clickhouse/workbench`). A socket another instance answers on leaves this one without a
//!   bridge, which the settings tab says (`bridge/status`).
//! - **Snapshot**: [`publish::fingerprint`] every poll, [`publish::build`] when it moved, at most
//!   every [`PUBLISH_EVERY`] s (a change inside the throttle goes out with the next frame; the
//!   publisher never schedules frames), sent on a `watch` channel.
//! - **Actions**: [`drain`] lands each `ActionRequest` on the UI thread: open a query tab (never
//!   run), focus a target, show a target's Lineage tab (WB-035), a text diff tab; a toast with
//!   Undo. Keyboard focus stays where it was (the terminal keeps it).
//! - **Sessions**: WB-045 mints a token per terminal session with [`State::sessions`]
//!   (`SessionTokens::mint`), sets its label, and revokes it when the session closes.
//!
//! Keys: `bridge/settings`, `bridge/status`, `bridge/socket`, `bridge/sessions`,
//! `bridge/sessions-empty`, `bridge/session/<id>`, `bridge/prod-rows/<id>`,
//! `bridge/context-file`, `bridge/diff/<tab>`; toasts are `toast/bridge-<n>`.

pub mod diff;
pub mod drain;
pub mod provider;
pub mod publish;
pub mod scenes;
pub mod settings;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rune::Tx;
use tokio::sync::{mpsc, watch};
use wb_bridge::context_file::{self, Debounce};
use wb_bridge::{ActionRequest, BridgeServer, ContextSnapshot, SessionTokens, StartError};

use crate::action::Action;
use crate::feature::{Feature, TabSpec};
use crate::shell::TabId;
use crate::state::AppState;

pub use drain::Undo;
pub use provider::AppProvider;

/// Seconds between snapshot publishes, at least.
pub const PUBLISH_EVERY: f64 = 0.1;

pub static FEATURE: Feature = Feature {
    id: "bridge",
    tabs: &[
        TabSpec {
            kind: settings::KIND,
            singleton: true,
            title: settings::title,
            view: settings::view,
            save: settings::save,
            restore: settings::restore,
            close: settings::close,
        },
        TabSpec {
            kind: diff::KIND,
            singleton: false,
            title: diff::title,
            view: diff::view,
            save: diff::save,
            restore: diff::restore,
            close: diff::close,
        },
    ],
    poll: Some(poll),
    ..Feature::NONE
};

/// `bridge.settings`: the Agent bridge tab.
pub static SETTINGS: Action = Action {
    id: "bridge.settings",
    title: "Agent bridge settings",
    section: "Agents",
    keywords: &["mcp", "agent", "context", "socket", "claude", "codex"],
    run: |s, _| open_settings(s),
    ..Action::BASE
};

/// `bridge.context-file`: turns the active project's agent context file on or off.
pub static CONTEXT_FILE: Action = Action {
    id: "bridge.context-file",
    title: "Write agent context file",
    section: "Agents",
    keywords: &["context.md", "agent", "mcp"],
    enabled: crate::features::projects::require_project,
    run: |s, _| {
        if let Some(p) = s.projects.projects.active().map(|p| p.path.clone()) {
            let on = !s.bridge.context_file_on(&p);
            set_context_file(s, &p, on);
        }
    },
    ..Action::BASE
};

/// `bridge.undo`: undoes the last agent action (the toast's Undo).
pub static UNDO: Action = Action {
    id: "bridge.undo",
    title: "Undo the last agent action",
    section: "Agents",
    keywords: &["agent", "bridge"],
    enabled: |s| {
        s.bridge
            .undo
            .as_ref()
            .map(|_| ())
            .ok_or("No agent action to undo")
    },
    run: |s, _| drain::undo(s),
    ..Action::BASE
};

/// Whether the bridge is serving.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Status {
    /// Not started: headless runs, tests, before the runtime.
    #[default]
    Off,
    Starting,
    Listening(PathBuf),
    /// Another instance answers on the socket.
    Conflict(PathBuf),
    Error(String),
}

/// `AppState::bridge`.
pub struct State {
    pub status: Status,
    /// The socket it serves on (or tried to).
    pub socket: Option<PathBuf>,
    /// The live terminal sessions' tokens (WB-045 mints and revokes them).
    pub sessions: SessionTokens,
    snap_tx: watch::Sender<Arc<ContextSnapshot>>,
    pub(crate) actions_tx: mpsc::Sender<ActionRequest>,
    actions_rx: mpsc::Receiver<ActionRequest>,
    pub provider: Arc<AppProvider>,
    server: Option<BridgeServer>,
    starting: Option<std::sync::mpsc::Receiver<Result<BridgeServer, StartError>>>,
    fingerprint: Option<u64>,
    /// The lineage graphs last handed to the provider: (target, generation) per cached graph.
    lineage_seen: Vec<(wb_core::TargetId, u64)>,
    last_publish: f64,
    pub undo: Option<Undo>,
    /// Projects whose context file is on, with their rewrite clock.
    context_files: BTreeMap<PathBuf, Debounce>,
    /// The text last written per project, so an unchanged snapshot doesn't rewrite it.
    context_written: BTreeMap<PathBuf, String>,
    pub context_error: Option<String>,
    sessions_seen: u64,
    pub diffs: HashMap<TabId, diff::DiffTab>,
    pub(crate) toast_seq: u64,
    pub(crate) now: f64,
}

impl Default for State {
    fn default() -> Self {
        let (snap_tx, _) = watch::channel(Arc::new(ContextSnapshot::default()));
        let (actions_tx, actions_rx) = mpsc::channel(64);
        State {
            status: Status::Off,
            socket: None,
            sessions: SessionTokens::new(),
            snap_tx,
            actions_tx,
            actions_rx,
            provider: Arc::new(AppProvider::default()),
            server: None,
            starting: None,
            fingerprint: None,
            lineage_seen: Vec::new(),
            last_publish: f64::NEG_INFINITY,
            undo: None,
            context_files: BTreeMap::new(),
            context_written: BTreeMap::new(),
            context_error: None,
            sessions_seen: 0,
            diffs: HashMap::new(),
            toast_seq: 0,
            now: 0.0,
        }
    }
}

impl State {
    /// The latest published snapshot.
    pub fn snapshot(&self) -> Arc<ContextSnapshot> {
        self.snap_tx.borrow().clone()
    }

    /// A receiver of every published snapshot (the server takes one).
    pub fn subscribe(&self) -> watch::Receiver<Arc<ContextSnapshot>> {
        self.snap_tx.subscribe()
    }

    pub fn context_file_on(&self, project: &Path) -> bool {
        self.context_files.contains_key(project)
    }

    /// The socket the app serves on (or would): `<root>/bridge.sock`.
    pub fn socket_path() -> Option<PathBuf> {
        wb_core::persist::Paths::from_env().map(|p| p.root.join(wb_bridge::SOCKET_NAME))
    }
}

pub fn open_settings(s: &mut AppState) {
    s.shell.tabs.open_as(settings::KIND, true);
    s.shell.sync();
}

/// Turns `project`'s context file on (written at the next poll) or off (deleted now).
pub fn set_context_file(s: &mut AppState, project: &Path, on: bool) {
    let fake = s.projects.projects.fs().is_fake();
    let b = &mut s.bridge;
    if on {
        let mut d = Debounce::default();
        // Due at once: the first write doesn't wait.
        d.changed(b.now - context_file::DEBOUNCE);
        b.context_files.insert(project.to_owned(), d);
    } else {
        b.context_files.remove(project);
        b.context_written.remove(project);
        if !fake && let Err(e) = context_file::remove(project) {
            b.context_error = Some(format!("could not delete the context file: {e}"));
        }
    }
    s.shell.generation += 1;
}

/// Retry after a failed start: back to off, so the next poll starts it again (FU-19).
pub fn retry(s: &mut AppState) {
    if matches!(s.bridge.status, Status::Error(_)) {
        s.bridge.status = Status::Off;
        s.bridge.socket = None;
    }
}

/// Starts the server on the worker runtime (once; never headless, never in unit tests).
fn maybe_start(s: &mut AppState) {
    // Unit tests build worker runtimes of their own: they never bind a socket (tests drive
    // `wb_bridge::BridgeServer` on temp dirs instead).
    if s.bridge.status != Status::Off || rune::is_headless() || cfg!(test) {
        return;
    }
    let Some(handle) = s.services.runtime_handle() else {
        return;
    };
    let Some(path) = State::socket_path() else {
        s.bridge.status = Status::Error("no HOME or WB_HOME to put the socket in".into());
        return;
    };
    s.bridge.status = Status::Starting;
    s.bridge.socket = Some(path.clone());
    let (tx, rx) = std::sync::mpsc::channel();
    let snap = s.bridge.subscribe();
    let provider: Arc<dyn wb_bridge::ContextProvider> = s.bridge.provider.clone();
    let ui = s.bridge.actions_tx.clone();
    let sessions = s.bridge.sessions.clone();
    let wake = crate::services::wake(&s.services);
    // The bridge's actions go through a forwarder that wakes the UI thread for each, so an
    // idle window drains them at once.
    let (actions, mut forward) = mpsc::channel::<ActionRequest>(64);
    let w = wake.clone();
    handle.spawn(async move {
        while let Some(r) = forward.recv().await {
            if ui.send(r).await.is_err() {
                return;
            }
            w();
        }
    });
    handle.spawn(async move {
        let r = BridgeServer::start(path, snap, provider, actions, sessions).await;
        let _ = tx.send(r);
        wake();
    });
    s.bridge.starting = Some(rx);
}

fn land_start(s: &mut AppState) -> bool {
    let Some(rx) = &s.bridge.starting else {
        return false;
    };
    let Ok(r) = rx.try_recv() else {
        return false;
    };
    s.bridge.starting = None;
    s.bridge.status = match r {
        Ok(server) => {
            let st = Status::Listening(server.path().to_owned());
            s.bridge.server = Some(server);
            st
        }
        Err(StartError::Owned(p)) => Status::Conflict(p),
        Err(e) => Status::Error(e.to_string()),
    };
    true
}

/// Publishes a new snapshot when the fingerprint moved and the throttle allows; true when one
/// went out that differs from the last.
pub fn publish_now(s: &mut AppState, now: f64) -> bool {
    sync_lineage(s);
    let fp = publish::fingerprint(s);
    if s.bridge.fingerprint == Some(fp) {
        return false;
    }
    let wait = s.bridge.last_publish + PUBLISH_EVERY - now;
    // Inside the throttle the next frame publishes it: the publisher never asks for frames
    // of its own, so an idle window (or one waiting on a query) stays idle (WB-052).
    if wait > 0.0 {
        return false;
    }
    s.bridge.fingerprint = Some(fp);
    s.bridge.last_publish = now;
    let snap = publish::build(s);
    s.bridge
        .provider
        .update(s.inventory.store.iter().cloned(), s.query.resolver.clone());
    let changed = !publish::same(&s.bridge.snap_tx.borrow(), &snap);
    if changed {
        s.bridge.snap_tx.send_replace(Arc::new(snap));
        for d in s.bridge.context_files.values_mut() {
            d.changed(now);
        }
    }
    changed
}

/// Hands WB-035's cached graphs to the provider when one landed or went (`get_lineage_summary`
/// reads them off the UI thread). Unthrottled: it copies `Arc`s only when a generation moved.
fn sync_lineage(s: &mut AppState) {
    let seen: Vec<_> = s
        .lineage
        .cache
        .iter()
        .filter_map(|(t, c)| c.data.as_ref().map(|d| (t.clone(), d.generation)))
        .collect();
    if seen == s.bridge.lineage_seen {
        return;
    }
    let graphs = s
        .lineage
        .cache
        .iter()
        .filter_map(|(t, c)| c.data.as_ref().map(|d| (t.clone(), d.graph.clone())))
        .collect();
    s.bridge.provider.set_lineage(graphs);
    s.bridge.lineage_seen = seen;
}

/// Rewrites due context files.
pub(crate) fn context_files(s: &mut AppState, now: f64, tx: Option<&mut Tx>) -> bool {
    let snap = s.bridge.snapshot();
    // Fake project folders (scenes, `WB_FAKE_CHCTL`) are not on disk: render, never write.
    let fake = s.projects.projects.fs().is_fake();
    let b = &mut s.bridge;
    let mut changed = false;
    let mut next: Option<f64> = None;
    for (project, d) in &mut b.context_files {
        if d.due(now) {
            d.written();
            let schema = wb_bridge::tools::targets::get_selected_target_of(&snap)
                .and_then(|t| wb_core::TargetId::from_key(&t.id))
                .and_then(|id| b.provider.cached_any(&id));
            let text = context_file::render(&snap, schema.as_ref());
            if b.context_written.get(project) == Some(&text) {
                continue;
            }
            if fake {
                b.context_written.insert(project.clone(), text);
                continue;
            }
            match context_file::write(project, &text) {
                Ok(()) => {
                    b.context_written.insert(project.clone(), text);
                    if b.context_error.take().is_some() {
                        changed = true;
                    }
                }
                Err(e) => {
                    b.context_error = Some(format!("could not write the context file: {e}"));
                    changed = true;
                }
            }
        } else if let Some(t) = d.deadline() {
            next = Some(next.map_or(t, |n: f64| n.min(t)));
        }
    }
    if let (Some(t), Some(tx)) = (next, tx) {
        tx.wake_after(Duration::from_secs_f64((t - now).max(0.0)));
    }
    changed
}

/// The `FEATURE` poll.
pub fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    s.bridge.now = now;
    maybe_start(s);
    let mut changed = land_start(s);
    publish_now(s, now);
    changed |= drain::drain(s, tx);
    changed |= context_files(s, now, Some(&mut *tx));
    let g = s.bridge.sessions.generation();
    if g != s.bridge.sessions_seen {
        s.bridge.sessions_seen = g;
        changed = true;
    }
    changed
}
