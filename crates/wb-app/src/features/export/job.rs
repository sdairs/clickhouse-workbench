//! Export jobs: one worker task per export on the app's runtime, its progress landing through a
//! channel, the dock's **Exports** tab, cancel (WB-027's path: `KILL QUERY` on HTTP, killing the
//! child on the Query API) and the toast when it ends.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use rune::{Cx, El, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant};
use tokio::sync::oneshot;
use wb_core::jobs::JobError;
use wb_core::{JobState, SafetyPolicy};
use wb_query::error::{ConnectHint, QueryError};
use wb_query::export::{ExportDone, ExportError, ExportFormat, ExportProgress, export};
use wb_query::transport::{QueryRequest, Route};

use super::{DOCK_ID, Source};
use crate::feature::{DockItem, ViewCtx};
use crate::features::jobs::{ToastKind, ToastSpec, elapsed, status_icon};
use crate::features::results::entries::spaced;
use crate::state::AppState;

/// Progress is sent at most this often.
pub const PROGRESS_EVERY: Duration = Duration::from_millis(100);

/// Where an export stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportState {
    Running,
    Done,
    Failed,
    Cancelled,
}

/// One export.
pub struct ExportJob {
    pub id: u64,
    /// The file name ("orders.parquet").
    pub file: String,
    pub path: PathBuf,
    pub format: ExportFormat,
    pub target_name: String,
    pub route: Option<Route>,
    pub query_id: String,
    pub state: ExportState,
    pub progress: ExportProgress,
    /// App time it started, and seconds it took once ended.
    pub started: f64,
    pub secs: Option<f64>,
    pub done: Option<ExportDone>,
    pub error: Option<String>,
    /// Asks the worker to cancel.
    pub cancel: Option<oneshot::Sender<()>>,
    /// What it exported, for Retry.
    pub source: Option<Source>,
}

impl ExportJob {
    /// "Export <file>": the one wording for an export, in toasts and rows.
    pub fn title(&self) -> String {
        format!("Export {}", self.file)
    }

    /// The row's title: "Export" and the file's stem cut in the middle, so its start and its
    /// timestamp both show (the full path is the tooltip).
    pub fn row_title(&self) -> String {
        let stem = self
            .path
            .file_stem()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.file.clone());
        format!("Export {}", middle_cut(&stem, ROW_STEM))
    }

    pub fn elapsed(&self, now: f64) -> f64 {
        self.secs.unwrap_or((now - self.started).max(0.0))
    }

    /// WB-010's job state, for its status glyph.
    pub fn job_state(&self) -> JobState {
        match self.state {
            ExportState::Running => JobState::Running {
                step: 0,
                attempt: 1,
            },
            ExportState::Done => JobState::Succeeded,
            ExportState::Failed => JobState::Failed {
                error: JobError::new("export", self.error.clone().unwrap_or_default()),
                maybe_applied: false,
            },
            ExportState::Cancelled => JobState::Cancelled,
        }
    }

    /// One line on where it stands.
    pub fn status_line(&self) -> String {
        match self.state {
            ExportState::Running => {
                let mut s = format!(
                    "{} · {} written",
                    self.format.label(),
                    bytes_text(self.progress.bytes)
                );
                if let Some(r) = self.progress.read_rows.filter(|r| *r > 0) {
                    s.push_str(&format!(" · {} rows read", spaced(r)));
                }
                s
            }
            ExportState::Done => done_summary(self),
            ExportState::Failed => self.error.clone().unwrap_or_else(|| "Failed".into()),
            ExportState::Cancelled => match self.route {
                Some(Route::QueryApi) => "Cancelled; the server may still complete it".into(),
                _ => "Cancelled".into(),
            },
        }
    }
}

/// `512 B`, `12.3 MiB`, `2.1 GiB`.
pub fn bytes_text(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

/// Characters of the stem a row shows.
const ROW_STEM: usize = 24;

/// `s` cut to `n` characters with "…" in the middle.
pub fn middle_cut(s: &str, n: usize) -> String {
    let c: Vec<char> = s.chars().collect();
    if c.len() <= n || n < 5 {
        return s.to_owned();
    }
    let head = (n - 1) / 2;
    let tail = n - 1 - head;
    let mut out: String = c[..head].iter().collect();
    out.push('…');
    out.extend(&c[c.len() - tail..]);
    out
}

/// "Exported 40 123 456 rows (2.1 GiB)" (the row's title and the toast's carry the file).
pub fn done_summary(j: &ExportJob) -> String {
    let bytes = j.done.as_ref().map_or(j.progress.bytes, |d| d.bytes);
    match j.done.as_ref().and_then(|d| d.rows) {
        Some(r) => format!(
            "Exported {} {} ({})",
            spaced(r),
            if r == 1 { "row" } else { "rows" },
            bytes_text(bytes)
        ),
        None => format!("Exported {}", bytes_text(bytes)),
    }
}

/// What a worker sends.
pub enum Msg {
    Progress {
        id: u64,
        p: ExportProgress,
    },
    Done {
        id: u64,
        result: Result<ExportDone, ExportError>,
    },
}

/// Starts exporting `src` as `f` to `path`, and opens the dock on Exports.
pub fn start(s: &mut AppState, src: Source, f: ExportFormat, path: PathBuf) -> u64 {
    let id = s.export.next_id;
    s.export.next_id += 1;
    let target = s.inventory.store.get(&src.target).cloned();
    let route = super::menu::route(s, &src);
    let file = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "export".into());
    let mut q = QueryRequest::user(src.sql.clone());
    q.database = src.database.clone();
    q.settings = src.settings.clone();
    if let Some(t) = &target {
        q.readonly = SafetyPolicy::new(&s.env_tags.tags).query_readonly_default(t);
    }
    let mut job = ExportJob {
        id,
        file,
        path: path.clone(),
        format: f,
        target_name: target
            .as_ref()
            .map(|t| t.display_name.clone())
            .unwrap_or_default(),
        route,
        query_id: q.query_id.clone(),
        state: ExportState::Running,
        progress: ExportProgress::default(),
        started: s.export.now,
        secs: None,
        done: None,
        error: None,
        cancel: None,
        source: Some(src.clone()),
    };
    let (Some(target), Some(handle)) = (target, s.services.runtime_handle()) else {
        job.state = ExportState::Failed;
        job.secs = Some(0.0);
        job.error = Some("The target isn't available".into());
        s.export.jobs.push(job);
        return id;
    };
    let (cancel_tx, cancel_rx) = oneshot::channel();
    job.cancel = Some(cancel_tx);
    let resolver = s.query.resolver.clone();
    let sender = s.export.tx.clone();
    let wake = crate::services::wake(&s.services);
    handle.spawn(async move {
        let send = |m: Msg| {
            let _ = sender.send(m);
            wake();
        };
        let result = match resolver(&target) {
            Err(e) => Err(ExportError::Query(QueryError::Connect {
                message: e.to_string(),
                hint: ConnectHint::None,
            })),
            Ok(r) => {
                let t = r.transport;
                let qid = q.query_id.clone();
                let last = std::sync::Mutex::new(None::<Instant>);
                let progress = |p: ExportProgress| {
                    let mut l = last
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if l.is_none_or(|at| at.elapsed() >= PROGRESS_EVERY) {
                        *l = Some(Instant::now());
                        let _ = sender.send(Msg::Progress { id, p });
                        wake();
                    }
                };
                let fut = export(&*t, q, f, &path, progress);
                tokio::pin!(fut);
                tokio::select! {
                    r = &mut fut => r,
                    _ = cancel_rx => {
                        let _ = t.cancel(&qid).await;
                        fut.await
                    }
                }
            }
        };
        send(Msg::Done { id, result });
    });
    s.export.jobs.push(job);
    s.shell.dock.open = true;
    s.shell.dock.active = Some(DOCK_ID.to_owned());
    s.shell.sync();
    id
}

/// Asks export `id` to stop.
pub fn cancel(s: &mut AppState, id: u64) {
    if let Some(j) = s.export.jobs.iter_mut().find(|j| j.id == id)
        && let Some(c) = j.cancel.take()
    {
        let _ = c.send(());
    }
}

/// The newest finished export.
pub fn last_done(s: &AppState) -> Option<u64> {
    s.export
        .jobs
        .iter()
        .rev()
        .find(|j| j.state == ExportState::Done)
        .map(|j| j.id)
}

/// Shows export `id`'s file in Finder (never in tests or on a fake chctl).
pub fn reveal(s: &mut AppState, id: u64) {
    let Some(j) = s.export.job(id) else {
        return;
    };
    if cfg!(test) || s.services.is_fake() {
        return;
    }
    let _ = std::process::Command::new("open")
        .arg("-R")
        .arg(&j.path)
        .spawn();
}

/// The one "Reveal in Finder" label (rows and the toast).
pub const REVEAL: &str = "Reveal in Finder";

/// Retry: the failed export again, to the same file.
pub fn retry(s: &mut AppState, id: u64) {
    let Some(j) = s.export.job(id) else {
        return;
    };
    let (Some(src), f, path) = (j.source.clone(), j.format, j.path.clone()) else {
        return;
    };
    start(s, src, f, path);
}

/// The message a failed export shows.
fn failure(e: &ExportError, bytes: u64) -> String {
    match e {
        ExportError::Server(se) if bytes > 0 => format!(
            "The server reported an error at the end of the stream: Code {}: {}",
            se.code, se.message
        ),
        e => e.to_string(),
    }
}

/// Lands worker messages, raises a toast for each export that ended, and keeps the elapsed
/// column ticking while the Exports tab shows a running export.
pub fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    s.export.now = now;
    let mut changed = false;
    while let Ok(m) = s.export.rx.try_recv() {
        changed = true;
        match m {
            Msg::Progress { id, p } => {
                if let Some(j) = s.export.jobs.iter_mut().find(|j| j.id == id)
                    && j.state == ExportState::Running
                {
                    j.progress = p;
                }
            }
            Msg::Done { id, result } => finish(s, id, result, now),
        }
    }
    let running = s.export.running() > 0;
    let showing = s.shell.dock.open && s.shell.dock.active.as_deref() == Some(DOCK_ID);
    let second = (running && showing).then(|| now.max(0.0) as u64);
    if second != s.export.shown_second {
        s.export.shown_second = second;
        changed = true;
    }
    if running {
        let next = if s.services.waker().is_none() {
            // Headless and tests have no waker: look again soon while an export runs.
            Duration::from_millis(16)
        } else {
            Duration::from_secs_f64((now.floor() + 1.0 - now).max(0.0))
        };
        tx.wake_after(next);
    }
    changed
}

fn finish(s: &mut AppState, id: u64, result: Result<ExportDone, ExportError>, now: f64) {
    let Some(j) = s.export.jobs.iter_mut().find(|j| j.id == id) else {
        return;
    };
    j.cancel = None;
    j.secs = Some((now - j.started).max(0.0));
    let toast = match result {
        Ok(d) => {
            j.progress.bytes = d.bytes;
            j.done = Some(d);
            j.state = ExportState::Done;
            ToastSpec {
                key: format!("export-{id}"),
                title: j.title(),
                body: Some(done_summary(j)),
                kind: ToastKind::Success,
                action: Some((REVEAL, "export.reveal")),
            }
        }
        Err(e) if e.is_cancelled() => {
            j.state = ExportState::Cancelled;
            ToastSpec {
                key: format!("export-{id}"),
                title: j.title(),
                body: Some(match j.route {
                    Some(Route::QueryApi) => {
                        "Cancelled; the server may still complete the statement.".to_owned()
                    }
                    _ => "Cancelled.".to_owned(),
                }),
                kind: ToastKind::Info,
                action: None,
            }
        }
        Err(e) => {
            let msg = failure(&e, j.progress.bytes);
            j.error = Some(msg.clone());
            j.state = ExportState::Failed;
            ToastSpec {
                key: format!("export-{id}"),
                title: j.title(),
                body: Some(format!("Failed: {msg} No file was written.")),
                kind: ToastKind::Failure,
                action: None,
            }
        }
    };
    s.toasts.push(toast);
}

/// The dock item, once any export ran: "Exports", badged with the running count.
pub fn dock_items(s: &AppState) -> Vec<DockItem> {
    if s.export.jobs.is_empty() {
        return Vec::new();
    }
    let n = s.export.running();
    vec![DockItem {
        id: DOCK_ID.to_owned(),
        title: "Exports".to_owned(),
        badge: (n > 0).then(|| n.to_string()),
    }]
}

/// The Exports tab: one row per export, newest first.
pub fn dock_view(s: &AppState, _: &str, _: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    if s.export.jobs.is_empty() {
        return crate::shell::empty_state(
            k,
            "export/empty",
            "No exports yet",
            crate::shell::empty_detail(k, "Export ▾ above a result streams it to a file."),
        );
    }
    let rows = s.export.jobs.iter().rev().map(|j| job_row(s, j, vcx));
    col()
        .key("export/jobs")
        .role("list")
        .label("Exports")
        .w_full()
        .h_full()
        .min_h(0.0)
        .padding(4.0)
        .gap(2.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .children(rows)
}

fn job_row(s: &AppState, j: &ExportJob, vcx: &ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let id = j.id;
    let state = j.job_state();
    let line = j.status_line();
    let mut actions = row().gap(4.0).center_y().w(170.0).justify_end();
    if j.state == ExportState::Running {
        actions = actions.child(
            IconButton::new(k.glyph.close)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label("Cancel")
                .help("Cancel the export; the partial file is removed")
                .on_press(move |s: &mut AppState| cancel(s, id))
                .build(k)
                .key(format!("export/job/{id}/cancel")),
        );
    }
    if j.state == ExportState::Failed {
        let err = line.clone();
        actions = actions
            .child(
                Button::new("Retry")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .disabled(j.source.is_none())
                    .on_press(move |s: &mut AppState| retry(s, id))
                    .build(k)
                    .key(format!("export/job/{id}/retry")),
            )
            .child(
                IconButton::new(k.glyph.copy)
                    .variant(IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .label("Copy error")
                    .help("Copy error")
                    .on_press_tx(move |_: &mut AppState, tx: &mut Tx| tx.copy(err.clone()))
                    .build(k)
                    .key(format!("export/job/{id}/copy-error")),
            );
    }
    if j.state == ExportState::Done {
        actions = actions.child(
            Button::new(REVEAL)
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut AppState| reveal(s, id))
                .build(k)
                .key(format!("export/job/{id}/reveal")),
        );
    }
    let cell = |t: String, w: f32, c| text(t).font(k.ty.ui).color(c).truncate().w(w).a11y_hidden();
    let _ = s;
    k.interactive(
        row()
            .key(format!("export/job/{id}"))
            .role("row")
            .label(format!("{}: {}", j.title(), state.key()))
            .description(line.clone())
            .w_full()
            .h(32.0)
            .px(8.0)
            .gap(10.0)
            .center_y()
            .radius(k.radius.md)
            .child(status_icon(th, &state))
            .child(
                text(j.row_title())
                    .font(k.ty.ui_medium)
                    .color(k.c.text_strong)
                    .truncate()
                    .w(220.0)
                    .help(format!("{} · query_id {}", j.path.display(), j.query_id))
                    .a11y_hidden(),
            )
            .child(cell(j.target_name.clone(), 140.0, k.c.text_muted))
            .child(
                text(line.clone())
                    .key(format!("export/job/{id}/status"))
                    .font(k.ty.ui)
                    .color(k.c.text_base)
                    .truncate()
                    .help_when_truncated(line)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            )
            .child(
                el().w(64.0).child(
                    text(elapsed(j.elapsed(s.export.now)))
                        .font(k.ty.mono)
                        .color(k.c.text_faint)
                        .a11y_hidden(),
                ),
            )
            .child(actions),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_sizes() {
        assert_eq!(bytes_text(512), "512 B");
        assert_eq!(bytes_text(12_900_000), "12.3 MiB");
        assert_eq!(bytes_text(2_254_857_830), "2.1 GiB");
    }

    /// FU-11 item 14: rows cut the stem in the middle, keeping its start and its timestamp.
    #[test]
    fn middle_cut_keeps_both_ends() {
        assert_eq!(middle_cut("orders", 24), "orders");
        let c = middle_cut("orders_by_country_and_day-20261106-091544", 24);
        assert_eq!(c.chars().count(), 24);
        assert!(c.starts_with("orders_by") && c.ends_with("091544") && c.contains('…'));
    }
}
