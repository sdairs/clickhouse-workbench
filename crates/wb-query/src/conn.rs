//! Connection resolution (WB-024-b): a [`TargetId`] to a transport, from the inventory snapshot
//! and a [`SecretSource`]. Never runs chctl at query time.
//!
//! | `TargetId` | Endpoint | User / password | Transport |
//! | --- | --- | --- | --- |
//! | `LocalClickHouse` | the `Http` endpoint's port | `default`, no password | `HttpDirect`, `http://127.0.0.1:<port>` |
//! | `CloudService` | the `Https` endpoint | endpoint user (else `default`) + keychain | `HttpDirect` (TLS); no password → `ChctlQueryApi` |
//! | `Remote` | the `Http`/`Https` endpoint (scheme from its TLS flag) | endpoint user (else `default`) + keychain | `HttpDirect` |
//! | `LocalPostgres`, `CloudPostgres` | — | — | `ResolveError::Unsupported` |
//!
//! A target that is not running, not in the inventory, or without an HTTP endpoint is
//! `ResolveError::NotReady(status)`. An `Idle` Cloud service resolves with `wakes: true` and a
//! 120 s connect timeout. A remote's status is a probe result, so any status resolves when it has
//! an endpoint. Transports are cached per target while its endpoint, user and password stay the
//! same, so the probe and the `readonly=1` fallback are remembered.
//!
//! [`ConnectionResolver::resolve`] reads the [`SecretSource`], and a cache miss reads the
//! keychain: call it off the UI thread.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use wb_chctl::{Chctl, Secret};
use wb_core::secrets::{CachedSecrets, SecretKind};
use wb_core::{Engine, InventoryStore, Protocol, Status, Target, TargetId};

pub use crate::error::ResolveError;
use crate::http::{CONNECT_TIMEOUT, HttpDirect, HttpEndpoint, Site, WAKE_CONNECT_TIMEOUT};
pub use crate::transport::{Resolved, Route};

/// Where passwords come from (WB-048's `CachedSecrets`; tests use a map).
pub trait SecretSource: Send + Sync {
    fn password(&self, t: &TargetId) -> Option<Secret>;
}

/// The keychain-backed source. A cache miss reads the keychain (blocking); a store error reads
/// as "no password".
impl SecretSource for CachedSecrets {
    fn password(&self, t: &TargetId) -> Option<Secret> {
        self.get(t, SecretKind::Password).ok().flatten()
    }
}

impl SecretSource for HashMap<TargetId, Secret> {
    fn password(&self, t: &TargetId) -> Option<Secret> {
        self.get(t).cloned()
    }
}

/// Resolves targets to transports. See the module docs.
pub struct ConnectionResolver {
    secrets: Arc<dyn SecretSource>,
    chctl: Option<Arc<dyn Chctl>>,
    cloud_cwd: Mutex<Option<PathBuf>>,
    targets: Mutex<BTreeMap<TargetId, Target>>,
    cache: Mutex<HashMap<TargetId, (HttpEndpoint, HttpDirect)>>,
}

impl fmt::Debug for ConnectionResolver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectionResolver")
            .field("targets", &lock(&self.targets).len())
            .field("query_api", &self.chctl.is_some())
            .finish_non_exhaustive()
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl ConnectionResolver {
    /// A resolver without the Query API: Cloud services without a password are `Unsupported`.
    pub fn new(secrets: Arc<dyn SecretSource>) -> Self {
        ConnectionResolver {
            secrets,
            chctl: None,
            cloud_cwd: Mutex::new(None),
            targets: Mutex::default(),
            cache: Mutex::default(),
        }
    }

    /// Route Cloud services without a password through `ChctlQueryApi` on `chctl`, run in
    /// `cloud_cwd` (WB-016's `cloud_cwd()`).
    pub fn with_query_api(mut self, chctl: Arc<dyn Chctl>, cloud_cwd: Option<PathBuf>) -> Self {
        self.chctl = Some(chctl);
        *lock(&self.cloud_cwd) = cloud_cwd;
        self
    }

    /// Follow WB-016's `cloud_cwd()` when the active project changes.
    pub fn set_cloud_cwd(&self, dir: Option<PathBuf>) {
        *lock(&self.cloud_cwd) = dir;
    }

    /// Take a snapshot of the inventory (call when its generation changes).
    pub fn snapshot(&self, inv: &InventoryStore) {
        let targets = inv.iter().map(|t| (t.id.clone(), t.clone())).collect();
        *lock(&self.targets) = targets;
    }

    /// Put one target in the snapshot (tests, or a target resolved before the inventory has it).
    pub fn insert(&self, t: Target) {
        lock(&self.targets).insert(t.id.clone(), t);
    }

    /// The transport for `t`.
    pub fn resolve(&self, t: &TargetId) -> Result<Resolved, ResolveError> {
        match t {
            TargetId::LocalPostgres { .. } | TargetId::CloudPostgres { .. } => {
                return Err(ResolveError::Unsupported);
            }
            TargetId::LocalClickHouse { .. }
            | TargetId::CloudService { .. }
            | TargetId::Remote { .. } => {}
        }
        let target = lock(&self.targets)
            .get(t)
            .cloned()
            .ok_or(ResolveError::NotReady(Status::Unknown))?;
        if target.kind == Engine::Postgres {
            return Err(ResolveError::Unsupported);
        }
        let (ep, wakes) = match t {
            TargetId::LocalClickHouse { .. } => {
                if target.status != Status::Running {
                    return Err(ResolveError::NotReady(target.status));
                }
                let port = endpoint(&target, &[Protocol::Http])
                    .ok_or(ResolveError::NotReady(target.status))?
                    .port;
                (HttpEndpoint::local(port), false)
            }
            TargetId::CloudService { .. } => {
                let wakes = match target.status {
                    Status::Running => false,
                    Status::Idle => true,
                    s => return Err(ResolveError::NotReady(s)),
                };
                let e = endpoint(&target, &[Protocol::Https])
                    .ok_or(ResolveError::NotReady(target.status))?;
                let Some(password) = self.secrets.password(t) else {
                    return self.query_api(t, wakes);
                };
                let timeout = if wakes {
                    WAKE_CONNECT_TIMEOUT
                } else {
                    CONNECT_TIMEOUT
                };
                let user = e.username.as_deref().unwrap_or("default");
                let ep = HttpEndpoint::remote(Site::Cloud, &e.host, e.port, true, user)
                    .password(Some(password))
                    .connect_timeout(timeout);
                (ep, wakes)
            }
            _ => {
                let e = endpoint(&target, &[Protocol::Https, Protocol::Http])
                    .ok_or(ResolveError::NotReady(target.status))?;
                let user = e.username.as_deref().unwrap_or("default");
                let ep = HttpEndpoint::remote(Site::Remote, &e.host, e.port, e.tls, user)
                    .password(self.secrets.password(t));
                (ep, false)
            }
        };
        let http = self.http(t, ep)?;
        Ok(Resolved {
            transport: Arc::new(http),
            route: Route::Http,
            wakes,
        })
    }

    fn query_api(&self, t: &TargetId, wakes: bool) -> Result<Resolved, ResolveError> {
        let chctl = self.chctl.clone().ok_or(ResolveError::Unsupported)?;
        let api =
            crate::chctl::ChctlQueryApi::for_target(chctl, t)?.cwd(lock(&self.cloud_cwd).clone());
        Ok(Resolved {
            transport: Arc::new(api),
            route: Route::QueryApi,
            wakes,
        })
    }

    fn http(&self, t: &TargetId, ep: HttpEndpoint) -> Result<HttpDirect, ResolveError> {
        let mut cache = lock(&self.cache);
        if let Some((old, h)) = cache.get(t)
            && *old == ep
        {
            return Ok(h.clone());
        }
        // A client that cannot be built (a bad CA file) cannot connect either.
        let h =
            HttpDirect::new(ep.clone()).map_err(|_| ResolveError::NotReady(Status::Unreachable))?;
        cache.insert(t.clone(), (ep, h.clone()));
        Ok(h)
    }
}

/// The first endpoint of the first protocol in `protocols` the target has.
fn endpoint<'a>(t: &'a Target, protocols: &[Protocol]) -> Option<&'a wb_core::Endpoint> {
    protocols
        .iter()
        .find_map(|p| t.endpoints.iter().find(|e| e.protocol == *p))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design
mod tests {
    use std::path::{Path, PathBuf};

    use uuid::Uuid;
    use wb_chctl::fake::Scenario;
    use wb_chctl::models::cloud_services::Service;
    use wb_chctl::models::local_servers::ServerList;
    use wb_chctl::{FakeChctl, VecSink};
    use wb_core::{Endpoint, Location, Source, TargetFacts, Update, map};

    use super::*;
    use crate::transport::CancelKind;

    const ORG: &str = "00000000-0000-4000-8000-000000000001";
    const SENTINEL: &str = "wb-sentinel-secret";

    /// `workbench/fixtures/chctl/<name>` from this crate (see tests/chctl.rs for why not
    /// `wb_chctl::fake::fixtures_dir`).
    fn fixture<T: serde::de::DeserializeOwned>(name: &str) -> T {
        let p = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/chctl")
            .join(name);
        wb_chctl::decode(&std::fs::read_to_string(p).unwrap()).unwrap()
    }

    fn acme() -> PathBuf {
        PathBuf::from("/home/user/acme")
    }

    fn remote_id() -> TargetId {
        TargetId::Remote {
            id: Uuid::from_u128(1),
        }
    }

    /// The fixture inventory: one project's ClickHouse and Postgres lists, four Cloud services
    /// (running, idle, stopped, starting) and a remote.
    fn inventory() -> (InventoryStore, Vec<TargetId>) {
        let mut inv = InventoryStore::new();
        let local: ServerList = fixture("local-clickhouse-list.populated.json");
        let pg: ServerList = fixture("local-postgres-list.populated.json");
        inv.apply(Update {
            scope: wb_core::Scope::LocalProject {
                project: acme(),
                engine: Engine::ClickHouse,
            },
            targets: map::local(&acme(), &local, 0.0),
            at: 0.0,
        });
        inv.apply(Update {
            scope: wb_core::Scope::LocalProject {
                project: acme(),
                engine: Engine::Postgres,
            },
            targets: map::local(&acme(), &pg, 0.0),
            at: 0.0,
        });
        let mut cloud = Vec::new();
        for state in ["running", "idle", "stopped", "starting"] {
            let mut s: Service = fixture(&format!("cloud-service-get.{state}.json"));
            s.id = format!("svc-{state}");
            let t = map::cloud_service_get(ORG, &s, 0.0).unwrap();
            cloud.push(t.id.clone());
            inv.apply(Update {
                scope: wb_core::Scope::CloudService {
                    org: ORG.into(),
                    id: s.id.clone(),
                },
                targets: vec![t],
                at: 0.0,
            });
        }
        inv.apply(Update {
            scope: wb_core::Scope::Remote(Uuid::from_u128(1)),
            targets: vec![Target {
                id: remote_id(),
                display_name: "warehouse".into(),
                kind: Engine::ClickHouse,
                location: Location::Remote {
                    group: "dc1".into(),
                },
                env: None,
                status: Status::Unknown,
                version: None,
                endpoints: vec![Endpoint {
                    protocol: Protocol::Https,
                    host: "ch.example.invalid".into(),
                    port: 8443,
                    tls: true,
                    username: Some("analyst".into()),
                }],
                facts: TargetFacts::default(),
                last_refreshed: 0.0,
                source: Source::Remote,
            }],
            at: 0.0,
        });
        (inv, cloud)
    }

    fn resolver(secrets: HashMap<TargetId, Secret>) -> ConnectionResolver {
        let scenario = Scenario::parse(
            "name = \"none\"\nchctl_version = \"0.5.0\"\n",
            Path::new("."),
        )
        .unwrap();
        let fake: Arc<dyn Chctl> = Arc::new(FakeChctl::new(scenario, VecSink::new()));
        let r = ConnectionResolver::new(Arc::new(secrets)).with_query_api(fake, None);
        r.snapshot(&inventory().0);
        r
    }

    fn http_endpoint(r: &ConnectionResolver, t: &TargetId) -> HttpEndpoint {
        lock(&r.cache).get(t).unwrap().0.clone()
    }

    #[test]
    fn picks_the_transport_per_row() {
        let (_, cloud) = inventory();
        let mut secrets = HashMap::new();
        secrets.insert(cloud[0].clone(), Secret::from(SENTINEL));
        secrets.insert(cloud[1].clone(), Secret::from(SENTINEL));
        secrets.insert(remote_id(), Secret::from(SENTINEL));
        let r = resolver(secrets);

        // Local: HttpDirect on 127.0.0.1:<http_port>, default user, no password.
        let local = TargetId::LocalClickHouse {
            project: acme(),
            name: "default".into(),
        };
        let res = r.resolve(&local).unwrap();
        assert_eq!((res.route, res.wakes), (Route::Http, false));
        assert_eq!(res.transport.capabilities().cancel, CancelKind::KillQuery);
        let ep = http_endpoint(&r, &local);
        assert_eq!(ep.url, "http://127.0.0.1:8123");
        assert_eq!((ep.user.as_str(), ep.password.is_none()), ("default", true));
        assert_eq!(
            (ep.site, ep.connect_timeout),
            (Site::Local, CONNECT_TIMEOUT)
        );

        // Cloud with a password: HttpDirect over TLS on the https endpoint.
        let res = r.resolve(&cloud[0]).unwrap();
        assert_eq!((res.route, res.wakes), (Route::Http, false));
        let ep = http_endpoint(&r, &cloud[0]);
        assert!(ep.url.starts_with("https://") && ep.url.ends_with(":8443"));
        assert_eq!((ep.user.as_str(), ep.site), ("default", Site::Cloud));
        assert_eq!(ep.password.as_ref().map(Secret::expose), Some(SENTINEL));

        // Idle Cloud: resolves, wakes, 120 s connect timeout.
        let res = r.resolve(&cloud[1]).unwrap();
        assert_eq!((res.route, res.wakes), (Route::Http, true));
        assert_eq!(
            http_endpoint(&r, &cloud[1]).connect_timeout,
            WAKE_CONNECT_TIMEOUT
        );

        // Remote: registry endpoint, scheme from TLS, registry user + keychain.
        let res = r.resolve(&remote_id()).unwrap();
        assert_eq!(res.route, Route::Http);
        let ep = http_endpoint(&r, &remote_id());
        assert_eq!(ep.url, "https://ch.example.invalid:8443");
        assert_eq!((ep.user.as_str(), ep.site), ("analyst", Site::Remote));
        assert!(ep.password.is_some());

        // The transport is reused while nothing changed (probe and fallback are remembered).
        let a = lock(&r.cache).get(&local).unwrap().1.clone();
        r.resolve(&local).unwrap();
        let b = lock(&r.cache).get(&local).unwrap().1.clone();
        assert!(a.same(&b));

        // Nothing secret in Debug output.
        let dbg = format!(
            "{:?} {:?} {r:?}",
            r.resolve(&cloud[0]).unwrap(),
            lock(&r.cache)
        );
        assert!(!dbg.contains(SENTINEL));
    }

    #[test]
    fn cloud_without_password_uses_the_query_api() {
        let (_, cloud) = inventory();
        let r = resolver(HashMap::new());
        let res = r.resolve(&cloud[0]).unwrap();
        assert_eq!((res.route, res.wakes), (Route::QueryApi, false));
        assert_eq!(res.transport.capabilities().cancel, CancelKind::KillProcess);
        assert!(r.resolve(&cloud[1]).unwrap().wakes);
        // Without chctl there is no route at all.
        let bare = ConnectionResolver::new(Arc::new(HashMap::<TargetId, Secret>::new()));
        bare.snapshot(&inventory().0);
        assert_eq!(
            bare.resolve(&cloud[0]).unwrap_err(),
            ResolveError::Unsupported
        );
    }

    #[test]
    fn not_ready_and_unsupported() {
        let (_, cloud) = inventory();
        let r = resolver(HashMap::new());
        let stopped = TargetId::LocalClickHouse {
            project: acme(),
            name: "dev".into(),
        };
        assert_eq!(
            r.resolve(&stopped).unwrap_err(),
            ResolveError::NotReady(Status::Stopped)
        );
        assert_eq!(
            r.resolve(&cloud[2]).unwrap_err(),
            ResolveError::NotReady(Status::Stopped)
        );
        assert_eq!(
            r.resolve(&cloud[3]).unwrap_err(),
            ResolveError::NotReady(Status::Starting)
        );
        let missing = TargetId::LocalClickHouse {
            project: acme(),
            name: "gone".into(),
        };
        assert_eq!(
            r.resolve(&missing).unwrap_err(),
            ResolveError::NotReady(Status::Unknown)
        );
        let pg = TargetId::LocalPostgres {
            project: acme(),
            key: "default-pg18".into(),
        };
        assert_eq!(r.resolve(&pg).unwrap_err(), ResolveError::Unsupported);
        let cpg = TargetId::CloudPostgres {
            org: ORG.into(),
            id: "pg".into(),
        };
        assert_eq!(r.resolve(&cpg).unwrap_err(), ResolveError::Unsupported);
        // Running but no HTTP port yet.
        let mut t = r.targets.lock().unwrap().get(&stopped).cloned().unwrap();
        t.status = Status::Running;
        r.insert(t);
        assert_eq!(
            r.resolve(&stopped).unwrap_err(),
            ResolveError::NotReady(Status::Running)
        );
    }

    #[test]
    fn cached_secrets_are_a_source() {
        use wb_core::secrets::{MemoryStore, SecretStore};
        let store = Arc::new(MemoryStore::new());
        let id = remote_id();
        store
            .set(&id, SecretKind::Password, &Secret::from(SENTINEL))
            .unwrap();
        let cached = CachedSecrets::new(store);
        let src: &dyn SecretSource = &cached;
        assert_eq!(
            src.password(&id).as_ref().map(Secret::expose),
            Some(SENTINEL)
        );
        assert!(format!("{:?}", src.password(&id)).find(SENTINEL).is_none());
        assert!(
            src.password(&TargetId::Remote {
                id: Uuid::from_u128(2)
            })
            .is_none()
        );
    }
}
