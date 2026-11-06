//! Links in the grid (WB-042): with ⌘ held, the link under the pointer is underlined with the
//! pointer cursor and its target as a tooltip (`terminal/link-hover`); ⌘-click opens it. A
//! plain click never opens a link (it would collide with TUI mouse reporting).
//!
//! - `http(s)` goes to `tx.open_url`; a `.sql` file opens in a query tab on the active target
//!   (WB-025); other files and `file://` links open with the system's handler (`open` on
//!   macOS; Rune's `open_url` refuses `file:`); OSC 8 links to any other scheme are refused
//!   with a toast.
//! - Rows are read with `wb_term::links::detect`. A bare relative path is a link only if it
//!   exists under the session's cwd: that is checked off the UI thread (`rune::Latest`) and
//!   cached per cwd, and the hover appears once the answer lands.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rune::{El, Latest, Tx, el};
use wb_term::GridSnapshot;
use wb_term::links::{self as detect, LinkSpan, LinkTarget};

use super::SessionId;
use super::metrics::Metrics;
use super::session::home;
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::state::AppState;
use crate::theme::brand;

/// The link under the pointer while ⌘ is held.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hover {
    pub session: SessionId,
    pub row: u16,
    pub span: LinkSpan,
}

/// Existence answers: (cwd, written path, exists).
type Checked = (PathBuf, Vec<(String, bool)>);

#[derive(Default)]
pub struct LinkState {
    pub hover: Option<Hover>,
    /// Whether a written relative path exists, per cwd.
    pub exists: HashMap<(PathBuf, String), bool>,
    latest: Latest<Checked>,
    /// Where the pointer last was with ⌘ held, to show the hover when a check lands.
    pending_at: Option<(u16, u16)>,
    /// The hover the last `poll` saw: a change made where a handler couldn't commit (a pointer
    /// move marked live-only in the same frame) still commits on the next poll.
    seen: Option<Hover>,
}

/// The confirmed link at viewport cell (`row`, `col`) of the active session. Candidates not
/// yet checked are sent for checking and don't count yet.
pub fn link_at(s: &mut AppState, row: u16, col: u16) -> Option<LinkSpan> {
    let t = s.terminal.active_session()?;
    let v = t.view.as_ref()?;
    let r = v.snap.rows.get(row as usize)?;
    let cwd = t.current_cwd().to_path_buf();
    let spans = detect::detect("", &r.cells, &v.snap.links);
    let mut unknown = Vec::new();
    let found = spans
        .into_iter()
        .filter(|sp| {
            if !sp.needs_check {
                return true;
            }
            let LinkTarget::File { path, .. } = &sp.target else {
                return true;
            };
            match s.terminal.links.exists.get(&(cwd.clone(), path.clone())) {
                Some(known) => *known,
                None => {
                    unknown.push(path.clone());
                    false
                }
            }
        })
        .find(|sp| sp.contains(col));
    if !unknown.is_empty() {
        check(s, cwd, unknown);
    }
    found
}

/// Asks a worker whether `paths` exist under `cwd`.
fn check(s: &mut AppState, cwd: PathBuf, paths: Vec<String>) {
    let l = &s.terminal.links.latest;
    if let Some(w) = s.services.waker() {
        l.set_waker(w);
    }
    let h = home();
    l.request((cwd, paths, h), |(cwd, paths, h)| {
        let answers = paths
            .into_iter()
            .map(|p| {
                let there = detect::resolve(&p, &cwd, Some(&h)).exists();
                (p, there)
            })
            .collect();
        (cwd, answers)
    });
}

/// Pointer moved over cell (`row`, `col`) with ⌘ held or not: sets or clears the hover. True
/// when it changed (the caller commits only then).
pub fn hover(s: &mut AppState, row: u16, col: u16, cmd: bool) -> bool {
    let next = if cmd {
        s.terminal.links.pending_at = Some((row, col));
        let id = s.terminal.active;
        link_at(s, row, col).and_then(|span| {
            Some(Hover {
                session: id?,
                row,
                span,
            })
        })
    } else {
        s.terminal.links.pending_at = None;
        None
    };
    if s.terminal.links.hover != next {
        s.terminal.links.hover = next;
        true
    } else {
        false
    }
}

/// ⌘ released, focus lost or the tab changed.
pub fn clear_hover(s: &mut AppState) {
    s.terminal.links.hover = None;
    s.terminal.links.pending_at = None;
}

/// Lands existence answers; re-reads the hover if the pointer still waits on one.
pub fn poll(s: &mut AppState, tx: &mut Tx) -> bool {
    let mut changed = false;
    if let Some((cwd, answers)) = s.terminal.links.latest.take() {
        for (p, there) in answers {
            s.terminal.links.exists.insert((cwd.clone(), p), there);
        }
        if let Some((row, col)) = s.terminal.links.pending_at {
            changed |= hover(s, row, col, true);
        }
    } else if s.terminal.links.latest.is_pending() && s.services.waker().is_none() {
        tx.wake_after(Duration::from_millis(16));
    }
    let l = &mut s.terminal.links;
    if l.seen != l.hover {
        l.seen.clone_from(&l.hover);
        changed = true;
    }
    changed
}

fn toast(s: &mut AppState, title: String, body: Option<String>) {
    s.toasts.push(ToastSpec {
        key: "terminal-link".to_owned(),
        title,
        body,
        kind: ToastKind::Failure,
        action: None,
    });
}

/// ⌘-click: opens `span` (see the module docs for where each kind goes).
pub fn open(s: &mut AppState, span: &LinkSpan, tx: &mut Tx) {
    clear_hover(s);
    match &span.target {
        LinkTarget::Url(u) => {
            let lower = u.to_ascii_lowercase();
            if lower.starts_with("http://") || lower.starts_with("https://") {
                if let Err(e) = tx.open_url(u) {
                    toast(s, "Couldn't open the link".to_owned(), Some(e.to_string()));
                }
            } else if let Some(rest) = lower.strip_prefix("file://") {
                // `file://host/path`: the path starts at the first `/` after the host.
                let at = u.len() - rest.len();
                let path = u[at..].find('/').map_or("/", |i| &u[at + i..]);
                system_open(s, PathBuf::from(percent_decode(path)));
            } else {
                let scheme = u.split(':').next().unwrap_or_default();
                toast(
                    s,
                    format!("{scheme}: links aren't opened"),
                    Some(format!(
                        "Only http, https and file links open from the terminal: {u}"
                    )),
                );
            }
        }
        LinkTarget::File { path, .. } => {
            let cwd = s
                .terminal
                .active_session()
                .map_or_else(home, |t| t.current_cwd().to_path_buf());
            let abs = detect::resolve(path, &cwd, Some(&home()));
            let sql = abs
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("sql"));
            if sql {
                crate::features::query::files::open_path(s, &abs);
            } else {
                system_open(s, abs);
            }
        }
    }
}

/// Hands `path` to the system's opener (`open` on macOS, `xdg-open` elsewhere). Recorded in
/// `system_opens`; nothing runs in tests or headless runs.
pub fn system_open(s: &mut AppState, path: PathBuf) {
    s.terminal.system_opens.push(path.clone());
    if cfg!(test) || rune::is_headless() {
        return;
    }
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    match std::process::Command::new(opener).arg(&path).spawn() {
        Ok(mut child) => {
            // Reap it off the UI thread.
            let _ = std::thread::Builder::new()
                .name("wb-open".into())
                .spawn(move || {
                    let _ = child.wait();
                });
        }
        Err(e) => toast(
            s,
            format!("Couldn't open {}", display_name(&path)),
            Some(e.to_string()),
        ),
    }
}

fn display_name(p: &Path) -> String {
    p.file_name().map_or_else(
        || p.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// `%20` and friends in a `file://` path.
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(hex) = s.get(i + 1..i + 3)
            && let Ok(v) = u8::from_str_radix(hex, 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The hovered link: an underline under its cells, carrying the pointer cursor and the
/// target as its tooltip.
pub fn hover_layer(l: &LinkState, id: SessionId, snap: &GridSnapshot, m: Metrics) -> Option<El> {
    let h = l.hover.as_ref().filter(|h| h.session == id)?;
    if h.row >= snap.size.rows {
        return None;
    }
    let (x, w) = (
        h.span.start as f32 * m.cell_w,
        (h.span.end - h.span.start) as f32 * m.cell_w,
    );
    let label = h.span.label();
    Some(
        el().key("terminal/link-hover")
            .role("link")
            .label(label.clone())
            .help(label)
            .absolute(x, h.row as f32 * m.cell_h)
            .size(w, m.cell_h)
            .cursor(rune::Cursor::Pointer)
            .child(
                el().absolute(0.0, m.cell_h - 2.0)
                    .size(w, 1.0)
                    .fill(brand::PRIMARY_300)
                    .a11y_hidden(),
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_urls_decode() {
        assert_eq!(percent_decode("/a%20b/c.txt"), "/a b/c.txt");
        assert_eq!(percent_decode("/plain%"), "/plain%");
        assert_eq!(percent_decode("/x%zz"), "/x%zz");
    }
}
