//! Loading a target's catalog: a queue of [`Job`]s per target, at most [`PER_TARGET`] running at a
//! time, each one sessionless `readonly` catalog read (`wb_query::catalog`) on the worker runtime
//! through the query feature's resolver. Answers land through a channel (and the services waker)
//! in `poll`, which marks the tree for a rebuild.
//!
//! Loads need a runtime: the services' (a window) or one a test installs (`SchemaState::exec`).
//! Headless runs and `AppState::default()` have neither, so nothing loads there (scenes land
//! data with [`land`] directly).

use wb_core::TargetId;
use wb_query::catalog::{Catalog, ColumnInfo, DatabaseInfo, DbObjects, ObjectKind};
use wb_query::error::QueryError;

use super::state::{Job, LoadError, Msg, Payload};
use crate::state::AppState;

/// Loads running at once per target.
pub const PER_TARGET: usize = 2;

/// The runtime loads run on: a test's, else the services'.
pub fn handle(s: &AppState) -> Option<tokio::runtime::Handle> {
    s.schema
        .exec
        .clone()
        .or_else(|| s.services.runtime_handle())
}

/// Queues `job` for `target` unless it is queued or running already.
pub fn queue(s: &mut AppState, target: &TargetId, job: Job) {
    let t = s.schema.target_mut(target);
    if t.pending.contains(&job) {
        return;
    }
    t.pending.insert(job.clone());
    t.queue.push_back(job.clone());
    match job {
        Job::Objects(db) => {
            t.db_marks.insert(db, super::tree::LoadMark::Loading);
            t.dirty = true;
        }
        Job::Columns(db, tb) => {
            t.col_marks.insert((db, tb), super::tree::LoadMark::Loading);
            t.dirty = true;
        }
        Job::Databases => {
            t.databases_failed = None;
        }
        Job::Ddl { .. } | Job::Fingerprint => {}
    }
}

/// Starts queued jobs up to [`PER_TARGET`] per target. False when there is no runtime.
pub fn pump(s: &mut AppState) -> bool {
    let Some(handle) = handle(s) else {
        return false;
    };
    let resolver = s.query.resolver.clone();
    let waker = s.services.waker();
    let targets: Vec<TargetId> = s.schema.targets.keys().cloned().collect();
    for id in targets {
        loop {
            let t = s.schema.target_mut(&id);
            if t.inflight >= PER_TARGET {
                break;
            }
            let Some(job) = t.queue.pop_front() else {
                break;
            };
            let Some(target) = s.inventory.store.get(&id).cloned() else {
                let tx = s.schema.tx.clone();
                let _ = tx.send(Msg {
                    target: id.clone(),
                    job,
                    result: Err("this target is no longer in the inventory".into()),
                });
                s.schema.target_mut(&id).inflight += 1;
                continue;
            };
            s.schema.target_mut(&id).inflight += 1;
            let tx = s.schema.tx.clone();
            let resolver = resolver.clone();
            let waker = waker.clone();
            let tid = id.clone();
            handle.spawn(async move {
                let result = match resolver(&target) {
                    Ok(r) => run(r.transport.as_ref(), &job)
                        .await
                        .map_err(|e| load_error(&e)),
                    Err(e) => Err(e.to_string().into()),
                };
                let _ = tx.send(Msg {
                    target: tid,
                    job,
                    result,
                });
                if let Some(w) = waker {
                    w();
                }
            });
        }
    }
    true
}

/// The error text a placeholder shows.
pub fn message(e: &QueryError) -> String {
    match e {
        QueryError::Server(se) => match &se.name {
            Some(n) => format!("{n}: {}", se.message),
            None => se.message.clone(),
        },
        e => e.to_string(),
    }
}

/// The placeholder's line and the inspector's Details for `e`: a server exception's full text,
/// or what chctl left on stderr (its envelope `details`, or the redacted tail; FU-14).
pub fn load_error(e: &QueryError) -> LoadError {
    use wb_chctl::ChctlError;
    let details = match e {
        QueryError::Server(se) => Some(se.raw.clone()),
        QueryError::Chctl(ChctlError::Runtime { details, .. }) => details.clone(),
        QueryError::Chctl(ChctlError::Crashed { stderr_tail, .. }) => Some(stderr_tail.clone()),
        QueryError::Chctl(ChctlError::Usage { stderr }) => Some(stderr.clone()),
        _ => None,
    };
    LoadError::new(message(e), details)
}

async fn run(
    t: &dyn wb_query::transport::QueryTransport,
    job: &Job,
) -> Result<Payload, QueryError> {
    let c = Catalog::new(t);
    Ok(match job {
        Job::Databases => Payload::Databases(c.databases().await?),
        Job::Objects(db) => Payload::Objects(c.objects(db).await?),
        Job::Columns(db, tb) => Payload::Columns(c.columns(db, tb).await?),
        Job::Ddl { kind, db, name } => Payload::Ddl(match (kind, name) {
            (Some(k), Some(n)) => c.show_create(*k, db, n).await?,
            _ => c.show_create_database(db).await?,
        }),
        Job::Fingerprint => {
            let (n, m) = c.fingerprint().await?;
            Payload::Fingerprint(n, m)
        }
    })
}

/// Lands every answer waiting; true when anything visible changed.
pub fn land_all(s: &mut AppState) -> bool {
    let mut changed = false;
    while let Ok(m) = s.schema.rx.try_recv() {
        let t = s.schema.target_mut(&m.target);
        t.inflight = t.inflight.saturating_sub(1);
        t.pending.remove(&m.job);
        changed |= land(s, &m.target, m.job, m.result);
    }
    changed
}

/// Applies one answer to `target`'s state (also what scenes call, with no worker).
pub fn land(
    s: &mut AppState,
    target: &TargetId,
    job: Job,
    result: Result<Payload, LoadError>,
) -> bool {
    let now = s.schema.now;
    let t = s.schema.target_mut(target);
    match (job, result) {
        (Job::Databases, Ok(Payload::Databases(dbs))) => set_databases(t, dbs),
        (Job::Databases, Err(e)) => t.databases_failed = Some(e),
        (Job::Objects(db), Ok(Payload::Objects(o))) => set_objects(t, &db, o),
        (Job::Objects(db), Err(e)) => {
            t.db_marks.insert(db, super::tree::LoadMark::Failed(e));
        }
        (Job::Columns(db, tb), Ok(Payload::Columns(c))) => set_columns(t, &db, &tb, c),
        (Job::Columns(db, tb), Err(e)) => {
            t.col_marks
                .insert((db, tb), super::tree::LoadMark::Failed(e));
        }
        (Job::Ddl { kind, db, name }, r) => {
            let id = super::state::ddl_key(kind, &db, name.as_deref());
            t.ddl.insert(
                id,
                r.map(|p| match p {
                    Payload::Ddl(d) => d,
                    _ => String::new(),
                })
                .map_err(|e| e.message),
            );
            return true;
        }
        (Job::Fingerprint, Ok(Payload::Fingerprint(n, m))) => {
            t.next_fingerprint = now + super::state::FINGERPRINT_EVERY;
            let fp = Some((n, m));
            let changed = t.fingerprint.is_some() && t.fingerprint != fp;
            t.fingerprint = fp;
            if changed {
                super::reload_loaded(s, target);
            }
            return false;
        }
        (Job::Fingerprint, _) => {
            t.next_fingerprint = now + super::state::FINGERPRINT_EVERY;
            return false;
        }
        _ => return false,
    }
    t.dirty = true;
    true
}

fn set_databases(t: &mut super::state::TargetSchema, dbs: Vec<DatabaseInfo>) {
    t.databases_failed = None;
    // Databases that went away drop their objects.
    let names: std::collections::HashSet<&str> = dbs.iter().map(|d| d.name.as_str()).collect();
    let gone: Vec<String> = t
        .catalog
        .loaded_databases()
        .into_iter()
        .filter(|d| !names.contains(d.as_str()))
        .collect();
    if !gone.is_empty() {
        let mut fresh = wb_query::catalog::CatalogSnapshot::default();
        fresh.set_databases(dbs);
        for d in t.catalog.loaded_databases() {
            if let Some(o) = t.catalog.objects(&d).filter(|_| !gone.contains(&d)) {
                fresh.set_objects(&d, (**o).clone());
            }
        }
        for (d, tb) in t.catalog.loaded_columns() {
            if let Some(c) = t.catalog.columns(&d, &tb).filter(|_| !gone.contains(&d)) {
                fresh.set_columns(&d, &tb, (**c).clone());
            }
        }
        t.catalog = fresh;
    } else {
        t.catalog.set_databases(dbs);
    }
}

fn set_objects(t: &mut super::state::TargetSchema, db: &str, o: DbObjects) {
    t.db_marks.remove(db);
    t.partial.remove(db);
    t.catalog.set_objects(db, o);
}

fn set_columns(t: &mut super::state::TargetSchema, db: &str, tb: &str, c: Vec<ColumnInfo>) {
    t.col_marks.remove(&(db.to_owned(), tb.to_owned()));
    t.catalog.set_columns(db, tb, c);
}

/// The `SHOW CREATE` job for a node, when it has DDL.
pub fn ddl_job(id: &super::tree::NodeId, s: &super::state::TargetSchema) -> Option<Job> {
    use super::tree::NodeId;
    match id {
        NodeId::Database(db) => Some(Job::Ddl {
            kind: None,
            db: db.clone(),
            name: None,
        }),
        NodeId::Object(db, name) => {
            let kind = s
                .catalog
                .objects(db)
                .and_then(|o| o.table(name))
                .map_or(ObjectKind::Table, |t| t.kind);
            Some(Job::Ddl {
                kind: Some(kind),
                db: db.clone(),
                name: Some(name.clone()),
            })
        }
        _ => None,
    }
}
