//! Cancel (WB-027): ⌘. or the status line's Cancel button stops the running statement, and the
//! line says honestly how it ended.
//!
//! - `HttpDirect` (`CancelKind::KillQuery`): the worker drops the response stream (a SELECT
//!   stops server-side), then `wb_query::cancel::cancel_http` sends `KILL QUERY … ASYNC` on a
//!   fresh sessionless connection and watches `system.processes` for up to 5 s: `Cancelled`,
//!   `StillRunning` (Retry and `KILL … SYNC`), or a refused kill (its code, and Retry). A stream
//!   that ended before the cancel landed keeps its results ("finished before cancel").
//! - `ChctlQueryApi` (`CancelKind::KillProcess`): dropping the stream kills the child, so the
//!   statement is `Abandoned`: it may still complete on the service. "Show running queries"
//!   lists the user's queries from `system.processes` as a new result entry.
//! - Writes on any route add "Rows already written are not rolled back."
//!
//! Rows received before a cancel stay in the grid; Run All stops at a cancelled statement.
//! Closing a tab or switching its target while it runs cancels first.
//!
//! Keys: `query/cancel`, `query/cancel-notice`, `query/cancel-retry`, `query/cancel-sync`,
//! `query/show-running`.

use std::sync::Arc;
use std::time::SystemTime;

use rune::{Color, El, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};
use tokio::sync::watch;
use wb_core::Location;
use wb_query::cancel::{CANCEL_WAIT, CancelOutcome, KillMode, cancel_http, kill_and_confirm};
use wb_query::error::QueryError;
use wb_query::progress::{POLL_EVERY, ProgressPoller, RunStats};
use wb_query::session::Session;
use wb_query::split::StatementKind;
use wb_query::transport::{
    CancelKind, ProgressSource, QueryEvent, QueryRequest, QueryTransport, Route,
};

use super::state::{Msg, ResultEntry, RunState};
use super::status::{
    Emit, End, StatusLive, StatusMsg, TabStatus, cancelled, final_line, fmt_elapsed, forward,
};
use crate::action::Action;
use crate::feature::ViewCtx;
use crate::shell::TabId;
use crate::state::AppState;

/// The user's own running queries (Query API "Show running queries").
pub const SHOW_RUNNING_SQL: &str =
    "SELECT query_id, elapsed, read_rows, query FROM system.processes WHERE user = currentUser()";

/// What it takes to kill again after the run (Retry, `KILL … SYNC`).
#[derive(Clone)]
pub struct Retry {
    pub transport: Arc<dyn QueryTransport>,
    pub query_id: String,
    pub cluster: bool,
}

impl std::fmt::Debug for Retry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Retry")
            .field("query_id", &self.query_id)
            .field("cluster", &self.cluster)
            .finish_non_exhaustive()
    }
}

/// How a statement's cancel ended, as the status line shows it.
#[derive(Debug)]
pub struct CancelNote {
    pub outcome: CancelOutcome,
    /// The statement writes (`StatementKind::writes`): rows already written stay.
    pub writes: bool,
    /// Set for `StillRunning` and a refused kill on `HttpDirect`.
    pub retry: Option<Retry>,
    /// A Retry / `KILL … SYNC` is in flight.
    pub busy: bool,
}

fn running_tab(s: &AppState) -> Result<(), &'static str> {
    let id = super::active(s).ok_or("no query tab is active")?;
    match s.query.tabs.get(&id) {
        Some(t) if t.running() => Ok(()),
        _ => Err("nothing is running"),
    }
}

pub static CANCEL: Action = Action {
    id: "query.cancel",
    title: "Cancel running query",
    section: "Query",
    keywords: &["stop", "kill", "abort"],
    shortcut: Some("cmd+."),
    enabled: running_tab,
    run: |s, _| {
        if let Some(id) = super::active(s) {
            request(s, id);
        }
    },
    ..Action::BASE
};

/// ⌘., the Cancel button, a target switch: asks the run's worker to stop. Nothing when the tab
/// is not running (or is already cancelling).
pub fn request(s: &mut AppState, id: TabId) {
    let Some(t) = s.query.tabs.get_mut(&id) else {
        return;
    };
    if !t.running() || t.status.cancelling {
        return;
    }
    if let Some(tx) = &t.status.cancel {
        let _ = tx.send(true);
        t.status.cancelling = true;
    }
}

/// The run is over: no cancel switch until the next.
pub fn run_over(st: &mut TabStatus) {
    st.cancel = None;
    st.cancelling = false;
}

/// The tab is closing mid-run: signal the worker to cancel and let it finish its kill on its
/// own. `false` when there is nothing to signal (the caller aborts the worker instead).
pub fn stop_detached(st: &mut TabStatus) -> bool {
    match st.cancel.take() {
        Some(tx) => tx.send(true).is_ok(),
        None => false,
    }
}

/// How one statement ended, for the run loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ran {
    Ok,
    Failed,
    /// Cancelled (or cancel arrived as it finished): the run stops here.
    Stopped,
}

/// The run worker's view of one statement.
pub struct StatementCtx<'a> {
    pub tab: TabId,
    pub run: u64,
    pub index: usize,
    pub transport: &'a Arc<dyn QueryTransport>,
    /// A Cloud target: `ON CLUSTER default` and every replica's `system.processes`.
    pub cluster: bool,
    pub live: &'a StatusLive,
    pub writes: bool,
}

/// Runs one statement on the tab's session: streams it through [`forward`] (with a
/// `ProgressPoller` when the server has no in-band progress), and on ⌘. stops it as the
/// module docs say, emitting the outcome before the terminal `Cancelled` event.
pub async fn run_statement(
    session: &mut Session,
    q: QueryRequest,
    cx: StatementCtx<'_>,
    cancel: &mut watch::Receiver<bool>,
    emit: Emit<'_>,
) -> Ran {
    let ids = (cx.tab, cx.run, cx.index);
    let query_id = q.query_id.clone();
    let res = tokio::select! {
        biased;
        _ = cancelled(cancel) => None,
        r = session.run(cx.transport.as_ref(), q) => Some(r),
    };
    let caps = cx.transport.capabilities();
    let (end, stats) = match res {
        Some(Err(e)) => {
            emit(event(ids, QueryEvent::Failed(e)), true);
            return Ran::Failed;
        }
        None => (End::Cancelled, RunStats::default()),
        Some(Ok(stream)) => {
            let (poller, rx) = match caps.progress {
                ProgressSource::ProcessesPoll => {
                    let t = cx.transport.clone();
                    let (h, rx) =
                        ProgressPoller::spawn(t, query_id.clone(), cx.cluster, POLL_EVERY);
                    (Some(h), Some(rx))
                }
                _ => (None, None),
            };
            let out = forward(stream, rx, cx.live, caps.progress, cancel, ids, emit).await;
            if let Some(h) = poller {
                h.abort();
            }
            out
        }
    };
    match end {
        End::Cancelled => {
            let outcome = match caps.cancel {
                CancelKind::KillQuery => {
                    match cancel_http(cx.transport.as_ref(), &query_id, cx.cluster, CANCEL_WAIT)
                        .await
                    {
                        // The stream was still open when it was dropped: nothing is left.
                        CancelOutcome::FinishedFirst => CancelOutcome::Cancelled,
                        o => o,
                    }
                }
                CancelKind::KillProcess => CancelOutcome::Abandoned,
            };
            let retry = matches!(
                outcome,
                CancelOutcome::StillRunning | CancelOutcome::Failed(_)
            )
            .then(|| Retry {
                transport: cx.transport.clone(),
                query_id: query_id.clone(),
                cluster: cx.cluster,
            });
            let may_complete = outcome != CancelOutcome::Cancelled;
            let (tab, run, index) = ids;
            emit(
                Msg::Status(StatusMsg::Stats {
                    tab,
                    run,
                    index,
                    stats,
                }),
                false,
            );
            let note = CancelNote {
                outcome,
                writes: cx.writes,
                retry,
                busy: false,
            };
            emit(
                Msg::Status(StatusMsg::Cancel {
                    tab,
                    run,
                    index,
                    note,
                }),
                false,
            );
            let e = QueryError::Cancelled { may_complete };
            emit(event(ids, QueryEvent::Failed(e)), true);
            Ran::Stopped
        }
        // It ended before the cancel was seen: the results stand, and Run All stops.
        _ if *cancel.borrow() => {
            let (tab, run, index) = ids;
            let note = CancelNote {
                outcome: CancelOutcome::FinishedFirst,
                writes: cx.writes,
                retry: None,
                busy: false,
            };
            emit(
                Msg::Status(StatusMsg::Cancel {
                    tab,
                    run,
                    index,
                    note,
                }),
                true,
            );
            Ran::Stopped
        }
        End::Finished | End::Capped => Ran::Ok,
        End::Failed => Ran::Failed,
    }
}

fn event((tab, run, index): (TabId, u64, usize), ev: QueryEvent) -> Msg {
    Msg::Event {
        tab,
        run,
        index,
        ev,
    }
}

/// Retry (`ASYNC`) or `KILL … SYNC` for the entry with `query_id`, after its run.
pub fn retry(s: &mut AppState, id: TabId, query_id: &str, mode: KillMode) {
    let Some(handle) = s.services.runtime_handle() else {
        return;
    };
    let wake = crate::services::wake(&s.services);
    let sender = s.query.tx.clone();
    let Some(note) = s.query.tabs.get_mut(&id).and_then(|t| {
        t.results
            .entries
            .iter_mut()
            .find(|e| e.query_id.as_deref() == Some(query_id))
            .and_then(|e| e.status.cancel.as_mut())
    }) else {
        return;
    };
    let (Some(r), false) = (note.retry.clone(), note.busy) else {
        return;
    };
    note.busy = true;
    let writes = note.writes;
    handle.spawn(async move {
        let outcome = kill_and_confirm(
            r.transport.as_ref(),
            &r.query_id,
            r.cluster,
            mode,
            CANCEL_WAIT,
        )
        .await;
        let again = matches!(
            outcome,
            CancelOutcome::StillRunning | CancelOutcome::Failed(_)
        );
        let note = CancelNote {
            outcome,
            writes,
            retry: again.then(|| r.clone()),
            busy: false,
        };
        let _ = sender.send(Msg::Status(StatusMsg::Retried {
            tab: id,
            query_id: r.query_id.clone(),
            note,
        }));
        wake();
    });
}

/// "Show running queries" (Query API): the user's queries in `system.processes`, as a new
/// result entry on the tab's own transport.
pub fn show_running(s: &mut AppState, id: TabId) {
    let Some(t) = s.query.tabs.get(&id) else {
        return;
    };
    if t.running() {
        return;
    }
    let Some(target_id) = t.target.clone() else {
        return;
    };
    let Some(target) = s.inventory.store.get(&target_id).cloned() else {
        return;
    };
    let Some(handle) = s.services.runtime_handle() else {
        return;
    };
    let resolver = s.query.resolver.clone();
    let target_name = target.display_name.clone();
    let wake = crate::services::wake(&s.services);
    let sender = s.query.tx.clone();
    let run_id = s.query.next_run;
    s.query.next_run += 1;
    let t = s.query.tab_mut(id);
    let route = t.route.unwrap_or(Route::QueryApi);
    let mut entry = ResultEntry::new(SHOW_RUNNING_SQL.into(), StatementKind::Select, 0..0);
    entry.range = None;
    let index = t.results.entries.len();
    t.results.entries.push(entry);
    t.results.active = index;
    let q = QueryRequest::internal(SHOW_RUNNING_SQL, Default::default()).tag("processes");
    let query_id = q.query_id.clone();
    let task = handle.spawn(async move {
        let send = |m: Msg| {
            let _ = sender.send(m);
            wake();
        };
        send(Msg::Begin {
            tab: id,
            run: run_id,
            index: 0,
            query_id,
        });
        let ev = |ev| Msg::Event {
            tab: id,
            run: run_id,
            index: 0,
            ev,
        };
        match resolver(&target) {
            Err(e) => send(ev(QueryEvent::Failed(QueryError::Connect {
                message: e.to_string(),
                hint: wb_query::error::ConnectHint::None,
            }))),
            Ok(r) => match r.transport.execute(q).await {
                Err(e) => send(ev(QueryEvent::Failed(e))),
                Ok(mut stream) => {
                    while let Some(e) = stream.next().await {
                        let end = matches!(
                            e,
                            QueryEvent::Finished(_)
                                | QueryEvent::Capped { .. }
                                | QueryEvent::Failed(_)
                        );
                        send(ev(e));
                        if end {
                            break;
                        }
                    }
                }
            },
        }
        send(Msg::Done {
            tab: id,
            run: run_id,
            session: None,
        });
    });
    let database = t.database.clone();
    t.run = Some(RunState {
        id: run_id,
        route,
        entries: vec![index],
        task: Some(task),
        target: target_id,
        target_name,
        database,
        started: SystemTime::now(),
    });
}

/// The status line's Cancel button.
pub fn button(id: TabId, k: &Kit) -> El {
    Button::new("■ Cancel")
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small)
        .shortcut("⌘.")
        .on_press(move |s: &mut AppState| request(s, id))
        .build(k)
        .key("query/cancel")
}

fn small(label: &str) -> Button {
    Button::new(label).control_size(ControlSize::Small)
}

/// What the line says for a cancel: glyph, ink, words.
pub fn notice_text(
    e: &ResultEntry,
    note: &CancelNote,
    service: &str,
    k: &Kit,
) -> (&'static str, Color, String) {
    let elapsed = if note.outcome == CancelOutcome::FinishedFirst {
        e.status.stats.elapsed()
    } else {
        e.status.stats.wall
    };
    let rows = e.rows.len() as u64;
    let kept = match rows {
        0 => String::new(),
        n => format!(
            " Kept {} rows.",
            crate::features::results::entries::spaced(n)
        ),
    };
    let (g, ink, mut words) = match &note.outcome {
        CancelOutcome::Cancelled => (
            "○",
            k.c.text_muted,
            format!(
                "Cancelled after {}: gone from system.processes.{kept}",
                fmt_elapsed(elapsed)
            ),
        ),
        CancelOutcome::FinishedFirst => {
            let (g, ink, line) = final_line(e, k);
            (g, ink, format!("{line} · finished before cancel"))
        }
        CancelOutcome::StillRunning => (
            "◐",
            k.c.warning.fg,
            format!("Cancel requested; the server is still stopping.{kept}"),
        ),
        CancelOutcome::Abandoned => {
            let check = if note.writes {
                " Check before running it again."
            } else {
                ""
            };
            // We don't know how it ended: the vocabulary's faint ?, not a transition.
            (
                "?",
                k.c.text_faint,
                format!(
                    "Stopped waiting. The Cloud Query API may still complete this statement on \
                     {service}.{check}{kept}"
                ),
            )
        }
        CancelOutcome::Failed(err) => {
            let why = match err {
                QueryError::Server(se) => match &se.name {
                    Some(n) => format!("Code {} {n}", se.code),
                    None => format!("Code {}", se.code),
                },
                other => other.to_string(),
            };
            (
                "✕",
                k.c.danger.fg,
                format!("Cancel failed: {why}. The statement may still be running."),
            )
        }
    };
    if note.writes && note.outcome != CancelOutcome::FinishedFirst {
        words.push_str(" Rows already written are not rolled back.");
    }
    (g, ink, words)
}

/// The cancel was asked for but the server hasn't confirmed it: still in `system.processes`, or
/// the kill was refused. The Messages tab says "Cancelling…" until a Retry confirms it.
pub fn unconfirmed(e: &ResultEntry) -> bool {
    e.status.cancel.as_ref().is_some_and(|n| {
        matches!(
            n.outcome,
            CancelOutcome::StillRunning | CancelOutcome::Failed(_)
        )
    })
}

/// The status line for an entry whose run was cancelled.
pub fn notice(
    s: &AppState,
    id: TabId,
    e: &ResultEntry,
    note: &CancelNote,
    bar: El,
    vcx: &mut ViewCtx<'_>,
) -> El {
    let k = vcx.th.kit;
    let service = s
        .query
        .tabs
        .get(&id)
        .and_then(|t| t.target.as_ref())
        .and_then(|t| s.inventory.store.get(t))
        .filter(|t| matches!(t.location, Location::Cloud { .. }))
        .map_or_else(|| "the service".to_owned(), |t| t.display_name.clone());
    let (g, ink, words) = notice_text(e, note, &service, k);
    let mut bar = bar
        .child(
            text(g)
                .key("query/status/glyph")
                .font(k.ty.small_medium)
                .color(ink),
        )
        .child(
            col().grow(1.0).shrink().child(
                text(words)
                    .key("query/cancel-notice")
                    .font(k.ty.small)
                    .color(k.c.text_base)
                    .wrap(),
            ),
        );
    let qid = e.query_id.clone().unwrap_or_default();
    let busy = note.busy;
    let mut buttons = row().gap(6.0).center_y().flex_wrap();
    match &note.outcome {
        CancelOutcome::StillRunning | CancelOutcome::Failed(_) if note.retry.is_some() => {
            let q1 = qid.clone();
            buttons = buttons
                .child(
                    // It sends the cancel again, so it says so (FU-12 11).
                    small("Cancel again")
                        .variant(ButtonVariant::Outline)
                        .disabled(busy)
                        .on_press(move |s: &mut AppState| retry(s, id, &q1, KillMode::Async))
                        .build(k)
                        .key("query/cancel-retry"),
                )
                .child(
                    small("Kill (SYNC)…")
                        .variant(ButtonVariant::Neutral)
                        .help("KILL QUERY … SYNC: waits until the server has stopped it")
                        .disabled(busy)
                        .on_press(move |s: &mut AppState| retry(s, id, &qid, KillMode::Sync))
                        .build(k)
                        .key("query/cancel-sync"),
                );
        }
        CancelOutcome::Abandoned => {
            let running = s.query.tabs.get(&id).is_some_and(|t| t.running());
            buttons = buttons.child(
                small("Show running queries")
                    .variant(ButtonVariant::Outline)
                    .disabled(running)
                    .on_press(move |s: &mut AppState| show_running(s, id))
                    .build(k)
                    .key("query/show-running"),
            );
        }
        _ => return bar,
    }
    bar = bar.child(el().w(8.0)).child(buttons);
    bar
}
