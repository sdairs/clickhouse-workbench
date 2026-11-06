//! The run pipeline (WB-025): which statements run ([`plan`]), the requests they become, the
//! worker that sends them one at a time over the tab's `QueryTransport`, and landing its events
//! on the UI thread (results, the session record, `USE`, the error mark, the finished-run log).

use std::ops::Range;
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use rune::Tx;
use wb_core::{Engine, Location, SafetyPolicy, Status, Target, TargetId};
use wb_query::error::{QueryError, ResolveError};
use wb_query::lex::{Tok, tokens};
use wb_query::split::{StatementKind, split, statement_at};
use wb_query::transport::{
    Format, QueryEvent, QueryRequest, QueryTransport, Resolved, Route, SessionId,
};

use super::state::{
    EntryState, FinishedRun, Msg, PlannedStatement, Readiness, ResultEntry, RunMode, RunOutcome,
    RunState,
};
use crate::shell::TabId;
use crate::state::AppState;

/// The statements a run sends, with absolute byte ranges into `text`.
///
/// | Mode | Selection empty | Selection non-empty |
/// | --- | --- | --- |
/// | `Current` | the statement at the caret | the selection's statements |
/// | `All` | every statement | every statement |
pub fn plan(
    text: &str,
    selection: Range<usize>,
    caret: usize,
    mode: RunMode,
) -> Vec<PlannedStatement> {
    let planned = |base: usize, s: &wb_query::split::Statement| PlannedStatement {
        range: base + s.range.start..base + s.range.end,
        kind: s.kind,
        raw_format: s
            .format
            .clone()
            .filter(|_| s.kind.returns_rows() && !s.inline_data),
    };
    match mode {
        RunMode::All => split(text).iter().map(|s| planned(0, s)).collect(),
        RunMode::Current if selection.is_empty() => {
            let stmts = split(text);
            statement_at(text, &stmts, caret)
                .map(|i| vec![planned(0, &stmts[i])])
                .unwrap_or_default()
        }
        RunMode::Current => {
            let (a, b) = (
                selection.start.min(text.len()),
                selection.end.min(text.len()),
            );
            let Some(sel) = text.get(a..b) else {
                return Vec::new();
            };
            split(sel).iter().map(|s| planned(a, s)).collect()
        }
    }
}

/// The resolver until WB-024-b's `ConnectionResolver` lands: it says which targets can run
/// (status and engine, as `ResolveError`) and routes the rest to a transport that explains no
/// query transport is wired for that route yet.
pub fn default_resolver(t: &Target) -> Result<Resolved, ResolveError> {
    match readiness_of(t) {
        Readiness::Ready { route, wakes } => Ok(Resolved {
            transport: Arc::new(Unwired(route)),
            route,
            wakes,
        }),
        Readiness::NotReady(st) => Err(ResolveError::NotReady(st)),
        _ => Err(ResolveError::Unsupported),
    }
}

/// A route with no transport wired yet: every query fails at once with a connect error.
struct Unwired(Route);

#[async_trait::async_trait]
impl QueryTransport for Unwired {
    async fn execute(
        &self,
        _q: QueryRequest,
    ) -> Result<wb_query::transport::QueryStream, QueryError> {
        Err(QueryError::Connect {
            message: match self.0 {
                Route::Http => "no HTTP query transport is wired in this build yet".into(),
                Route::QueryApi => "no Query API transport is wired in this build yet".into(),
            },
            hint: wb_query::error::ConnectHint::None,
        })
    }
    async fn cancel(&self, _query_id: &str) -> Result<(), QueryError> {
        Ok(())
    }
    fn capabilities(&self) -> wb_query::transport::Caps {
        match self.0 {
            Route::Http => wb_query::transport::Caps::HTTP,
            Route::QueryApi => wb_query::transport::Caps::QUERY_API,
        }
    }
}

/// Whether `t` can take queries, from the inventory alone (no IO): Postgres is unsupported,
/// a target that is not running is not ready (an idle Cloud service wakes on its first query),
/// and a Cloud service routes through the Query API until a password is known (WB-048).
pub fn readiness_of(t: &Target) -> Readiness {
    if t.kind == Engine::Postgres {
        return Readiness::Unsupported;
    }
    let cloud = matches!(t.location, Location::Cloud { .. });
    match t.status {
        Status::Running => Readiness::Ready {
            route: if cloud { Route::QueryApi } else { Route::Http },
            wakes: false,
        },
        Status::Idle if cloud => Readiness::Ready {
            route: Route::QueryApi,
            wakes: true,
        },
        st => Readiness::NotReady(st),
    }
}

/// The tab's readiness against the current inventory.
pub fn readiness(s: &AppState, tab: TabId) -> Readiness {
    let Some(id) = s.query.tabs.get(&tab).and_then(|t| t.target.as_ref()) else {
        return Readiness::NoTarget;
    };
    let Some(t) = s.inventory.store.get(id) else {
        return Readiness::Missing;
    };
    match readiness_of(t) {
        Readiness::Ready { route, wakes } => Readiness::Ready {
            // The route the last resolve gave wins (a Cloud target with a password is HTTP).
            route: s.query.tabs[&tab].route.unwrap_or(route),
            wakes,
        },
        r => r,
    }
}

/// What the request for one planned statement carries besides its SQL.
#[derive(Clone, Debug)]
struct Template {
    database: Option<String>,
    max_rows: usize,
    readonly: bool,
    session: Option<SessionId>,
}

fn request(t: &Template, sql: &str, p: &PlannedStatement) -> QueryRequest {
    let mut q = QueryRequest::user(sql);
    q.kind = p.kind;
    q.database = t.database.clone();
    q.max_rows = t.max_rows;
    q.readonly = t.readonly;
    q.session = t.session.clone();
    if let Some(f) = &p.raw_format {
        q.format = Format::Raw(f.clone());
    }
    q
}

/// The database a `USE` statement switches to.
pub fn use_target(sql: &str) -> Option<String> {
    let mut words = tokens(sql).filter(|(t, _)| !matches!(t, Tok::Space | Tok::Comment));
    let (t, r) = words.next()?;
    if t != Tok::Keyword || !sql[r].eq_ignore_ascii_case("USE") {
        return None;
    }
    let (t, r) = words.next()?;
    let w = &sql[r];
    match t {
        Tok::Ident | Tok::Keyword => Some(w.to_owned()),
        Tok::QuotedIdent if w.len() >= 2 => Some(w[1..w.len() - 1].to_owned()),
        _ => None,
    }
}

/// Whether the run's settings ask Run All to go on past a failure (`query.continue_on_error`
/// in settings.toml, default off).
fn continue_on_error(s: &AppState) -> bool {
    s.store
        .settings
        .extra
        .get("query")
        .and_then(|q| q.get("continue_on_error"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

/// Starts a run on `tab`. Nothing runs while one is in flight; an empty plan flashes the
/// status bar. Returns whether a run started.
pub fn start(s: &mut AppState, tab: TabId, mode: RunMode, tx: &mut Tx) -> bool {
    let Some(t) = s.query.tabs.get(&tab) else {
        return false;
    };
    if t.running() {
        return false;
    }
    let (a, b) = t.edit.range();
    let caret = t.edit.focus.min(t.edit.text.len());
    let planned = plan(&t.edit.text, a..b, caret, mode);
    start_plan(s, tab, planned, None, tx)
}

/// Runs `planned` on `tab`, through `resolver` for this run only when given (the confirmed
/// "Enable Query API" re-run), else the app's resolver.
pub fn start_plan(
    s: &mut AppState,
    tab: TabId,
    planned: Vec<PlannedStatement>,
    resolver: Option<super::state::Resolver>,
    tx: &mut Tx,
) -> bool {
    let now = s.query.now;
    let Some(t) = s.query.tabs.get(&tab) else {
        return false;
    };
    if t.running() {
        return false;
    }
    if planned.is_empty() {
        s.query.tab_mut(tab).flash_until = Some(now + 1.5);
        tx.wake_after(std::time::Duration::from_millis(1500));
        return false;
    }
    let Some(target_id) = t.target.clone() else {
        return false;
    };
    let Some(target) = s.inventory.store.get(&target_id).cloned() else {
        return false;
    };
    let resolver = resolver.unwrap_or_else(|| s.query.resolver.clone());
    let resolved = match resolver(&target) {
        Ok(r) => r,
        Err(_) => return false,
    };
    let caps = resolved.transport.capabilities();
    let readonly = SafetyPolicy::new(&s.env_tags.tags).query_readonly_default(&target);
    let max_rows = match s.store.settings.default_row_limit {
        0 => wb_query::transport::DEFAULT_MAX_ROWS,
        n => n,
    };
    let keep_going = continue_on_error(s);
    let Some(handle) = s.query.handle() else {
        return false;
    };
    let run_id = s.query.next_run;
    s.query.next_run += 1;
    let sender = s.query.tx.clone();
    let t = s.query.tab_mut(tab);
    let template = Template {
        database: t.database.clone(),
        max_rows,
        readonly,
        session: caps.sessions.then(|| t.session.id.clone()),
    };
    t.route = Some(resolved.route);
    t.error_mark = None;
    t.results.entries.clear();
    let mut stmts = Vec::new();
    let mut entries = Vec::new();
    for p in &planned {
        let sql: Arc<str> = t.edit.text[p.range.clone()].into();
        entries.push(t.results.entries.len());
        t.results
            .entries
            .push(ResultEntry::new(sql.clone(), p.kind, p.range.clone()));
        stmts.push((sql, p.clone()));
    }
    t.results.active = 0;
    let transport = resolved.transport.clone();
    let task = handle.spawn(async move {
        let mut tpl = template;
        for (index, (sql, p)) in stmts.into_iter().enumerate() {
            let q = request(&tpl, &sql, &p);
            let _ = sender.send(Msg::Begin {
                tab,
                run: run_id,
                index,
                query_id: q.query_id.clone(),
            });
            let mut ok = false;
            match transport.execute(q).await {
                Ok(mut stream) => {
                    while let Some(ev) = stream.next().await {
                        let end = match &ev {
                            QueryEvent::Finished(_) | QueryEvent::Capped { .. } => Some(true),
                            QueryEvent::Failed(_) => Some(false),
                            _ => None,
                        };
                        let _ = sender.send(Msg::Event {
                            tab,
                            run: run_id,
                            index,
                            ev,
                        });
                        if let Some(o) = end {
                            ok = o;
                            break;
                        }
                    }
                }
                Err(e) => {
                    let _ = sender.send(Msg::Event {
                        tab,
                        run: run_id,
                        index,
                        ev: QueryEvent::Failed(e),
                    });
                }
            }
            if ok
                && p.kind == StatementKind::Use
                && let Some(db) = use_target(&sql)
            {
                tpl.database = Some(db);
            }
            if !ok && !keep_going {
                break;
            }
        }
        let _ = sender.send(Msg::Done { tab, run: run_id });
    });
    let route = resolved.route;
    let database = t.database.clone();
    t.run = Some(RunState {
        id: run_id,
        route,
        entries,
        task: Some(task),
        target: target_id,
        target_name: target.display_name.clone(),
        database,
        started: SystemTime::now(),
    });
    true
}

/// Runs `planned` on `tab` with no worker: each statement's `events` land at once, as a
/// worker's would (scenes, which cannot await).
pub fn replay(
    s: &mut AppState,
    tab: TabId,
    planned: Vec<PlannedStatement>,
    route: Route,
    events: Vec<Vec<QueryEvent>>,
) {
    let Some(target_id) = s.query.tabs.get(&tab).and_then(|t| t.target.clone()) else {
        return;
    };
    let target_name = s
        .inventory
        .store
        .get(&target_id)
        .map(|t| t.display_name.clone())
        .unwrap_or_default();
    let run_id = s.query.next_run;
    s.query.next_run += 1;
    let t = s.query.tab_mut(tab);
    t.route = Some(route);
    t.error_mark = None;
    t.results.entries.clear();
    let mut entries = Vec::new();
    for p in &planned {
        entries.push(t.results.entries.len());
        let sql: Arc<str> = t.edit.text[p.range.clone()].into();
        t.results
            .entries
            .push(ResultEntry::new(sql, p.kind, p.range.clone()));
    }
    let database = t.database.clone();
    t.run = Some(RunState {
        id: run_id,
        route,
        entries,
        task: None,
        target: target_id,
        target_name,
        database,
        started: SystemTime::now(),
    });
    let done = events.iter().all(|evs| {
        evs.last().is_some_and(|e| {
            matches!(
                e,
                QueryEvent::Finished(_) | QueryEvent::Capped { .. } | QueryEvent::Failed(_)
            )
        })
    });
    for (index, evs) in events.into_iter().enumerate() {
        let _ = s.query.tx.send(Msg::Begin {
            tab,
            run: run_id,
            index,
            query_id: format!("00000000-0000-4000-8000-{:012}", index + 1),
        });
        for ev in evs {
            let _ = s.query.tx.send(Msg::Event {
                tab,
                run: run_id,
                index,
                ev,
            });
        }
    }
    if done {
        let _ = s.query.tx.send(Msg::Done { tab, run: run_id });
    }
    land(s);
}

/// Lands every worker message waiting; true when anything visible changed.
pub fn land(s: &mut AppState) -> bool {
    let mut changed = false;
    while let Ok(m) = s.query.rx.try_recv() {
        changed = true;
        match m {
            Msg::Begin {
                tab,
                run,
                index,
                query_id,
            } => {
                if let Some(e) = entry_mut(s, tab, run, index) {
                    e.state = EntryState::Running;
                    e.query_id = Some(query_id);
                    e.started = Some(Instant::now());
                }
            }
            Msg::Event {
                tab,
                run,
                index,
                ev,
            } => on_event(s, tab, run, index, ev),
            Msg::Done { tab, run } => {
                if let Some(t) = s.query.tabs.get_mut(&tab)
                    && t.run.as_ref().is_some_and(|r| r.id == run)
                {
                    t.run = None;
                    // Statements a stop at a failure never sent leave no entry.
                    t.results.entries.retain(|e| e.state != EntryState::Queued);
                }
            }
            Msg::Databases { target, result } => {
                use super::state::DbList;
                s.query.databases.insert(
                    target,
                    match result {
                        Ok(v) => DbList::Ready(v),
                        Err(e) => DbList::Failed(e),
                    },
                );
            }
        }
    }
    changed
}

fn entry_mut(s: &mut AppState, tab: TabId, run: u64, index: usize) -> Option<&mut ResultEntry> {
    let t = s.query.tabs.get_mut(&tab)?;
    let r = t.run.as_ref().filter(|r| r.id == run)?;
    let i = *r.entries.get(index)?;
    t.results.entries.get_mut(i)
}

fn on_event(s: &mut AppState, tab: TabId, run: u64, index: usize, ev: QueryEvent) {
    let Some(e) = entry_mut(s, tab, run, index) else {
        return;
    };
    let outcome = match ev {
        QueryEvent::Started(_) => None,
        QueryEvent::Schema(schema) => {
            e.rows = wb_query::result::ResultSet::new(schema);
            None
        }
        QueryEvent::Rows(c) => {
            e.rows.push(c);
            None
        }
        QueryEvent::Bytes(b) => {
            e.bytes.extend_from_slice(&b);
            None
        }
        QueryEvent::Progress(p) => {
            e.progress = Some(p);
            None
        }
        QueryEvent::Capped { .. } => {
            e.rows.set_capped(true);
            Some(RunOutcome::Capped)
        }
        QueryEvent::Finished(f) => {
            if f.summary.is_some() {
                e.progress = f.summary;
            }
            Some(RunOutcome::Ok)
        }
        QueryEvent::Failed(err) => {
            let cancelled = matches!(err, QueryError::Cancelled { .. });
            e.error = Some(err);
            Some(if cancelled {
                RunOutcome::Cancelled
            } else {
                RunOutcome::Error
            })
        }
    };
    let Some(outcome) = outcome else {
        return;
    };
    e.state = EntryState::Done(outcome);
    e.elapsed = e.started.map(|t| t.elapsed()).unwrap_or_default();
    finish_statement(s, tab, run, index, outcome);
}

/// A statement reached a terminal state: the session record, `USE`, the error mark, and the
/// finished-run log.
fn finish_statement(s: &mut AppState, tab: TabId, run: u64, index: usize, outcome: RunOutcome) {
    let Some(t) = s.query.tabs.get_mut(&tab) else {
        return;
    };
    let Some(r) = t.run.as_ref().filter(|r| r.id == run) else {
        return;
    };
    let Some(&i) = r.entries.get(index) else {
        return;
    };
    let (route, target, target_name, database, started) = (
        r.route,
        r.target.clone(),
        r.target_name.clone(),
        r.database.clone(),
        r.started,
    );
    let e = &t.results.entries[i];
    let (sql, kind, query_id, range, elapsed) = (
        e.sql.clone(),
        e.kind,
        e.query_id.clone(),
        e.range.clone(),
        e.elapsed,
    );
    let progress = e.progress.clone();
    let result_rows = (!e.rows.schema().columns.is_empty()).then_some(e.rows.len() as u64);
    let err = e.error.as_ref().map(|err| match err {
        QueryError::Server(se) => (se.code, se.name.clone()),
        _ => (0, None),
    });
    let position = match &e.error {
        Some(QueryError::Server(se)) => se.position.map(|p| p.byte),
        _ => None,
    };
    if outcome == RunOutcome::Ok {
        t.session.record(kind, &sql);
        if kind == StatementKind::Use
            && let Some(db) = use_target(&sql)
        {
            t.database = Some(db.clone());
            s.query.last_db.insert(target.clone(), db);
        }
    }
    let t = s.query.tab_mut(tab);
    if outcome == RunOutcome::Error {
        t.results.active = i;
        if let (Some(p), Some(range)) = (position, range) {
            let abs = (range.start + p).min(range.end);
            let mark = token_at(&t.edit.text, range.clone(), abs);
            t.error_mark = Some(mark);
            t.edit.set_caret(abs);
            t.edit.focused = true;
            t.edit.break_history_group();
        }
    }
    let file = t.file.as_ref().map(|f| f.path.clone());
    s.query.push_finished(FinishedRun {
        seq: 0,
        tab,
        target,
        target_name,
        database,
        sql,
        kind,
        route,
        query_id,
        outcome,
        error: err,
        result_rows,
        read_rows: progress.as_ref().map(|p| p.read_rows),
        read_bytes: progress.as_ref().map(|p| p.read_bytes),
        written_rows: progress.as_ref().map(|p| p.written_rows),
        elapsed,
        file,
        started,
    });
}

/// The token of `text` (within `stmt`) that holds byte `at`: the one starting at or covering
/// it, else the last solid token before it (a position past the end points at the last word).
pub fn token_at(text: &str, stmt: Range<usize>, at: usize) -> Range<usize> {
    let Some(body) = text.get(stmt.clone()) else {
        return at..at;
    };
    let mut last = None;
    for (tok, r) in tokens(body) {
        let r = stmt.start + r.start..stmt.start + r.end;
        if r.start > at {
            break;
        }
        if tok != Tok::Space {
            last = Some(r.clone());
        }
        if r.contains(&at) && tok != Tok::Space {
            return r;
        }
    }
    last.unwrap_or(at..at)
}

/// Shifts the ranges an edit leaves intact and drops those it touched: the text before the
/// edit is `prev_text`, after it `edit.text`. A result's range survives an edit outside it
/// (moving with an edit before it); the error mark is dropped by any edit touching it.
pub fn shift_ranges(s: &mut AppState, tab: TabId) -> bool {
    let t = s.query.tab_mut(tab);
    if t.prev_text == t.edit.text {
        return false;
    }
    let (p, old_end, new_end) = edit_delta(&t.prev_text, &t.edit.text);
    let moved = |r: &Range<usize>| {
        let d = new_end as isize - old_end as isize;
        (r.start as isize + d) as usize..(r.end as isize + d) as usize
    };
    t.error_mark = t.error_mark.as_ref().and_then(|r| {
        if r.end < p {
            Some(r.clone())
        } else if r.start > old_end {
            Some(moved(r))
        } else {
            None
        }
    });
    for e in &mut t.results.entries {
        e.range = e.range.as_ref().and_then(|r| {
            if r.end <= p {
                Some(r.clone())
            } else if r.start >= old_end {
                Some(moved(r))
            } else {
                None
            }
        });
    }
    t.prev_text = t.edit.text.clone();
    true
}

/// The edit that turns `old` into `new`: `old[p..old_end]` became `new[p..new_end]`.
pub fn edit_delta(old: &str, new: &str) -> (usize, usize, usize) {
    let (a, b) = (old.as_bytes(), new.as_bytes());
    let p = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let room = a.len().min(b.len()) - p;
    let sfx = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take(room)
        .take_while(|(x, y)| x == y)
        .count();
    (p, a.len() - sfx, b.len() - sfx)
}

/// Ends the tab's run because the tab is closing: aborts the worker and logs what never
/// finished as `Abandoned`.
pub fn abandon(s: &mut AppState, tab: TabId) {
    let Some(t) = s.query.tabs.get_mut(&tab) else {
        return;
    };
    let Some(mut r) = t.run.take() else {
        return;
    };
    if let Some(task) = r.task.take() {
        task.abort();
    }
    let file = t.file.as_ref().map(|f| f.path.clone());
    let pending: Vec<FinishedRun> = r
        .entries
        .iter()
        .filter_map(|&i| t.results.entries.get(i))
        .filter(|e| e.state == EntryState::Running)
        .map(|e| FinishedRun {
            seq: 0,
            tab,
            target: r.target.clone(),
            target_name: r.target_name.clone(),
            database: r.database.clone(),
            sql: e.sql.clone(),
            kind: e.kind,
            route: r.route,
            query_id: e.query_id.clone(),
            outcome: RunOutcome::Abandoned,
            error: None,
            result_rows: None,
            read_rows: None,
            read_bytes: None,
            written_rows: None,
            elapsed: e.started.map(|t| t.elapsed()).unwrap_or_default(),
            file: file.clone(),
            started: r.started,
        })
        .collect();
    for f in pending {
        s.query.push_finished(f);
    }
}

/// Fetches `SHOW DATABASES` for `target` (sessionless) unless cached or in flight.
pub fn fetch_databases(s: &mut AppState, target: &TargetId) {
    use super::state::DbList;
    if s.query.databases.contains_key(target) {
        return;
    }
    let Some(t) = s.inventory.store.get(target).cloned() else {
        return;
    };
    let Ok(resolved) = (s.query.resolver)(&t) else {
        return;
    };
    let Some(handle) = s.query.handle() else {
        return;
    };
    s.query.databases.insert(target.clone(), DbList::Loading);
    let sender = s.query.tx.clone();
    let id = target.clone();
    handle.spawn(async move {
        let q = QueryRequest::internal("SHOW DATABASES", Default::default()).tag("schema");
        let result = wb_query::transport::collect(resolved.transport.as_ref(), q)
            .await
            .map(|rs| {
                (0..rs.len())
                    .filter_map(|i| match rs.cell(i, 0) {
                        wb_query::result::CellRef::Text(t) => Some(t.to_owned()),
                        _ => None,
                    })
                    .collect()
            })
            .map_err(|e| e.to_string());
        let _ = sender.send(Msg::Databases { target: id, result });
    });
}

#[cfg(test)]
#[path = "run_tests.rs"]
mod tests;
