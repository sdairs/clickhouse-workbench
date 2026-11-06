//! The domain model (design/01-architecture.md, "Domain model"): what every view reads.

use std::path::PathBuf;

use uuid::Uuid;

use crate::target_id::TargetId;

/// Seconds since the app started, from `poll` (virtual when headless).
pub type AppTime = f64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Engine {
    ClickHouse,
    Postgres,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Location {
    Local { project: PathBuf },
    Cloud { provider: String, region: String },
    Remote { group: String },
}

/// Environment tags (WB-022 applies them; mapping leaves `Target.env` `None`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EnvTag {
    Dev,
    Test,
    Staging,
    Prod,
    Custom(String),
}

/// The status vocabulary of design/02-ux.md. `Unknown` carries the raw value in
/// `TargetFacts::raw_state` when there is one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Status {
    Running,
    Stopped,
    Starting,
    Stopping,
    Idle,
    Awaking,
    Provisioning,
    Degraded,
    Failed,
    Unknown,
    Unreachable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Protocol {
    Http,
    Https,
    Native,
    NativeTls,
    MySql,
    Postgres,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub protocol: Protocol,
    pub host: String,
    pub port: u16,
    pub tls: bool,
    pub username: Option<String>,
}

/// What a target's source said beyond status and endpoints. Cloud emits no `tier`, so there is
/// none here.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TargetFacts {
    pub pid: Option<u32>,
    pub replicas: Option<i64>,
    pub replicas_range: Option<(i64, i64)>,
    /// Per-replica memory range in GB, `(min, max)`.
    pub memory_gb: Option<(f64, f64)>,
    pub profile: Option<String>,
    pub idle_scaling: Option<bool>,
    pub idle_timeout_min: Option<f64>,
    pub read_only: Option<bool>,
    /// A lifecycle the status vocabulary folds away (`terminating`, `softdeleting`).
    pub lifecycle: Option<String>,
    /// The verbatim state behind a `Status::Unknown`.
    pub raw_state: Option<String>,
    /// A Cloud service's resource tags `(key, value)`, in order (WB-022 suggests env tags from them).
    pub cloud_tags: Vec<(String, String)>,
    /// A Cloud service's `state` as chctl printed it, whatever it maps to (WB-017's status pill
    /// and row detail tell `partially_running` from `degraded`).
    pub cloud_state: Option<String>,
    /// A Cloud service's `dataWarehouseId`: services sharing one are a warehouse (WB-017).
    pub warehouse: Option<String>,
    /// A Cloud service's `isPrimary` within its warehouse.
    pub primary: Option<bool>,
}

/// Which chctl command produced a target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    LocalClickHouseList,
    LocalPostgresList,
    LocalGlobal,
    CloudServiceList,
    CloudServiceGet,
    /// `cloud postgres list` / `cloud postgres get` (WB-020).
    CloudPostgresList,
    CloudPostgresGet,
    Remote,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub id: TargetId,
    pub display_name: String,
    pub kind: Engine,
    pub location: Location,
    pub env: Option<EnvTag>,
    pub status: Status,
    pub version: Option<String>,
    pub endpoints: Vec<Endpoint>,
    pub facts: TargetFacts,
    pub last_refreshed: AppTime,
    pub source: Source,
}

impl Target {
    /// Equal in everything a view shows: `last_refreshed` and `source` don't count.
    pub fn same_visible(&self, other: &Target) -> bool {
        self.id == other.id
            && self.display_name == other.display_name
            && self.kind == other.kind
            && self.location == other.location
            && self.env == other.env
            && self.status == other.status
            && self.version == other.version
            && self.endpoints == other.endpoints
            && self.facts == other.facts
    }
}

/// What one refresh covers. Applying an update replaces everything inside its scope.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope {
    /// One engine's list in one project (`local clickhouse list` or `local postgres list`).
    LocalProject {
        project: PathBuf,
        engine: Engine,
    },
    /// `local clickhouse list --global`: running ClickHouse servers in any project.
    LocalGlobal,
    /// `cloud service list --org-id O`.
    CloudOrg(String),
    /// `cloud service get ID --org-id O`.
    CloudService {
        org: String,
        id: String,
    },
    /// `cloud postgres list --org-id O` (WB-020).
    CloudPostgresOrg(String),
    /// `cloud postgres get ID --org-id O` (WB-020).
    CloudPostgres {
        org: String,
        id: String,
    },
    Remote(Uuid),
}

impl Scope {
    pub fn is_cloud(&self) -> bool {
        matches!(
            self,
            Self::CloudOrg(_)
                | Self::CloudService { .. }
                | Self::CloudPostgresOrg(_)
                | Self::CloudPostgres { .. }
        )
    }

    pub fn is_local(&self) -> bool {
        matches!(self, Self::LocalProject { .. } | Self::LocalGlobal)
    }

    /// Whether `t` belongs to this scope. Project lists own their project's targets; the
    /// global list owns only what it alone found (`Source::LocalGlobal`).
    pub fn contains(&self, t: &Target) -> bool {
        match (self, &t.id) {
            (
                Self::LocalProject { project, engine },
                TargetId::LocalClickHouse { project: p, .. },
            ) => *engine == Engine::ClickHouse && p == project && t.source != Source::LocalGlobal,
            (
                Self::LocalProject { project, engine },
                TargetId::LocalPostgres { project: p, .. },
            ) => *engine == Engine::Postgres && p == project,
            (Self::LocalGlobal, TargetId::LocalClickHouse { .. }) => {
                t.source == Source::LocalGlobal
            }
            (Self::CloudOrg(org), TargetId::CloudService { org: o, .. }) => o == org,
            (Self::CloudService { org, id }, TargetId::CloudService { org: o, id: i }) => {
                o == org && i == id
            }
            (Self::CloudPostgresOrg(org), TargetId::CloudPostgres { org: o, .. }) => o == org,
            (Self::CloudPostgres { org, id }, TargetId::CloudPostgres { org: o, id: i }) => {
                o == org && i == id
            }
            (Self::Remote(id), TargetId::Remote { id: i }) => i == id,
            _ => false,
        }
    }
}

/// One successful refresh: every target inside `scope`, as of `at`.
#[derive(Clone, Debug, PartialEq)]
pub struct Update {
    pub scope: Scope,
    pub targets: Vec<Target>,
    pub at: AppTime,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    pub added: Vec<TargetId>,
    pub removed: Vec<TargetId>,
    pub changed: Vec<TargetId>,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.changed.is_empty()
    }

    pub fn extend(&mut self, other: Changes) {
        self.added.extend(other.added);
        self.removed.extend(other.removed);
        self.changed.extend(other.changed);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ScopeHealth {
    Fresh,
    /// The last refresh failed; data is from before `since`. `code` is the chctl error code
    /// (or the failure kind: `timeout`, `spawn`, `decode`, …).
    Stale {
        since: AppTime,
        code: String,
    },
    /// Cloud credentials are missing or rejected ("? auth needed").
    AuthRequired,
}
