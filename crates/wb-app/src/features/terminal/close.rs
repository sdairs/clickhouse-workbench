//! Closing sessions (WB-042). A session is *running* when the PTY's foreground process group
//! isn't its own top-level shell (the shell runs a job), or when it is an agent profile whose
//! process lives. Closing a running tab, or ⌘W on it, asks first (`terminal/close-dialog`):
//! "Terminate claude in ‘Claude Code · acme’?" with Terminate and Cancel; the Quit action lists every
//! running session in one dialog. Terminate is `Pty::hangup` (SIGHUP to the group, SIGKILL
//! after 2 s). Idle shells close without asking.

use rune::{Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Dialog};

use super::SessionId;
use super::session::SessionState;
use crate::feature::ViewCtx;
use crate::state::AppState;

/// One running session the dialog names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Running {
    pub session: SessionId,
    /// The process: `claude`, `sleep`.
    pub process: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Confirm {
    /// Closing one tab.
    Close(Running),
    /// Quitting with these running.
    Quit(Vec<Running>),
}

/// The running process of session `id`, if it is running (see the module docs).
pub fn running(s: &AppState, id: SessionId) -> Option<Running> {
    let t = s.terminal.session(id)?;
    let title = t.title_text(&s.terminal.profiles);
    if let Some(job) = &t.fake_job {
        return Some(Running {
            session: id,
            process: job.clone(),
            title,
        });
    }
    let v = t.view.as_ref()?;
    if !v.is_live() || !matches!(t.state, SessionState::Running | SessionState::Starting) {
        return None;
    }
    let shell = wb_term::shell_env::login_shell();
    let process = if t.is_agent(&s.terminal.profiles) {
        t.profile(&s.terminal.profiles)
            .map(|p| p.program_name(&shell))
            .unwrap_or_else(|| "the agent".to_owned())
    } else {
        let fg = v.foreground_job()?;
        process_name(fg).unwrap_or_else(|| "a process".to_owned())
    };
    Some(Running {
        session: id,
        process,
        title,
    })
}

/// A process's command name (`ps -o comm=`), file name only.
fn process_name(pid: i32) -> Option<String> {
    let out = std::process::Command::new("ps")
        .args(["-o", "comm=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    let name = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let base = name
        .rsplit('/')
        .next()
        .unwrap_or(&name)
        .trim_start_matches('-');
    (!base.is_empty()).then(|| base.to_owned())
}

/// The tab's close button, ⌘W in a terminal, `terminal.close`: asks first when running.
pub fn request_close(s: &mut AppState, id: SessionId) {
    match running(s, id) {
        Some(r) => s.terminal.confirm = Some(Confirm::Close(r)),
        None => close_now(s, id),
    }
}

/// `terminal.quit`: quits, after one confirmation listing the running sessions.
pub fn request_quit(s: &mut AppState, tx: &mut Tx) {
    let ids: Vec<SessionId> = s.terminal.sessions.iter().map(|t| t.id).collect();
    let list: Vec<Running> = ids.into_iter().filter_map(|id| running(s, id)).collect();
    if list.is_empty() {
        tx.quit();
    } else {
        super::open_dock(s);
        s.terminal.confirm = Some(Confirm::Quit(list));
    }
}

/// Removes session `id` now, hanging its process up; the neighbour becomes active.
pub fn close_now(s: &mut AppState, id: SessionId) {
    let Some(i) = s.terminal.index_of(id) else {
        return;
    };
    let t = s.terminal.sessions.remove(i);
    if let Some(v) = &t.view {
        v.hangup();
    }
    if s.terminal.rename.as_ref().is_some_and(|(r, _)| *r == id) {
        s.terminal.rename = None;
    }
    if s.terminal.active == Some(id) {
        let next = i
            .checked_sub(1)
            .or((!s.terminal.sessions.is_empty()).then_some(0))
            .and_then(|j| s.terminal.sessions.get(j))
            .map(|t| t.id);
        s.terminal.active = None;
        match next {
            Some(n) => super::dock::activate(s, n),
            None => super::find::close(s),
        }
    }
    s.terminal.touch();
}

/// Terminate in the dialog.
fn terminate(s: &mut AppState, tx: &mut Tx) {
    match s.terminal.confirm.take() {
        Some(Confirm::Close(r)) => close_now(s, r.session),
        Some(Confirm::Quit(list)) => {
            for r in list {
                if let Some(v) = s.terminal.session(r.session).and_then(|t| t.view.as_ref()) {
                    v.hangup();
                }
            }
            tx.quit();
        }
        None => {}
    }
}

/// `terminal/close-dialog`.
pub fn dialog(s: &AppState, vcx: &mut ViewCtx<'_>) {
    let Some(c) = &s.terminal.confirm else {
        return;
    };
    let k = vcx.th.kit;
    let (title, description, list, action) = match c {
        Confirm::Close(r) => (
            format!("Terminate {} in \u{2018}{}\u{2019}?", r.process, r.title),
            "It is still running: Terminate sends SIGHUP, then SIGKILL after 2 s.".to_owned(),
            Vec::new(),
            "Terminate",
        ),
        Confirm::Quit(list) => (
            if list.len() == 1 {
                "Quit with 1 running session?".to_owned()
            } else {
                format!("Quit with {} running sessions?", list.len())
            },
            "Quitting terminates them: SIGHUP, then SIGKILL after 2 s.".to_owned(),
            list.clone(),
            "Terminate and quit",
        ),
    };
    let mut body = col()
        .key("terminal/close-dialog")
        .role("group")
        .label(title.clone())
        .w_full()
        .px(16.0)
        .pb(16.0)
        .gap(12.0);
    if !list.is_empty() {
        let mut rows = col().key("terminal/close-dialog/sessions").gap(4.0);
        for r in &list {
            let line = format!("{} in \u{2018}{}\u{2019}", r.process, r.title);
            rows = rows.child(
                row()
                    .key(format!("terminal/close-dialog/session/{}", r.session.key()))
                    .role("listitem")
                    .label(line.clone())
                    .child(
                        text(line)
                            .font(k.ty.ui)
                            .color(k.c.text_base)
                            .truncate()
                            .a11y_hidden(),
                    ),
            );
        }
        body = body.child(rows);
    }
    body = body.child(
        row()
            .w_full()
            .gap(8.0)
            .justify_end()
            .child(
                Button::new("Cancel")
                    .variant(ButtonVariant::Neutral)
                    .on_press(|s: &mut AppState| s.terminal.confirm = None)
                    .build(k)
                    .key("terminal/close-dialog/cancel"),
            )
            .child(
                Button::new(action)
                    .variant(ButtonVariant::Danger)
                    .on_press_tx(terminate)
                    .build(k)
                    .key("terminal/close-dialog/terminate"),
            ),
    );
    Dialog::new("terminal-close", title)
        .description(description)
        .width(500.0)
        .fit()
        .open(true)
        .on_close(|s: &mut AppState| s.terminal.confirm = None)
        .child(body)
        .build(k, vcx.layer);
}
