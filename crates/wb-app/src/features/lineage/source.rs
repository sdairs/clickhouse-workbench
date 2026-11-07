//! Where lineage rows come from (WB-035 "Fetch"): [`LineageSource`], with
//! [`QueryLineageSource`] reading `system.*` through WB-024's transport (and Cloud ClickPipes
//! through chctl), and [`FixtureLineageSource`] serving a WB-034 fixture file to scenes and tests.
//!
//! The queries run sequentially as the app's own (`readonly`, tagged `chwb:lineage`), each capped at
//! 50 000 rows; result columns map to WB-034's row types by name. A failed `clickpipe list` leaves the
//! pipes out with a [`FetchWarning`]; `view_refreshes` failing with `UNKNOWN_TABLE` (older servers)
//! reads as empty; any other failure is a [`LineageError`].

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use wb_chctl::{Chctl, ChctlError, Invocation};
use wb_core::TargetId;
use wb_lineage::{ClickPipeRow, Inputs, ServerFacts};
use wb_query::error::QueryError;
use wb_query::result::{CellRef, ResultSet};
use wb_query::transport::{QueryRequest, QueryTransport, collect};

/// Rows each query keeps.
pub const MAX_ROWS: usize = 50_000;

/// Whether `system.tables` has the MV target columns (ClickHouse 26.7 and later).
pub const PROBE_SQL: &str = "SELECT name FROM system.columns \
WHERE database = 'system' AND table = 'tables' AND name IN ('target_database', 'target_table')";

/// `system.tables` with `{targets}` standing for the target columns when the probe found them.
const TABLES_SQL: &str = "SELECT database, name, toString(uuid) AS uuid, engine, engine_full, \
create_table_query, as_select, dependencies_database, dependencies_table, \
loading_dependencies_database, loading_dependencies_table, {targets}total_rows, total_bytes, \
toString(metadata_modification_time) AS metadata_modification_time, comment \
FROM system.tables \
WHERE database NOT IN ('system', 'INFORMATION_SCHEMA', 'information_schema') AND NOT is_temporary \
ORDER BY database, name";

pub const DATABASES_SQL: &str = "SELECT name, engine, engine_full FROM system.databases \
WHERE name NOT IN ('system', 'INFORMATION_SCHEMA', 'information_schema')";

pub const DICTIONARIES_SQL: &str = "SELECT database, name, toString(status) AS status, origin, type, \
source, last_exception, element_count FROM system.dictionaries";

pub const REFRESHES_SQL: &str = "SELECT database, view, toString(status) AS status, \
toString(last_success_time) AS last_success_time, toString(next_refresh_time) AS next_refresh_time, \
exception FROM system.view_refreshes";

/// The `system.tables` query, with or without the target columns.
pub fn tables_sql(with_targets: bool) -> String {
    TABLES_SQL.replace(
        "{targets}",
        if with_targets {
            "target_database, target_table, "
        } else {
            ""
        },
    )
}

/// What a fetch brought back.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fetched {
    pub inputs: Inputs,
    pub warnings: Vec<FetchWarning>,
}

/// Something left out of a fetch that still drew a graph: a toolbar chip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FetchWarning {
    /// `clickpipe list` exited 4.
    PipesNeedSignIn,
    /// `clickpipe list` failed otherwise; its message.
    PipesFailed(String),
    /// A query hit [`MAX_ROWS`]; which system table.
    Capped(&'static str),
}

impl FetchWarning {
    pub fn chip(&self) -> String {
        match self {
            FetchWarning::PipesNeedSignIn => "ClickPipes need sign-in".into(),
            FetchWarning::PipesFailed(_) => "ClickPipes unavailable".into(),
            FetchWarning::Capped(t) => format!("{t} capped at 50 000 rows"),
        }
    }
}

/// Why no graph could be drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LineageError {
    /// The target can't take queries yet (stopped, unknown, Postgres): what fixes it.
    NotReady(String),
    /// A query failed: a one-line message and the full text.
    Query {
        message: String,
        details: Option<String>,
    },
    /// The fixture could not be read (scenes and tests).
    Fixture(String),
}

impl LineageError {
    pub fn message(&self) -> &str {
        match self {
            LineageError::NotReady(m) | LineageError::Fixture(m) => m,
            LineageError::Query { message, .. } => message,
        }
    }

    /// The one-line summary a card shows: just `Code N NAME` when [`Self::details`] already
    /// starts with the rest of the message, so the server's sentence is not said twice (FU-05).
    pub fn summary(&self) -> String {
        let message = self.message();
        if let (Some((head, tail)), Some(d)) = (message.split_once(": "), self.details())
            && !tail.is_empty()
            && d.trim_start()
                .starts_with(tail.trim_end_matches(['.', '…']))
        {
            return head.to_owned();
        }
        message.to_owned()
    }

    pub fn details(&self) -> Option<&str> {
        match self {
            LineageError::Query { details, .. } => details.as_deref(),
            _ => None,
        }
    }

    fn from_query(e: &QueryError) -> Self {
        match e {
            QueryError::Server(se) => LineageError::Query {
                message: format!(
                    "Code {}{}: {}",
                    se.code,
                    se.name
                        .as_ref()
                        .map(|n| format!(" {n}"))
                        .unwrap_or_default(),
                    se.message.lines().next().unwrap_or_default()
                ),
                details: Some(se.message.clone()).filter(|m| m.contains('\n') || m.len() > 120),
            },
            QueryError::Chctl(c) => match c.envelope() {
                Some(env) => LineageError::Query {
                    message: env.message,
                    details: env.details,
                },
                None => LineageError::Query {
                    message: c.to_string(),
                    details: None,
                },
            },
            other => LineageError::Query {
                message: other.to_string(),
                details: None,
            },
        }
    }
}

/// Fetches one target's lineage rows. Called off the UI thread.
#[async_trait]
pub trait LineageSource: Send + Sync {
    async fn fetch(&self, t: &TargetId) -> Result<Fetched, LineageError>;
}

/// A WB-034 fixture file (`fixtures/lineage/<name>`), with optional warnings to report.
pub struct FixtureLineageSource {
    pub path: PathBuf,
    pub warnings: Vec<FetchWarning>,
}

impl FixtureLineageSource {
    /// `fixtures/lineage/<name>` in this checkout.
    pub fn named(name: &str) -> Self {
        FixtureLineageSource {
            path: fixtures_dir().join(name),
            warnings: Vec::new(),
        }
    }

    /// The fetch, synchronously (scenes cannot await).
    pub fn load_now(&self) -> Result<Fetched, LineageError> {
        let text = std::fs::read_to_string(&self.path)
            .map_err(|e| LineageError::Fixture(format!("{}: {e}", self.path.display())))?;
        let inputs: Inputs = serde_json::from_str(&text)
            .map_err(|e| LineageError::Fixture(format!("{}: {e}", self.path.display())))?;
        Ok(Fetched {
            inputs,
            warnings: self.warnings.clone(),
        })
    }
}

#[async_trait]
impl LineageSource for FixtureLineageSource {
    async fn fetch(&self, _t: &TargetId) -> Result<Fetched, LineageError> {
        self.load_now()
    }
}

/// `workbench/fixtures/lineage/`.
pub fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/lineage")
}

/// Resolves the target's transport when the fetch starts (off the UI thread: it may read the
/// keychain).
pub type Resolve = Arc<dyn Fn() -> Result<Arc<dyn QueryTransport>, LineageError> + Send + Sync>;

/// A Cloud service's ClickPipes, read with `cloud clickpipe list`.
pub struct PipesFetch {
    pub chctl: Arc<dyn Chctl>,
    pub org: String,
    pub service: String,
    pub cwd: Option<PathBuf>,
}

impl PipesFetch {
    /// `clickhousectl cloud clickpipe list <SERVICE_ID> --org-id <ORG> --json`.
    pub fn invocation(&self) -> Invocation {
        let mut inv = Invocation::new([
            "cloud",
            "clickpipe",
            "list",
            self.service.as_str(),
            "--org-id",
            self.org.as_str(),
        ])
        .json()
        .label("Read ClickPipes for lineage")
        // A per-service fan-out (Map and Lineage): never ahead of a person's Run (D-18).
        .background();
        if let Some(cwd) = &self.cwd {
            inv = inv.cwd(cwd.clone());
        }
        inv
    }
}

/// A Cloud service's ClickPipes as read once, kept in the shared facts cache (FU-21:
/// `wb_core::FactsCache`, kind `ClickPipes`) so the Map and Lineage read each service once per
/// 10 minutes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PipesFact {
    pub rows: Vec<ClickPipeRow>,
    /// `clickpipe list` exited 4.
    pub need_sign_in: bool,
    /// Another failure's message.
    pub error: Option<String>,
}

impl PipesFact {
    /// A read's outcome as a fact.
    pub fn of(r: &Result<Vec<ClickPipeRow>, ChctlError>) -> Self {
        match r {
            Ok(rows) => PipesFact {
                rows: rows.clone(),
                ..PipesFact::default()
            },
            Err(ChctlError::AuthRequired { .. }) => PipesFact {
                need_sign_in: true,
                ..PipesFact::default()
            },
            Err(e) => PipesFact {
                error: Some(e.to_string()),
                ..PipesFact::default()
            },
        }
    }

    /// The warning a lineage fetch reports for it.
    pub fn warning(&self) -> Option<FetchWarning> {
        if self.need_sign_in {
            Some(FetchWarning::PipesNeedSignIn)
        } else {
            self.error.clone().map(FetchWarning::PipesFailed)
        }
    }

    /// What a lineage fetch that read the pipes itself found: its rows and warnings.
    pub fn from_parts(rows: &[ClickPipeRow], warnings: &[FetchWarning]) -> Self {
        let mut p = PipesFact {
            rows: rows.to_vec(),
            ..PipesFact::default()
        };
        for w in warnings {
            match w {
                FetchWarning::PipesNeedSignIn => p.need_sign_in = true,
                FetchWarning::PipesFailed(m) => p.error = Some(m.clone()),
                FetchWarning::Capped(_) => {}
            }
        }
        p
    }
}

/// The real source: `system.*` over the target's transport, plus ClickPipes for Cloud services
/// (from `known_pipes` when the shared cache has them, else read with `pipes`).
pub struct QueryLineageSource {
    pub resolve: Resolve,
    pub pipes: Option<PipesFetch>,
    pub known_pipes: Option<PipesFact>,
    pub cloud: bool,
}

async fn run(t: &dyn QueryTransport, sql: String) -> Result<ResultSet, QueryError> {
    let mut q = QueryRequest::internal(sql, BTreeMap::new()).tag("lineage");
    q.max_rows = MAX_ROWS;
    collect(t, q).await
}

#[async_trait]
impl LineageSource for QueryLineageSource {
    async fn fetch(&self, _t: &TargetId) -> Result<Fetched, LineageError> {
        let transport = (self.resolve)()?;
        let t = transport.as_ref();
        let q = |e: QueryError| LineageError::from_query(&e);
        let mut warnings = Vec::new();
        let probe = run(t, PROBE_SQL.to_owned()).await.map_err(q)?;
        let names: Vec<NameRow> = decode(&probe)?;
        let with_targets = ["target_database", "target_table"]
            .iter()
            .all(|c| names.iter().any(|n| n.name == *c));
        let tables = run(t, tables_sql(with_targets)).await.map_err(q)?;
        if tables.is_capped() {
            warnings.push(FetchWarning::Capped("system.tables"));
        }
        let databases = run(t, DATABASES_SQL.to_owned()).await.map_err(q)?;
        let dictionaries = run(t, DICTIONARIES_SQL.to_owned()).await.map_err(q)?;
        let refreshes = match run(t, REFRESHES_SQL.to_owned()).await {
            Ok(rs) => decode(&rs)?,
            Err(QueryError::Server(se))
                if se.code == 60 || se.name.as_deref() == Some("UNKNOWN_TABLE") =>
            {
                Vec::new()
            }
            Err(e) => return Err(q(e)),
        };
        let clickpipes = match (&self.known_pipes, &self.pipes) {
            (Some(k), _) => {
                warnings.extend(k.warning());
                k.rows.clone()
            }
            (None, None) => Vec::new(),
            (None, Some(p)) => {
                match wb_chctl::json::<Vec<ClickPipeRow>>(p.chctl.as_ref(), p.invocation()).await {
                    Ok(rows) => rows,
                    Err(ChctlError::AuthRequired { .. }) => {
                        warnings.push(FetchWarning::PipesNeedSignIn);
                        Vec::new()
                    }
                    Err(e) => {
                        warnings.push(FetchWarning::PipesFailed(e.to_string()));
                        Vec::new()
                    }
                }
            }
        };
        Ok(Fetched {
            inputs: Inputs {
                server: ServerFacts {
                    version: String::new(),
                    cloud: self.cloud,
                },
                databases: decode(&databases)?,
                tables: decode(&tables)?,
                dictionaries: decode(&dictionaries)?,
                refreshes,
                clickpipes,
            },
            warnings,
        })
    }
}

/// The real source: WB-024's transport from the query feature's resolver, and ClickPipes for
/// Cloud services through the auth-aware chctl (an exit 4 reaches WB-016's sign-in flow).
pub fn query_source(s: &crate::state::AppState, t: &TargetId) -> Arc<dyn LineageSource> {
    let target = s.inventory.store.get(t).cloned();
    let resolver = s.query.resolver.clone();
    let resolve: Resolve = Arc::new(move || {
        let target = target.clone().ok_or_else(|| {
            LineageError::NotReady("the target is not in the inventory yet: refresh".into())
        })?;
        resolver(&target)
            .map(|r| r.transport)
            .map_err(|e| LineageError::NotReady(format!("{}: {e}", target.display_name)))
    });
    let chctl = crate::features::cloud_auth::aware_chctl(s).or_else(|| {
        s.services
            .fake()
            .map(|f| f.clone() as Arc<dyn wb_chctl::Chctl>)
    });
    // ClickPipes read in the last 10 minutes (by the Map or an earlier fetch) are not read again.
    let known_pipes = s
        .inventory
        .facts
        .fresh::<PipesFact>(
            t,
            wb_core::FactKind::ClickPipes,
            s.lineage.now.max(s.map.now),
        )
        .map(|p| (*p).clone());
    let pipes = match (t, chctl) {
        (TargetId::CloudService { org, id }, Some(chctl)) if known_pipes.is_none() => {
            Some(PipesFetch {
                chctl,
                org: org.clone(),
                service: id.clone(),
                cwd: crate::features::cloud_auth::cloud_cwd(s),
            })
        }
        _ => None,
    };
    Arc::new(QueryLineageSource {
        resolve,
        cloud: matches!(t, TargetId::CloudService { .. }),
        pipes,
        known_pipes,
    })
}

#[derive(serde::Deserialize)]
struct NameRow {
    name: String,
}

/// One cell as JSON: composite types (arrays) arrive as JSON text and are parsed back.
fn cell_json(c: CellRef<'_>) -> Value {
    match c {
        CellRef::Null => Value::Null,
        CellRef::Bool(b) => Value::Bool(b),
        CellRef::Int(i) => Value::from(i),
        CellRef::UInt(u) => Value::from(u),
        CellRef::Float(f) => Value::from(f),
        CellRef::Decimal { mantissa, scale } => Value::String(format!("{mantissa}e-{scale}")),
        CellRef::Json(t) => serde_json::from_str(t).unwrap_or_else(|_| Value::String(t.into())),
        CellRef::Big(t)
        | CellRef::BigDecimal(t)
        | CellRef::Text(t)
        | CellRef::Temporal(t)
        | CellRef::Uuid(t)
        | CellRef::Ip(t)
        | CellRef::Enum(t) => Value::String(t.into()),
    }
}

/// A result's rows as `T`, by column name.
pub fn decode<T: DeserializeOwned>(rs: &ResultSet) -> Result<Vec<T>, LineageError> {
    let cols = &rs.schema().columns;
    (0..rs.len())
        .map(|r| {
            let row: Map<String, Value> = cols
                .iter()
                .enumerate()
                .map(|(c, meta)| (meta.name.clone(), cell_json(rs.cell(r, c))))
                .collect();
            serde_json::from_value(Value::Object(row)).map_err(|e| LineageError::Query {
                message: format!("unexpected lineage row: {e}"),
                details: None,
            })
        })
        .collect()
}

#[cfg(test)]
#[path = "source_tests.rs"]
mod tests;
