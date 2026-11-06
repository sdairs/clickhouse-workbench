//! `terminal` (WB-041-B): the terminal view, a memoized cell grid over a `wb_term` session.
//!
//! One dock item, **Terminal**, shows one [`TermView`]: a [`TermSession`] (the VT backend the
//! PTY reader thread feeds) plus the UI's copy of its viewport ([`GridSnapshot`]). WB-042 turns
//! this into the dock's terminal tabs, profiles and persistence.
//!
//! - `poll` takes the session's lock once per frame while the view is on screen, copies only
//!   damaged rows and returns true only when a row, the selection, the scroll position or the
//!   exit changed; a cursor that only moved updates its `Live` rect without a commit.
//! - `grid_view` draws each viewport row as one `rune::memo` keyed `terminal/row/<n>` on the
//!   row's version; the scrollback is never built.
//! - `input` converts Rune keys, pointer and wheel events into `wb_term::input` and owns
//!   selection and the clipboard.
//!
//! Element keys: `terminal/view`, `terminal/grid`, `terminal/row/<n>`, `terminal/cursor`,
//! `terminal/selection`, `terminal/preedit`, `terminal/exited`, `terminal/empty`,
//! `terminal/start`.

mod grid_view;
mod input;
pub mod metrics;
pub mod scenes;
#[cfg(test)]
mod tests;

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use rune::{Ime, Live, Tx, Waker};
use wb_term::{
    BackendConfig, ExitStatus, GridSnapshot, Pty, Selection, SpawnSpec, TermEvent, TermSession,
    TermSize, alacritty, spawn_session,
};

use crate::feature::{DockItem, DockSpec, Feature};
use crate::state::AppState;

pub static FEATURE: Feature = Feature {
    id: "terminal",
    dock: Some(DockSpec {
        items,
        view: grid_view::view,
    }),
    poll: Some(poll),
    ..Feature::NONE
};

/// The dock item id.
pub const DOCK_ID: &str = "terminal";

/// The feature's state: at most one terminal (WB-042 makes it a list of sessions).
pub struct State {
    pub view: Option<TermView>,
    /// Option sends `ESC` + the key's base character (default on).
    pub option_as_meta: bool,
    /// History lines for new sessions (`BackendConfig::scrollback`).
    pub scrollback: usize,
    /// Why the last "Start shell" failed.
    pub error: Option<String>,
}

impl Default for State {
    fn default() -> Self {
        State {
            view: None,
            option_as_meta: true,
            scrollback: BackendConfig::DEFAULT_SCROLLBACK,
            error: None,
        }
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
                TermEvent::Bell => self.bells += 1,
                TermEvent::ClipboardStore(text) => tx.copy(text),
                TermEvent::PtyWrite(_) | TermEvent::Notification { .. } => {}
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

/// The one dock item: "Terminal", or the session's title once it set one.
fn items(s: &AppState) -> Vec<DockItem> {
    let v = s.terminal.view.as_ref();
    let title = v
        .and_then(|v| v.title.clone())
        .filter(|t| !t.trim().is_empty())
        .map(|t| sanitise_title(&t))
        .unwrap_or_else(|| "Terminal".to_owned());
    let badge = v.and_then(|v| v.exit.as_ref()).map(|e| {
        if e.success() {
            "✓".to_owned()
        } else {
            format!("✕ {}", e.exit_code())
        }
    });
    vec![DockItem {
        id: DOCK_ID.to_owned(),
        title,
        badge,
    }]
}

/// An OSC title as the tab shows it: control characters dropped, at most 80 characters.
fn sanitise_title(t: &str) -> String {
    t.chars().filter(|c| !c.is_control()).take(80).collect()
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

fn poll(s: &mut AppState, _now: f64, tx: &mut Tx) -> bool {
    let visible = showing(s);
    let Some(v) = s.terminal.view.as_mut() else {
        return false;
    };
    v.session.set_visible(visible);
    if !visible {
        return false;
    }
    let changed = v.poll(tx);
    if v.is_live() && !v.woken {
        tx.wake_after(Duration::from_millis(16));
    }
    changed
}

/// The shell to start: `$SHELL -l`, else `/bin/zsh -l`.
pub fn login_shell(cwd: PathBuf) -> SpawnSpec {
    let program = std::env::var_os("SHELL")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/bin/zsh"));
    SpawnSpec {
        program,
        args: vec!["-l".to_owned()],
        cwd,
        env: Vec::new(),
        env_remove: Vec::new(),
    }
}

/// "Start shell": a login shell in the active project (else the process cwd, else `$HOME`).
pub fn start_shell(s: &mut AppState) {
    let cwd = s
        .projects
        .active_path()
        .map(std::path::Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("/"));
    let size = s
        .terminal
        .view
        .as_ref()
        .map_or(TermSize::default(), |v| v.size);
    spawn_in_dock(s, login_shell(cwd), size);
}

/// Starts `spec` as the dock's terminal; its PTY reader wakes the UI through `Services::waker()`.
pub fn spawn_in_dock(s: &mut AppState, spec: SpawnSpec, size: TermSize) {
    let cfg = BackendConfig {
        scrollback: s.terminal.scrollback,
        ..BackendConfig::default()
    };
    match TermView::spawn(spec, size, cfg, s.services.waker()) {
        Ok(v) => {
            s.terminal.view = Some(v);
            s.terminal.error = None;
        }
        Err(e) => s.terminal.error = Some(e.to_string()),
    }
}

/// `App::on_ime`: a composition is drawn over the cursor and never sent; a commit is typed.
pub fn on_ime(s: &mut AppState, ime: &Ime, _tx: &mut Tx) -> bool {
    let Some(v) = s.terminal.view.as_mut().filter(|v| v.focused) else {
        return false;
    };
    match ime {
        Ime::Preedit(text, _) => {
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
