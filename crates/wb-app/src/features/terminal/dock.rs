//! The Terminal dock item (WB-042): its view (tab strip, find bar, the active session's grid or
//! its dormant / failed / missing-profile state), the feature's `poll`, the session lifecycle
//! (new, start, restart, activate, switch) and the focus-scoped chords.

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use rune::{Cx, El, Key, KeyEvent, PhysicalKeyCode, Tx, col, row};
use rune_kit::{Button, ButtonVariant, ControlSize};
use wb_term::{BackendConfig, SpawnSpec, TermSize};

use super::profiles::{ProfileId, ProfileKind, spawn_spec};
use super::session::{self, SessionId, SessionState, TerminalSession};
use super::{DOCK_ID, TermView, close, find, grid_view, links, open_dock, showing, tabs};
use crate::feature::{DockItem, ViewCtx};
use crate::shell::{empty_detail, empty_state};
use crate::state::AppState;

/// Sessions off screen are looked at no more often than this (seconds).
const BACKGROUND_POLL: f64 = 0.5;

/// The one dock item, "Terminal", with a dot when a tab off screen has news.
pub fn items(s: &AppState) -> Vec<DockItem> {
    let shown = showing(s);
    let news = s
        .terminal
        .sessions
        .iter()
        .any(|t| (t.activity || t.bell) && !(shown && s.terminal.active == Some(t.id)));
    vec![DockItem {
        id: DOCK_ID.to_owned(),
        title: "Terminal".to_owned(),
        badge: news.then(|| "●".to_owned()),
    }]
}

/// The dock item's view.
pub fn view(s: &AppState, _id: &str, cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) -> El {
    let mut root = col()
        .key("terminal/dock")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(tabs::strip(s, vcx));
    let Some(t) = s.terminal.active_session() else {
        return root.child(empty(vcx));
    };
    if let Some(b) = crate::features::agents::session_body(s, t.id, vcx) {
        return root.child(b);
    }
    let body = match (&t.view, t.profile(&s.terminal.profiles)) {
        (Some(v), _) => {
            let mut c = col().key("terminal/body").w_full().grow(1.0).min_h(0.0);
            c = c.children(crate::features::agents::banners(s, t.id, vcx));
            if s.terminal.find.open {
                c = c.child(find::bar(s, vcx));
            }
            c.child(grid_view::view(s, t, v, cx, vcx))
        }
        (None, None) => missing(t, vcx),
        (None, Some(p)) => match &t.state {
            SessionState::SpawnFailed(e) => failed(t, e, vcx),
            _ => dormant(t, vcx, p.kind == ProfileKind::Agent),
        },
    };
    root = root.child(body);
    root
}

/// No sessions: what the terminal is, and a button that starts the default profile.
fn empty(vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let detail = col()
        .center()
        .gap(12.0)
        .child(empty_detail(
            k,
            "Run a shell or an agent harness next to your servers.",
        ))
        .child(
            Button::new("New terminal")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .on_press(start_shell)
                .build(k)
                .key("terminal/start"),
        );
    empty_state(k, "terminal/empty", "No terminal session", detail)
}

fn panel(vcx: &ViewCtx<'_>, key: &'static str, title: &str, line: &str, buttons: El) -> El {
    let k = vcx.th.kit;
    let detail = col()
        .center()
        .gap(12.0)
        .child(empty_detail(k, line))
        .child(buttons);
    empty_state(k, key, title, detail)
}

/// A restored session: agents wait for Start (they never launch by themselves); a shell starts
/// when shown, so this is only seen for a moment (or in a headless scene).
fn dormant(t: &TerminalSession, vcx: &ViewCtx<'_>, agent: bool) -> El {
    let k = vcx.th.kit;
    let id = t.id;
    let start = Button::new("Start again")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Small)
        .on_press(move |s: &mut AppState| start(s, id))
        .build(k)
        .key(format!("terminal/dormant/{}/start", id.key()));
    let line = if agent {
        format!(
            "Agents never start by themselves. It ran in {}.",
            t.cwd.display()
        )
    } else {
        format!("The shell starts again in {}.", t.cwd.display())
    };
    panel(
        vcx,
        "terminal/dormant",
        "Session ended when the app quit",
        &line,
        row().gap(8.0).child(start),
    )
}

/// The process couldn't start: the error and "Retry in $HOME".
fn failed(t: &TerminalSession, err: &str, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let id = t.id;
    let buttons = row()
        .gap(8.0)
        .child(
            Button::new("Retry in $HOME")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut AppState| retry_in_home(s, id))
                .build(k)
                .key(format!("terminal/failed/{}/retry-home", id.key())),
        )
        .child(
            Button::new("Close")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut AppState| close::close_now(s, id))
                .build(k)
                .key(format!("terminal/failed/{}/close", id.key())),
        );
    panel(
        vcx,
        "terminal/spawn-failed",
        "Couldn't start the session",
        err,
        buttons,
    )
}

/// A restored tab whose profile no longer exists.
fn missing(t: &TerminalSession, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let id = t.id;
    let remove = Button::new("Remove")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Small)
        .on_press(move |s: &mut AppState| close::close_now(s, id))
        .build(k)
        .key(format!("terminal/missing/{}/remove", id.key()));
    panel(
        vcx,
        "terminal/missing",
        "Profile missing",
        &format!(
            "No profile \u{201c}{}\u{201d} in settings.toml any more.",
            t.profile.as_str()
        ),
        row().child(remove),
    )
}

/// Overlays: the profile menu and the close confirmation.
pub fn overlays(s: &AppState, _cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    tabs::menu(s, vcx);
    close::dialog(s, vcx);
}

/// A new session of `profile` after the others, made active and started; the dock opens on it.
pub fn new_session(s: &mut AppState, profile: ProfileId) -> Option<SessionId> {
    let p = s.terminal.profiles.get(&profile)?.clone();
    let cwd = session::new_cwd(s, &p.cwd_rule);
    new_session_in(s, profile, cwd)
}

/// A new session of `profile` rooted in `cwd`, made active and started; the dock opens on it.
pub fn new_session_in(s: &mut AppState, profile: ProfileId, cwd: PathBuf) -> Option<SessionId> {
    let _ = s.terminal.profiles.get(&profile)?;
    let t = TerminalSession::new(profile, cwd);
    let id = t.id;
    s.terminal.sessions.push(t);
    s.terminal.menu_open = false;
    activate(s, id);
    start(s, id);
    Some(id)
}

impl TermView {
    /// Injects `text` as a non-submitting draft paste using the terminal's live
    /// bracketed-paste mode (`DEC ?2004`), never appending Enter (D-22).
    pub fn paste_draft(&self, text: &str) -> std::io::Result<()> {
        self.session.paste_draft(text)
    }
}

/// Pastes a non-submitting draft into session `id` if it is currently running with an active
/// [`TermView`]. Returns `true` if pasted immediately, or `false` if the session is not running
/// yet (e.g. still starting, dormant, or exited).
pub fn paste_draft(s: &mut AppState, id: SessionId, text: &str) -> bool {
    let Some(t) = s.terminal.session_mut(id) else {
        return false;
    };
    if !matches!(t.state, SessionState::Running) {
        return false;
    }
    let Some(v) = t.view.as_mut() else {
        return false;
    };
    if v.exit.is_some() {
        return false;
    }
    if v.snap.display_offset > 0 {
        v.session.with_backend(|b| b.scroll_to_bottom());
    }
    if v.is_live() {
        return v.paste_draft(text).is_ok();
    }
    let bytes = wb_term::encode_draft_paste(text, v.session.bracketed_paste_mode());
    if let super::Output::Capture(buf) = &mut v.out {
        buf.extend(bytes);
    }
    let _ = v.paste_draft(text);
    true
}

/// "New terminal" (the empty state, ⌘T in a terminal): the default profile.
pub fn start_shell(s: &mut AppState) {
    let p = s.terminal.profiles.default_id();
    new_session(s, p);
}

/// The size a new grid starts at: the active one's, until its first layout.
fn current_size(s: &AppState) -> TermSize {
    s.terminal.view().map_or(TermSize::default(), |v| v.size)
}

fn backend_config(s: &AppState) -> BackendConfig {
    BackendConfig {
        scrollback: s.terminal.scrollback,
        ..BackendConfig::default()
    }
}

/// Starts session `id`'s process in its cwd (or, with `dry_spawn`, an empty replay).
pub fn start(s: &mut AppState, id: SessionId) {
    if crate::features::agents::start(s, id) {
        return;
    }
    let Some(t) = s.terminal.session(id) else {
        return;
    };
    let Some(p) = t.profile(&s.terminal.profiles).cloned() else {
        return;
    };
    let cwd = t.cwd.clone();
    let size = current_size(s);
    let cfg = backend_config(s);
    let result = if s.terminal.dry_spawn {
        let mut v = TermView::replay(b"", size, cfg);
        v.fixed = false;
        v.cwd = Some(cwd.clone());
        Ok(v)
    } else if !cwd.is_dir() {
        Err(format!("{}: folder not found", cwd.display()))
    } else {
        let shell = wb_term::shell_env::login_shell();
        let ids = [
            ("CLICKHOUSECTL_SESSION".to_owned(), id.key()),
            ("WB_SESSION_ID".to_owned(), id.key()),
        ];
        let spec = spawn_spec(&p, &shell, &cwd, &ids);
        TermView::spawn(spec, size, cfg, s.services.waker())
            .map_err(|e| format!("{}: {e}", shell.display()))
    };
    let Some(t) = s.terminal.session_mut(id) else {
        return;
    };
    match result {
        Ok(v) => {
            let live = v.is_live();
            t.view = Some(v);
            // A process is Starting until its first output lands; a dry replay just runs.
            t.state = if live {
                SessionState::Starting
            } else {
                SessionState::Running
            };
            t.started_at = SystemTime::now();
        }
        Err(e) => {
            t.view = None;
            t.state = SessionState::SpawnFailed(e);
        }
    }
    t.activity = false;
    t.bell = false;
}

/// Starts `spec` as a new dock session (login profile, `spec.cwd`); its PTY reader wakes the
/// UI through `Services::waker()`. A failure shows in the tab.
#[cfg_attr(
    not(test),
    allow(dead_code, reason = "tests and WB-051's fake agent start raw specs")
)]
pub fn spawn_in_dock(s: &mut AppState, spec: SpawnSpec, size: TermSize) {
    let cfg = backend_config(s);
    let cwd = spec.cwd.clone();
    let mut t = TerminalSession::new(s.terminal.profiles.default_id(), cwd.clone());
    match TermView::spawn(spec, size, cfg, s.services.waker()) {
        Ok(mut v) => {
            v.cwd.get_or_insert(cwd);
            t.view = Some(v);
            t.state = SessionState::Running;
        }
        Err(e) => t.state = SessionState::SpawnFailed(e.to_string()),
    }
    let id = t.id;
    s.terminal.sessions.push(t);
    activate(s, id);
}

/// "Retry in $HOME".
pub fn retry_in_home(s: &mut AppState, id: SessionId) {
    if let Some(t) = s.terminal.session_mut(id) {
        t.cwd = session::home();
    }
    s.terminal.touch();
    start(s, id);
}

/// "Restart" after an exit: the same profile in the same cwd; the old grid goes.
pub fn restart(s: &mut AppState, id: SessionId) {
    if let Some(t) = s.terminal.session_mut(id) {
        t.view = None;
    }
    start(s, id);
}

/// Shows tab `id` in the dock; its activity dot and bell clear.
pub fn activate(s: &mut AppState, id: SessionId) {
    if s.terminal.active != Some(id) {
        s.terminal.active = Some(id);
        s.terminal.touch();
        find::session_changed(s);
        links::clear_hover(s);
    }
    if let Some(t) = s.terminal.session_mut(id) {
        t.activity = false;
        t.bell = false;
    }
    open_dock(s);
}

/// ⌘⇧[ / ⌘⇧]: the previous or next tab, wrapping.
pub fn switch(s: &mut AppState, step: isize) {
    let n = s.terminal.sessions.len();
    if n == 0 {
        return;
    }
    let i = s
        .terminal
        .active
        .and_then(|id| s.terminal.index_of(id))
        .unwrap_or(0) as isize;
    let next = (i + step).rem_euclid(n as isize) as usize;
    let id = s.terminal.sessions[next].id;
    activate(s, id);
}

/// Moves tab `from` to index `to`.
pub fn move_tab(s: &mut AppState, from: usize, to: usize) {
    let n = s.terminal.sessions.len();
    if from >= n || to >= n || from == to {
        return;
    }
    let t = s.terminal.sessions.remove(from);
    s.terminal.sessions.insert(to, t);
    s.terminal.touch();
}

/// The chords a focused terminal keeps for its tabs (02-ux "Navigation and keys"): ⌘T new tab,
/// ⌘W close it, ⌘⇧[ / ⌘⇧] switch, ⌘F find, ⌃⇧\` the default profile. `None` passes the key on.
pub fn terminal_chord(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> Option<bool> {
    let m = ev.mods;
    let phys = tx.physical_key();
    let is = |c: char| matches!(&ev.key, Key::Command(x) if x.eq_ignore_ascii_case(&c));
    let char_is = |cs: &[char]| match &ev.key {
        Key::Command(x) => cs.contains(x),
        Key::Text(t) => t.chars().count() == 1 && t.chars().all(|c| cs.contains(&c)),
        _ => false,
    };
    if m.ctrl
        && m.shift
        && !m.cmd
        && (phys == Some(PhysicalKeyCode::Backquote) || char_is(&['~', '`']))
    {
        start_shell(s);
        return Some(true);
    }
    if !(m.cmd || matches!(ev.key, Key::Command(_))) || m.alt || m.ctrl {
        return None;
    }
    if m.shift {
        if phys == Some(PhysicalKeyCode::BracketLeft) || char_is(&['{', '[']) {
            switch(s, -1);
            return Some(true);
        }
        if phys == Some(PhysicalKeyCode::BracketRight) || char_is(&['}', ']']) {
            switch(s, 1);
            return Some(true);
        }
        return None;
    }
    if is('t') {
        start_shell(s);
    } else if is('w') {
        let id = s.terminal.active?;
        close::request_close(s, id);
    } else if is('f') {
        find::open(s);
    } else {
        return None;
    }
    Some(true)
}

/// The feature's `poll`: starts a restored shell tab once shown, polls the session on screen
/// every frame and the others at most every [`BACKGROUND_POLL`] while they have new output,
/// lands find and link answers, and saves the tab list when it changed.
pub fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    let shown = showing(s);
    let mut changed = false;
    if shown
        && let Some(t) = s.terminal.active_session()
        && t.view.is_none()
        && t.state == SessionState::Dormant
        && t.profile(&s.terminal.profiles)
            .is_some_and(|p| p.kind == ProfileKind::Shell)
    {
        let id = t.id;
        start(s, id);
        changed = true;
    }
    let active = s.terminal.active;
    let bg_at = s.terminal.bg_polled_at;
    let due = now - bg_at >= BACKGROUND_POLL;
    let mut polled_bg = false;
    let mut output_on_screen = false;
    for t in &mut s.terminal.sessions {
        let on_screen = shown && active == Some(t.id);
        let Some(v) = t.view.as_mut() else {
            continue;
        };
        // Every session wakes the UI on output; one off screen is then polled at most every
        // half second (its wake stays pending until then, so a flood costs nothing more).
        v.session.set_visible(true);
        if on_screen {
            output_on_screen |= v.session.has_unseen_output();
            let news = v.poll(tx);
            changed |= news;
            if news && t.state == SessionState::Starting {
                t.state = SessionState::Running;
            }
            t.activity = false;
            t.bell = false;
            if v.is_live() && !v.woken() {
                tx.wake_after(Duration::from_millis(16));
            }
        } else if v.session.has_unseen_output()
            || (v.exit.is_none() && v.session.exit_status().is_some())
        {
            if due {
                let bells = v.bells;
                let news = v.poll(tx);
                polled_bg = true;
                if news && t.state == SessionState::Starting {
                    t.state = SessionState::Running;
                }
                let was = (t.activity, t.bell);
                t.activity |= news;
                t.bell |= v.bells > bells;
                changed |= was != (t.activity, t.bell);
            } else {
                let left = (bg_at + BACKGROUND_POLL - now).max(1.0 / 60.0);
                tx.wake_after(Duration::from_secs_f64(left));
            }
        }
        if let Some(e) = &v.exit
            && matches!(t.state, SessionState::Running | SessionState::Starting)
        {
            t.state = SessionState::Exited {
                code: Some(e.exit_code() as i32),
                at: SystemTime::now(),
            };
            changed = true;
        }
    }
    if polled_bg {
        s.terminal.bg_polled_at = now;
    }
    if output_on_screen {
        find::output_arrived(s);
    }
    changed |= find::poll(s, tx);
    changed |= links::poll(s, tx);
    if s.terminal.take_unsaved() {
        crate::persist::save_workspace(s);
    }
    changed
}
