//! The Table page's reads: what the active page needs is started from `poll`, one worker task
//! per read on the Services runtime (or `TablePages::exec`), each through the query feature's
//! resolver, landing as a [`Msg`]. Data pages and parts lists carry a generation, so only the
//! newest answer lands. Nothing runs without a runtime (headless scenes set state directly).

use std::time::Duration;

use rune::Tx;
use wb_core::Engine;
use wb_query::catalog::{ObjectKind, TableInfo, decode as cat};
use wb_query::error::QueryError;
use wb_query::result::ResultSet;
use wb_query::transport::{QueryTransport, collect};

use super::columns::ColumnRow;
use super::header::Header;
use super::parts::{PartRow, PartitionRow};
use super::sql::{self, DataPolicy, DataQuery, data_policy, meta_request, page_request};
use super::{ErrorView, Load, SubTab, TablePage, Total, active};
use crate::features::query::state::Readiness;
use crate::shell::TabId;
use crate::state::AppState;

/// ClickHouse's `UNKNOWN_TABLE`.
pub const UNKNOWN_TABLE: i32 = 60;

/// Why a read failed: the object is gone, or an error to show.
#[derive(Clone, Debug, PartialEq)]
pub enum Fail {
    Gone,
    Error(ErrorView),
}

impl Fail {
    fn from_query(e: &QueryError) -> Fail {
        match e {
            QueryError::Server(se) if se.code == UNKNOWN_TABLE => Fail::Gone,
            e => Fail::Error(ErrorView::from_query(e)),
        }
    }
}

/// One read.
#[derive(Clone, Debug)]
#[allow(
    clippy::large_enum_variant,
    reason = "one value per read, moved once into its worker"
)]
pub enum Job {
    Info,
    Columns,
    Page {
        generation: u64,
        table: TableInfo,
        cols: Vec<wb_query::catalog::ColumnInfo>,
        query: DataQuery,
    },
    Parts {
        generation: u64,
        object: String,
        inactive: bool,
        grouped: bool,
    },
    Ddl(ObjectKind),
}

/// What a read found.
#[derive(Debug)]
#[allow(
    clippy::large_enum_variant,
    reason = "one value per read, sent once through the channel"
)]
pub enum Landed {
    Info(Result<Header, Fail>),
    Columns(Result<Vec<ColumnRow>, Fail>),
    Page {
        generation: u64,
        sql: String,
        result: Result<ResultSet, Fail>,
    },
    Count {
        generation: u64,
        result: Result<u64, Fail>,
    },
    Parts {
        generation: u64,
        result: Result<(Vec<PartRow>, bool), Fail>,
    },
    Partitions {
        generation: u64,
        result: Result<Vec<PartitionRow>, Fail>,
    },
    Ddl(Result<String, Fail>),
}

/// A worker's answer for tab `tab`.
#[derive(Debug)]
pub struct Msg {
    pub tab: TabId,
    pub landed: Landed,
}

/// Where reads run: `exec` (tests), else the Services runtime.
pub fn handle(s: &AppState) -> Option<tokio::runtime::Handle> {
    s.table.exec.clone().or_else(|| s.services.runtime_handle())
}

fn decode_rows<T: serde::de::DeserializeOwned>(rs: &ResultSet) -> Result<Vec<T>, Fail> {
    crate::features::lineage::source::decode(rs)
        .map_err(|e| Fail::Error(ErrorView::plain(e.message())))
}

/// The table whose parts a page lists: a materialized view's inner table, else the object.
pub fn parts_object(t: &TableInfo) -> String {
    if t.kind == ObjectKind::MaterializedView && t.mv_target.is_none() {
        if t.uuid.is_empty() || t.uuid.starts_with("00000000-0000-0000") {
            return format!(".inner.{}", t.name);
        }
        return format!(".inner_id.{}", t.uuid);
    }
    t.name.clone()
}

/// The header from its four reads (the worker's, and what scenes decode from fixtures).
pub fn header_from(
    db: &str,
    info: &ResultSet,
    sizes: &ResultSet,
    merges: &ResultSet,
    mutations: &ResultSet,
) -> Result<Header, Fail> {
    let table = cat::tables(db, info).into_iter().next().ok_or(Fail::Gone)?;
    #[derive(serde::Deserialize, Default)]
    #[serde(default)]
    struct Extra {
        create_table_query: String,
        storage_policy: String,
    }
    let extra = decode_rows::<Extra>(info)?
        .into_iter()
        .next()
        .unwrap_or_default();
    let object = parts_object(&table);
    Ok(Header {
        sizes: cat::parts(sizes).remove(&object),
        merges: decode_rows(merges)?,
        mutations: decode_rows(mutations)?,
        table,
        create_query: extra.create_table_query,
        storage_policy: extra.storage_policy,
    })
}

async fn info(t: &dyn QueryTransport, db: &str, name: &str) -> Result<Header, Fail> {
    let caps = t.capabilities();
    let run = |sql: &'static str, obj: String| {
        let q = meta_request(caps, sql, db, &obj);
        async move { collect(t, q).await.map_err(|e| Fail::from_query(&e)) }
    };
    let rs = run(sql::INFO, name.to_owned()).await?;
    let table = cat::tables(db, &rs).into_iter().next().ok_or(Fail::Gone)?;
    if !reads_parts(&table) {
        let none = ResultSet::default();
        return header_from(db, &rs, &none, &none, &none);
    }
    let object = parts_object(&table);
    let sizes = run(sql::SIZES, object.clone()).await?;
    let merges = run(sql::MERGES, object.clone()).await?;
    let mutations = run(sql::MUTATIONS, object).await?;
    header_from(db, &rs, &sizes, &merges, &mutations)
}

/// Whether the header reads `system.parts`, merges and mutations for `t`: only objects with parts
/// (and materialized views, whose target's sizes the header shows). A view, a dictionary or a
/// Distributed table reads none (FU-11 item 19).
pub fn reads_parts(t: &TableInfo) -> bool {
    t.kind == ObjectKind::MaterializedView || super::parts::has_parts(t).is_ok()
}

async fn run(
    t: &dyn QueryTransport,
    db: &str,
    name: &str,
    job: Job,
    send: &(dyn Fn(Landed) + Send + Sync),
) {
    let caps = t.capabilities();
    match job {
        Job::Info => send(Landed::Info(info(t, db, name).await)),
        Job::Columns => {
            let r = collect(t, meta_request(caps, sql::COLUMNS, db, name))
                .await
                .map_err(|e| Fail::from_query(&e))
                .map(|rs| super::columns::decode(&rs));
            send(Landed::Columns(r));
        }
        Job::Page {
            generation,
            table,
            cols,
            query,
        } => {
            let inline = !caps.params;
            let (text, params) = sql::build_select(&table, &cols, &query, inline);
            let q = page_request(text.clone(), params, query.page_size as usize);
            let result = collect(t, q).await.map_err(|e| Fail::from_query(&e));
            let ok = result.is_ok();
            send(Landed::Page {
                generation,
                sql: text,
                result,
            });
            if ok && let Some((text, params)) = sql::build_count(&table, &cols, &query, inline) {
                let result = collect(t, page_request(text, params, 1))
                    .await
                    .map_err(|e| Fail::from_query(&e))
                    .map(|rs| first_u64(&rs));
                send(Landed::Count { generation, result });
            }
        }
        Job::Parts {
            generation,
            object,
            inactive,
            grouped,
        } => {
            if grouped {
                let r = collect(
                    t,
                    meta_request(caps, &sql::partitions_sql(inactive), db, &object),
                )
                .await
                .map_err(|e| Fail::from_query(&e))
                .and_then(|rs| decode_rows::<PartitionRow>(&rs));
                send(Landed::Partitions {
                    generation,
                    result: r,
                });
            } else {
                let r = collect(
                    t,
                    meta_request(caps, &sql::parts_sql(inactive), db, &object),
                )
                .await
                .map_err(|e| Fail::from_query(&e))
                .and_then(|rs| decode_rows::<PartRow>(&rs))
                .map(|mut rows| {
                    let capped = rows.len() > sql::PARTS_CAP;
                    rows.truncate(sql::PARTS_CAP);
                    (rows, capped)
                });
                send(Landed::Parts {
                    generation,
                    result: r,
                });
            }
        }
        Job::Ddl(kind) => {
            let r = wb_query::catalog::Catalog::new(t)
                .show_create(kind, db, name)
                .await
                .map_err(|e| Fail::from_query(&e));
            send(Landed::Ddl(r));
        }
    }
}

/// The first cell as a number (a `count()`).
fn first_u64(rs: &ResultSet) -> u64 {
    use wb_query::result::CellRef;
    if rs.is_empty() {
        return 0;
    }
    match rs.cell(0, 0) {
        CellRef::UInt(u) => u,
        CellRef::Int(i) => u64::try_from(i).unwrap_or(0),
        CellRef::Text(t) | CellRef::Big(t) => t.parse().unwrap_or(0),
        _ => 0,
    }
}

/// Starts `job` for tab `id` on a worker. False without a runtime or target.
fn spawn(s: &mut AppState, id: TabId, job: Job) -> bool {
    let Some(handle) = handle(s) else {
        return false;
    };
    let Some(p) = s.table.pages.get(&id) else {
        return false;
    };
    let Some(target) = s.inventory.store.get(&p.target).cloned() else {
        return false;
    };
    let (db, name) = (p.db.clone(), p.name.clone());
    let resolver = s.query.resolver.clone();
    let tx = s.table.tx.clone();
    let wake = crate::services::wake(&s.services);
    handle.spawn(async move {
        let send = move |landed: Landed| {
            let _ = tx.send(Msg { tab: id, landed });
            wake();
        };
        match resolver(&target) {
            Ok(r) => run(r.transport.as_ref(), &db, &name, job, &send).await,
            Err(e) => {
                let f = Fail::Error(ErrorView::plain(format!("{}: {e}", target.display_name)));
                send(failed(job, f));
            }
        }
    });
    true
}

fn failed(job: Job, f: Fail) -> Landed {
    match job {
        Job::Info => Landed::Info(Err(f)),
        Job::Columns => Landed::Columns(Err(f)),
        Job::Page { generation, .. } => Landed::Page {
            generation,
            sql: String::new(),
            result: Err(f),
        },
        Job::Parts {
            generation,
            grouped: true,
            ..
        } => Landed::Partitions {
            generation,
            result: Err(f),
        },
        Job::Parts { generation, .. } => Landed::Parts {
            generation,
            result: Err(f),
        },
        Job::Ddl(_) => Landed::Ddl(Err(f)),
    }
}

/// Applies one answer (also what scenes call).
pub fn land(s: &mut AppState, m: Msg) {
    let Some(p) = s.table.pages.get_mut(&m.tab) else {
        return;
    };
    let mut gone = false;
    let mut into = |r: Result<(), Fail>| match r {
        Ok(()) => None,
        Err(Fail::Gone) => {
            gone = true;
            None
        }
        Err(Fail::Error(e)) => Some(e),
    };
    match m.landed {
        Landed::Info(r) => {
            p.info = match r {
                Ok(h) => Load::Ready(h),
                Err(f) => into(Err(f)).map_or(Load::Idle, Load::Failed),
            }
        }
        Landed::Columns(r) => {
            p.columns = match r {
                Ok(c) => Load::Ready(c),
                Err(f) => into(Err(f)).map_or(Load::Idle, Load::Failed),
            }
        }
        Landed::Page {
            generation,
            sql,
            result,
        } => {
            if generation != p.data.generation {
                return;
            }
            match result {
                Ok(rs) => super::data::set_page(p, sql, rs),
                Err(f) => {
                    p.data.status = into(Err(f)).map_or(Load::Idle, Load::Failed);
                    p.data.total = Total::Unknown;
                }
            }
        }
        Landed::Count { generation, result } => {
            if generation == p.data.generation {
                p.data.total = match result {
                    Ok(n) => Total::Rows(n),
                    Err(_) => Total::Unknown,
                };
            }
        }
        Landed::Parts { generation, result } => {
            if generation == p.parts.generation {
                match result {
                    Ok((rows, capped)) => {
                        p.parts.rows = Load::Ready(rows);
                        p.parts.capped = capped;
                    }
                    Err(f) => p.parts.rows = into(Err(f)).map_or(Load::Idle, Load::Failed),
                }
            }
        }
        Landed::Partitions { generation, result } => {
            if generation == p.parts.generation {
                p.parts.groups = match result {
                    Ok(g) => Load::Ready(g),
                    Err(f) => into(Err(f)).map_or(Load::Idle, Load::Failed),
                };
            }
        }
        Landed::Ddl(r) => {
            p.ddl = match r {
                Ok(d) => Load::Ready(d),
                Err(f) => into(Err(f)).map_or(Load::Idle, Load::Failed),
            }
        }
    }
    if gone {
        p.gone = true;
    }
}

/// Whether the page's target can be queried now.
pub fn ready(s: &AppState, p: &TablePage) -> bool {
    s.inventory.store.get(&p.target).is_some_and(|t| {
        t.kind == Engine::ClickHouse
            && matches!(
                crate::features::query::run::readiness_of(t),
                Readiness::Ready { .. }
            )
    })
}

/// Starts what the active page needs. True when it started anything.
fn want(s: &mut AppState, id: TabId) -> bool {
    let Some(p) = s.table.pages.get(&id) else {
        return false;
    };
    if p.gone || !ready(s, p) || handle(s).is_none() {
        return false;
    }
    let mut jobs = Vec::new();
    if p.info.is_idle() {
        jobs.push(Job::Info);
    }
    if p.columns.is_idle() {
        jobs.push(Job::Columns);
    }
    let table = p.table().cloned();
    match p.subtab {
        SubTab::Data => {
            if let (Some(t), Some(cols)) = (&table, p.columns.ready())
                && p.data.stale
                && !matches!(data_policy(&t.engine), DataPolicy::Disabled(_))
            {
                jobs.push(Job::Page {
                    generation: p.data.generation + 1,
                    table: t.clone(),
                    cols: cols.iter().map(|c| c.info.clone()).collect(),
                    query: p.data.query.clone(),
                });
            }
        }
        SubTab::Parts => {
            if let Some(t) = &table
                && super::parts::has_parts(t).is_ok()
            {
                let idle = if p.parts.grouped {
                    p.parts.groups.is_idle()
                } else {
                    p.parts.rows.is_idle()
                };
                if idle {
                    jobs.push(Job::Parts {
                        generation: p.parts.generation + 1,
                        object: parts_object(t),
                        inactive: p.parts.inactive,
                        grouped: p.parts.grouped,
                    });
                }
            }
        }
        SubTab::Ddl => {
            if p.ddl.is_idle()
                && let Some(t) = &table
            {
                jobs.push(Job::Ddl(t.kind));
            }
        }
        SubTab::Columns | SubTab::Lineage => {}
    }
    let started = !jobs.is_empty();
    for job in jobs {
        mark(s, id, &job);
        spawn(s, id, job);
    }
    started
}

/// Marks what `job` reads as loading.
fn mark(s: &mut AppState, id: TabId, job: &Job) {
    let Some(p) = s.table.pages.get_mut(&id) else {
        return;
    };
    match job {
        Job::Info => p.info = Load::Loading,
        Job::Columns => p.columns = Load::Loading,
        Job::Page {
            generation, query, ..
        } => {
            p.data.generation = *generation;
            p.data.stale = false;
            p.data.status = Load::Loading;
            p.data.total = match p.table() {
                Some(t) if sql::needs_count(t, query) => Total::Counting,
                Some(t) => t.total_rows.map_or(Total::Unknown, Total::Rows),
                None => Total::Unknown,
            };
        }
        Job::Parts {
            generation,
            grouped,
            ..
        } => {
            p.parts.generation = *generation;
            if *grouped {
                p.parts.groups = Load::Loading;
            } else {
                p.parts.rows = Load::Loading;
            }
        }
        Job::Ddl(_) => p.ddl = Load::Loading,
    }
}

/// The DDL the schema tree already read for this object, if any.
fn cached_ddl(s: &AppState, p: &TablePage) -> Option<String> {
    let id = crate::features::schema::tree::NodeId::Object(p.db.clone(), p.name.clone()).id();
    match s.schema.targets.get(&p.target)?.ddl.get(&id)? {
        Ok(d) => Some(d.clone()),
        Err(_) => None,
    }
}

/// The `FEATURE` poll: land answers, drop closed tabs, start the active page's reads.
pub fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    s.table.now = now;
    let mut changed = false;
    while let Ok(m) = s.table.rx.try_recv() {
        land(s, m);
        changed = true;
    }
    let before = s.table.pages.len();
    let open: Vec<TabId> = s
        .table
        .pages
        .keys()
        .copied()
        .filter(|id| s.shell.tabs.contains(*id))
        .collect();
    s.table.pages.retain(|id, _| open.contains(id));
    changed |= s.table.pages.len() != before;
    let Some(id) = active(s) else {
        return changed;
    };
    if let Some(p) = s.table.pages.get(&id)
        && p.ddl.is_idle()
        && let Some(d) = cached_ddl(s, p)
        && let Some(p) = s.table.pages.get_mut(&id)
    {
        p.ddl = Load::Ready(d);
        changed = true;
    }
    if want(s, id) {
        changed = true;
    }
    let busy = s.table.pages.get(&id).is_some_and(|p| {
        p.info.is_loading()
            || p.columns.is_loading()
            || p.data.status.is_loading()
            || p.data.total == Total::Counting
            || p.parts.rows.is_loading()
            || p.parts.groups.is_loading()
            || p.ddl.is_loading()
    });
    if busy && s.services.waker().is_none() {
        // No waker (tests): look again next frame while work is in flight.
        tx.wake_after(Duration::from_millis(16));
    }
    changed
}
