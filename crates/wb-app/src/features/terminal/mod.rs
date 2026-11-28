//! `terminal` (WB-041-B, WB-042): the dock's terminal tabs, each a memoized cell grid over a
//! `wb_term` session.
//!
//! The dock has one item, **Terminal**, which holds its own tab strip (`tabs`): one tab per
//! [`TerminalSession`], a `+` for the default profile and a menu of [`profiles`]. Each session
//! owns a [`TermView`] once started: a [`TermSession`] (the VT backend the PTY reader thread
//! feeds) plus the UI's copy of its viewport ([`GridSnapshot`]).
//!
//! - `dock::poll` takes the on-screen session's lock once per frame, copies only damaged rows
//!   and returns true only when a row, the selection, the scroll position or the exit changed;
//!   a cursor that only moved updates its `Live` rect without a commit. Sessions off screen are
//!   looked at no more than twice a second while they have new output (the tab's activity dot,
//!   bell badge and exit marker).
//! - `grid_view` draws each viewport row as one `rune::memo` keyed `terminal/row/<n>` on the
//!   row's version; the scrollback is never built.
//! - `input` converts Rune keys, pointer and wheel events into `wb_term::input` and owns
//!   selection and the clipboard; `links` (⌘-hover and ⌘-click), `find` (⌘F) and `close`
//!   (confirming before a running process is terminated) sit on top.
//! - `persist` keeps the tab list in `workspace.json`; restored tabs come back dormant.
//!
//! Element keys: `terminal/tabs`, `terminal/tab/<session-id>`, `terminal/tab/<session-id>/close`,
//! `terminal/tab/<session-id>/rename`, `terminal/new`, `terminal/new-menu`,
//! `terminal/profile/<profile-id>`, `terminal/find`, `terminal/find/input`, `terminal/find/count`,
//! `terminal/find/next`, `terminal/find/prev`, `terminal/find/highlights`, `terminal/close-dialog`,
//! `terminal/dormant/<session-id>/start`, `terminal/link-hover`, `terminal/view`,
//! `terminal/grid`, `terminal/row/<n>`, `terminal/cursor`, `terminal/selection`,
//! `terminal/preedit`, `terminal/exited`, `terminal/empty`, `terminal/start`.

pub mod close;
pub mod dock;
pub mod find;
mod grid_view;
mod input;
pub mod links;
pub mod metrics;
pub mod persist;
pub mod profiles;
pub mod scenes;
pub mod session;
mod tabs;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_dock;

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use rune::{Ime, Live, TextEdit, Tx, Waker};
use wb_term::{
    BackendConfig, ExitStatus, GridSnapshot, Pty, Selection, SpawnSpec, TermEvent, TermSession,
    TermSize, alacritty, spawn_session,
};

use crate::action::Action;
use crate::feature::{DockSpec, Feature};
use crate::state::AppState;

pub use dock::new_session;
#[cfg(test)]
pub use dock::spawn_in_dock;
pub use profiles::{ProfileKind, ProfileRegistry};
pub use session::{SessionId, SessionState, TerminalSession};

pub static FEATURE: Feature = Feature {
    id: "terminal",
    dock: Some(DockSpec {
        items: dock::items,
        view: dock::view,
    }),
    overlays: Some(dock::overlays),
    poll: Some(dock::poll),
    ..Feature::NONE
};

/// The dock item id.
pub const DOCK_ID: &str = "terminal";

/// `terminal.new` (⌃⇧\`): a session of the default profile.
pub static NEW: Action = Action {
    id: "terminal.new",
    title: "New terminal",
    section: "Terminal",
    keywords: &["shell", "tab", "session", "dock"],
    shortcut: Some("ctrl+shift+`"),
    run: |s, _| {
        let p = s.terminal.profiles.default_id();
        new_session(s, p);
    },
    ..Action::BASE
};

fn has_session(s: &AppState) -> Result<(), &'static str> {
    s.terminal
        .active_session()
        .map(|_| ())
        .ok_or("no terminal is open")
}

fn has_view(s: &AppState) -> Result<(), &'static str> {
    s.terminal
        .view()
        .map(|_| ())
        .ok_or("no terminal is running")
}

/// `terminal.close`: the active terminal tab (⌘W while a terminal has focus), confirming first
/// when a process runs in it.
pub static CLOSE: Action = Action {
    id: "terminal.close",
    title: "Close terminal",
    section: "Terminal",
    keywords: &["tab", "session", "terminate", "kill"],
    enabled: has_session,
    run: |s, _| {
        if let Some(id) = s.terminal.active {
            close::request_close(s, id);
        }
    },
    ..Action::BASE
};

/// `terminal.find`: the find bar over the active terminal (⌘F while a terminal has focus).
pub static FIND: Action = Action {
    id: "terminal.find",
    title: "Find in terminal",
    section: "Terminal",
    keywords: &["search", "scrollback", "grep"],
    enabled: has_view,
    run: |s, _| {
        open_dock(s);
        find::open(s);
    },
    ..Action::BASE
};

/// `terminal.clear`: the screen (⌘K's usual terminal meaning; ⌘K is the palette here).
pub static CLEAR: Action = Action {
    id: "terminal.clear",
    title: "Clear terminal",
    section: "Terminal",
    keywords: &["reset", "screen"],
    enabled: has_view,
    run: |s, _| input::clear(s, false),
    ..Action::BASE
};

/// `terminal.clear-scrollback`: the history only.
pub static CLEAR_SCROLLBACK: Action = Action {
    id: "terminal.clear-scrollback",
    title: "Clear terminal scrollback",
    section: "Terminal",
    keywords: &["history", "buffer"],
    enabled: has_view,
    run: |s, _| input::clear(s, true),
    ..Action::BASE
};

/// `terminal.quit`: quits, listing running sessions in one confirmation first. Rune's
/// `on_close` can't veto a close, so ⌘Q and the close button terminate sessions without asking.
pub static QUIT: Action = Action {
    id: "terminal.quit",
    title: "Quit Workbench",
    section: "Terminal",
    keywords: &["exit", "close", "terminate"],
    run: close::request_quit,
    ..Action::BASE
};

/// The feature's state: the sessions in tab order and everything around them.
pub struct State {
    pub sessions: Vec<TerminalSession>,
    /// The tab on screen.
    pub active: Option<SessionId>,
    pub profiles: ProfileRegistry,
    /// Option sends `ESC` + the key's base character (default on).
    pub option_as_meta: bool,
    /// History lines for new sessions (`BackendConfig::scrollback`).
    pub scrollback: usize,
    pub find: find::FindState,
    pub links: links::LinkState,
    pub confirm: Option<close::Confirm>,
    /// The profile menu under `terminal/new-menu` is open.
    pub menu_open: bool,
    /// A tab being renamed and its field.
    pub rename: Option<(SessionId, TextEdit)>,
    /// A tab being dragged and how far.
    pub tab_drag: Option<(SessionId, f32)>,
    /// Moves when the tab list `workspace.json` keeps changes.
    pub generation: u64,
    saved: u64,
    /// Tests and scenes: sessions start as empty replays, with no process.
    pub dry_spawn: bool,
    /// Files and `file://` links handed to the system's opener (tests read it; nothing opens
    /// in tests or headless runs).
    pub system_opens: Vec<PathBuf>,
    /// When sessions off screen were last looked at.
    bg_polled_at: f64,
}

impl Default for State {
    fn default() -> Self {
        State {
            sessions: Vec::new(),
            active: None,
            profiles: ProfileRegistry::default(),
            option_as_meta: true,
            scrollback: BackendConfig::DEFAULT_SCROLLBACK,
            find: find::FindState::default(),
            links: links::LinkState::default(),
            confirm: None,
            menu_open: false,
            rename: None,
            tab_drag: None,
            generation: 0,
            saved: 0,
            dry_spawn: false,
            system_opens: Vec::new(),
            bg_polled_at: f64::NEG_INFINITY,
        }
    }
}

impl State {
    pub fn index_of(&self, id: SessionId) -> Option<usize> {
        self.sessions.iter().position(|t| t.id == id)
    }

    pub fn session(&self, id: SessionId) -> Option<&TerminalSession> {
        self.sessions.iter().find(|t| t.id == id)
    }

    pub fn session_mut(&mut self, id: SessionId) -> Option<&mut TerminalSession> {
        self.sessions.iter_mut().find(|t| t.id == id)
    }

    pub fn active_session(&self) -> Option<&TerminalSession> {
        self.active.and_then(|id| self.session(id))
    }

    pub fn active_session_mut(&mut self) -> Option<&mut TerminalSession> {
        let id = self.active?;
        self.session_mut(id)
    }

    /// The active session's view.
    pub fn view(&self) -> Option<&TermView> {
        self.active_session().and_then(|t| t.view.as_ref())
    }

    pub fn view_mut(&mut self) -> Option<&mut TermView> {
        self.active_session_mut().and_then(|t| t.view.as_mut())
    }

    /// Adds a running session around `v` (a replay or a spawned process) under the login
    /// profile and makes it the active tab: scenes, tests and [`spawn_in_dock`].
    pub fn show_view(&mut self, v: TermView) -> SessionId {
        let cwd = v.cwd.clone().unwrap_or_else(session::home);
        let mut t = TerminalSession::new(self.profiles.default_id(), cwd);
        t.state = match &v.exit {
            Some(e) => SessionState::Exited {
                code: Some(e.exit_code() as i32),
                at: std::time::SystemTime::now(),
            },
            None => SessionState::Running,
        };
        t.view = Some(v);
        let id = t.id;
        self.sessions.push(t);
        self.active = Some(id);
        self.generation += 1;
        id
    }

    /// Marks the tab list changed (saved to `workspace.json` on the next poll).
    pub fn touch(&mut self) {
        self.generation += 1;
    }

    /// Whether the tab list changed since it was last saved, marking it saved.
    pub fn take_unsaved(&mut self) -> bool {
        let dirty = self.generation != self.saved;
        self.saved = self.generation;
        dirty
    }
}

/// Where typed bytes go: the PTY, or (replays and tests) a buffer.
enum Output {
    Pty(Pty),
    Capture(Vec<u8>),
}

/// An in-progress pointer gesture on the grid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Gesture {
    /// Selecting: the selection grows from `anchor` with `kind`.
    Select {
        anchor: wb_term::BufPoint,
        kind: wb_term::SelKind,
        moved: bool,
    },
    /// The application asked for the mouse: presses and motion are reported to it.
    Report { last: (u16, u16) },
}

/// One terminal on screen.
pub struct TermView {
    pub session: Arc<TermSession>,
    out: Output,
    /// The UI's copy of the viewport, updated row by row.
    pub snap: GridSnapshot,
    /// The size the backend and PTY were last given.
    pub size: TermSize,
    /// A replayed fixture keeps its recorded size whatever the view's layout.
    pub fixed: bool,
    pub exit: Option<ExitStatus>,
    /// OSC 0/2.
    pub title: Option<String>,
    pub cwd: Option<PathBuf>,
    pub bells: u32,
    /// The cursor's rect in grid points, bound to `terminal/cursor` so moves don't rebuild rows.
    pub cursor: Live<[f32; 4]>,
    /// Whether the view has the keyboard (pressed or typed into since it last lost focus).
    pub focused: bool,
    /// IME composition drawn over the cursor, never sent.
    pub preedit: Option<String>,
    pub(crate) gesture: Option<Gesture>,
    /// Fractional wheel lines not yet scrolled.
    pub(crate) wheel_acc: f32,
    /// Row versions at the last commit: which rows a poll changed.
    versions: Vec<u64>,
    /// A PTY resize the 50 ms throttle skipped, sent again from `poll`.
    resize_pending: Option<TermSize>,
    /// The PTY reader wakes the UI (it was spawned with `Services::waker()`); a live session
    /// without one polls every 16 ms while it is on screen.
    woken: bool,
}

impl TermView {
    fn with(session: Arc<TermSession>, out: Output, size: TermSize, fixed: bool) -> TermView {
        let mut v = TermView {
            session,
            out,
            snap: GridSnapshot::default(),
            size,
            fixed,
            exit: None,
            title: None,
            cwd: None,
            bells: 0,
            cursor: Live::new([0.0; 4]),
            focused: false,
            preedit: None,
            gesture: None,
            wheel_acc: 0.0,
            versions: Vec::new(),
            resize_pending: None,
            woken: false,
        };
        v.refresh(None);
        v
    }

    /// A terminal showing recorded PTY output (`fixtures/vt/*.bin`) at its recorded size, with
    /// no process: what it types is kept in [`TermView::sent`].
    pub fn replay(bytes: &[u8], size: TermSize, cfg: BackendConfig) -> TermView {
        use wb_term::OutputSink;
        let session = TermSession::new(alacritty(size, cfg), || {});
        session.bytes(bytes);
        session.with_backend(|b| b.flush_sync());
        TermView::with(session, Output::Capture(Vec::new()), size, true)
    }

    /// A process in a PTY.
    pub fn spawn(
        spec: SpawnSpec,
        size: TermSize,
        cfg: BackendConfig,
        waker: Option<Waker>,
    ) -> io::Result<TermView> {
        let woken = waker.is_some();
        let wake = move || {
            if let Some(w) = &waker {
                w();
            }
        };
        let (pty, session) = spawn_session(spec, size, alacritty(size, cfg), wake)?;
        let mut v = TermView::with(session, Output::Pty(pty), size, false);
        v.woken = woken;
        Ok(v)
    }

    /// Whether a process is attached and hasn't exited.
    pub fn is_live(&self) -> bool {
        matches!(self.out, Output::Pty(_)) && self.exit.is_none()
    }

    /// The child's pid (WB-045's status and session registry); `None` for a replay.
    pub fn pid(&self) -> Option<u32> {
        match &self.out {
            Output::Pty(p) => p.pid(),
            Output::Capture(_) => None,
        }
    }

    /// Whether the PTY reader wakes the UI (no 16 ms poll needed).
    pub fn woken(&self) -> bool {
        self.woken
    }

    /// The PTY's foreground process group when it isn't the session's own process (the shell
    /// is running a job); `None` at the prompt, after the exit, or for a replay.
    pub fn foreground_job(&self) -> Option<i32> {
        let Output::Pty(p) = &self.out else {
            return None;
        };
        if self.exit.is_some() {
            return None;
        }
        let fg = p.foreground_process_group()?;
        (p.pid().map(|pid| pid as i32) != Some(fg)).then_some(fg)
    }

    /// SIGHUP to the process group, SIGKILL after 2 s (`Pty::hangup`); nothing for a replay.
    pub fn hangup(&self) {
        if let Output::Pty(p) = &self.out {
            p.hangup();
        }
    }

    /// What a replayed view was asked to write.
    #[allow(
        dead_code,
        reason = "tests and WB-051's fake agent read what a replay typed"
    )]
    pub fn sent(&self) -> &[u8] {
        match &self.out {
            Output::Capture(b) => b,
            Output::Pty(_) => &[],
        }
    }

    /// Feed bytes as if the PTY had produced them (replays, tests).
    #[allow(dead_code, reason = "tests and WB-051's fake agent feed a replay")]
    pub fn feed(&self, bytes: &[u8]) {
        use wb_term::OutputSink;
        self.session.bytes(bytes);
    }

    /// Mark the child exited (replays, tests; a real PTY reports it itself).
    pub fn mark_exited(&self, status: ExitStatus) {
        use wb_term::OutputSink;
        self.session.exited(status);
    }

    /// Typed input: to the PTY, and the viewport snaps back to the bottom.
    pub fn write(&mut self, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        if self.snap.display_offset > 0 {
            self.session.with_backend(|b| b.scroll_to_bottom());
        }
        match &mut self.out {
            Output::Pty(p) => p.write(bytes),
            Output::Capture(b) => b.extend(bytes),
        }
    }

    /// Resize to `size` (cells): the backend reflows now, the PTY at most every 50 ms.
    pub fn resize(&mut self, size: TermSize) {
        let size = size.clamped();
        if self.fixed || size == self.size {
            return;
        }
        self.size = size;
        self.session.with_backend(|b| b.resize(size));
        if let Output::Pty(p) = &self.out
            && !p.resize_throttled(size).unwrap_or(true)
        {
            self.resize_pending = Some(size);
        }
    }

    pub fn set_selection(&mut self, sel: Option<Selection>) {
        self.session.with_backend(|b| b.set_selection(sel));
    }

    /// Takes the session's damage and events. Returns whether anything a commit draws changed
    /// (rows, selection, scroll, exit, title, the cursor's look); a cursor that only moved
    /// just updates its live rect.
    pub fn poll(&mut self, tx: &mut Tx) -> bool {
        if let Some(size) = self.resize_pending.take()
            && let Output::Pty(p) = &self.out
            && !p.resize_throttled(size).unwrap_or(true)
        {
            self.resize_pending = Some(size);
            tx.wake_after(Duration::from_millis(50));
        }
        let before = (
            self.snap.selection,
            self.snap.display_offset,
            self.snap.history_len,
            self.snap.cursor.visible,
            self.snap.cursor.blinking,
            self.snap.size,
        );
        let mut events = Vec::new();
        let touched = self.session.poll(&mut self.snap, &mut events);
        let mut changed = false;
        for e in events {
            match e {
                TermEvent::Title(t) => {
                    changed |= self.title.as_deref() != Some(t.as_str());
                    self.title = Some(t);
                }
                TermEvent::ResetTitle => changed |= self.title.take().is_some(),
                TermEvent::Cwd(p) => self.cwd = Some(p),
                TermEvent::Bell | TermEvent::Notification { .. } => self.bells += 1,
                TermEvent::ClipboardStore(text) => tx.copy(text),
                TermEvent::PtyWrite(_) => {}
            }
        }
        if self.exit.is_none()
            && let Some(st) = self.session.exit_status()
        {
            self.exit = Some(st);
            changed = true;
        }
        let after = (
            self.snap.selection,
            self.snap.display_offset,
            self.snap.history_len,
            self.snap.cursor.visible,
            self.snap.cursor.blinking,
            self.snap.size,
        );
        if touched {
            changed |= before != after;
        }
        changed |= self.refresh(Some(touched));
        changed
    }

    /// Re-reads row versions and the cursor rect; true when a row changed.
    fn refresh(&mut self, touched: Option<bool>) -> bool {
        if touched == Some(false) {
            return false;
        }
        if touched.is_none() {
            let mut events = Vec::new();
            self.session.poll(&mut self.snap, &mut events);
        }
        let versions: Vec<u64> = self.snap.rows.iter().map(|r| r.version).collect();
        let rows_changed = versions != self.versions;
        self.versions = versions;
        self.cursor.set(grid_view::cursor_rect(
            &self.snap,
            metrics::current(),
            self.preedit.is_some(),
        ));
        rows_changed
    }
}

/// Whether the terminal is on screen: the dock open on its item.
pub fn showing(s: &AppState) -> bool {
    s.shell.dock.open && s.shell.dock.active.as_deref() == Some(DOCK_ID)
}

/// The dock open on the terminal.
pub fn open_dock(s: &mut AppState) {
    s.shell.dock.open = true;
    s.shell.dock.active = Some(DOCK_ID.to_owned());
    s.shell.sync();
}

/// `App::on_ime`: a composition is drawn over the cursor and never sent; a commit is typed.
pub fn on_ime(s: &mut AppState, ime: &Ime, _tx: &mut Tx) -> bool {
    let Some(v) = s.terminal.view_mut().filter(|v| v.focused) else {
        return false;
    };
    match ime {
        Ime::Preedit(text, _, _) => {
            v.preedit = (!text.is_empty()).then(|| text.clone());
            v.refresh(Some(true));
        }
        Ime::Commit(text) => {
            v.preedit = None;
            v.write(text.as_bytes().to_vec());
        }
        _ => {}
    }
    true
}
