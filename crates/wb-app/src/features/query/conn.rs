//! The query tab's transports (FU-03): [`wire`] installs `s.query.resolver` and
//! `s.query.enable_resolver` on WB-024-b's `ConnectionResolver`.
//!
//! - Local servers, remotes and Cloud services with a saved password go over `HttpDirect`.
//! - Cloud services with no password go over `ChctlQueryApi` on Services' chctl (its
//!   `CommandSink`, so every call is in the command log; wrapped by WB-016's `aware_chctl`, so an
//!   exit 4 reaches the auth flow), run in WB-016's `cloud_cwd()`. Before a window has chctl
//!   (headless runs, scenes) the fake Services runs on stands in.
//! - The "Enable Query API" re-run is `ChctlQueryApi::allow_auto_enable` on the same chctl.
//!
//! Passwords come from WB-048's `CachedSecrets` (the keychain; a memory store when headless and
//! in tests). A resolver call can read the keychain, so the run pipeline calls it on the worker.
//! `wire` rebuilds when Services' chctl or project changes, and only replaces resolvers it
//! installed itself: a test that set its own keeps it.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use wb_chctl::Chctl;
use wb_core::secrets::{CachedSecrets, store_from_env};
use wb_core::{Status, Target, TargetId};
use wb_query::chctl::ChctlQueryApi;
use wb_query::conn::{ConnectionResolver, SecretSource};
use wb_query::error::ResolveError;
use wb_query::transport::{QueryRequest, Resolved, Route};

use super::state::{Msg, Readiness, Resolver};
use crate::shell::TabId;
use crate::state::AppState;

/// The chctl (or fake) and project a [`Wiring`] was built on.
type BuiltOn = (Option<Arc<dyn Chctl>>, Option<PathBuf>);

/// What [`wire`] installed, and from what.
pub struct Wiring {
    /// The chctl (or fake) and project the resolvers were built on; `None` before the first wire.
    built: Option<BuiltOn>,
    /// The resolver this module installed (a placeholder until the first [`wire`]).
    pub resolver: Resolver,
    pub enable: Option<Resolver>,
    secrets: Option<Arc<CachedSecrets>>,
}

impl Default for Wiring {
    fn default() -> Self {
        Wiring {
            built: None,
            resolver: Arc::new(|_: &Target| Err(ResolveError::Unsupported)),
            enable: None,
            secrets: None,
        }
    }
}

fn same(a: &Option<Arc<dyn Chctl>>, b: &Option<Arc<dyn Chctl>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        _ => false,
    }
}

/// Installs the resolvers on the chctl Services runs on, once and again whenever that chctl or
/// the watched project changes. Returns whether it (re)built them.
pub fn wire(s: &mut AppState) -> bool {
    let source: Option<Arc<dyn Chctl>> = s
        .services
        .chctl
        .clone()
        .or_else(|| s.services.fake().cloned().map(|f| -> Arc<dyn Chctl> { f }));
    let project = s.projects.active_path().map(Path::to_path_buf);
    let w = &s.query.wiring;
    if let Some((c, p)) = &w.built
        && same(c, &source)
        && *p == project
    {
        return false;
    }
    let ours = Arc::ptr_eq(&s.query.resolver, &w.resolver);
    let ours_enable = match (&s.query.enable_resolver, &w.enable) {
        (None, _) => true,
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (Some(_), None) => false,
    };
    // The window's chctl reports exit 4 to the auth flow; the fake answers headless runs as is.
    let chctl = match s.services.chctl {
        Some(_) => crate::features::cloud_auth::aware_chctl(s),
        None => source.clone(),
    };
    let cwd = crate::features::cloud_auth::cloud_cwd(s);
    let secrets = s.query.wiring.secrets.clone().unwrap_or_else(|| {
        Arc::new(CachedSecrets::new(store_from_env(
            rune::is_headless() || cfg!(test),
        )))
    });
    let source_of: Arc<dyn SecretSource> = secrets.clone();
    let mut conn = ConnectionResolver::new(source_of);
    if let Some(c) = &chctl {
        conn = conn.with_query_api(c.clone(), cwd.clone());
    }
    let resolver = resolver(Arc::new(conn));
    let enable = chctl.map(|c| enable_resolver(c, cwd));
    if ours {
        s.query.resolver = resolver.clone();
    }
    if ours_enable {
        s.query.enable_resolver = enable.clone();
    }
    s.query.wiring = Wiring {
        built: Some((source, project)),
        resolver,
        enable,
        secrets: Some(secrets),
    };
    true
}

/// A target to a transport: the run's own copy of the target (as the inventory had it when the
/// run started) goes into the resolver's snapshot first, so no separate sync is needed.
fn resolver(conn: Arc<ConnectionResolver>) -> Resolver {
    Arc::new(move |t: &Target| {
        conn.insert(t.clone());
        conn.resolve(&t.id)
    })
}

/// The confirmed "Enable Query API" re-run: the Query API without `--no-auto-enable`.
fn enable_resolver(chctl: Arc<dyn Chctl>, cwd: Option<PathBuf>) -> Resolver {
    Arc::new(move |t: &Target| {
        let api = ChctlQueryApi::for_target(chctl.clone(), &t.id)?
            .cwd(cwd.clone())
            .allow_auto_enable();
        Ok(Resolved {
            transport: Arc::new(api),
            route: Route::QueryApi,
            wakes: t.status == Status::Idle,
        })
    })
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
    if !matches!(super::run::readiness_of(&t), Readiness::Ready { .. }) {
        return;
    }
    let Some(handle) = s.services.runtime_handle() else {
        return;
    };
    let resolver = s.query.resolver.clone();
    let wake = crate::services::wake(&s.services);
    s.query.databases.insert(target.clone(), DbList::Loading);
    let sender = s.query.tx.clone();
    let id = target.clone();
    handle.spawn(async move {
        let q = QueryRequest::internal("SHOW DATABASES", Default::default()).tag("schema");
        let resolved = match resolver(&t) {
            Ok(r) => r,
            Err(e) => {
                let _ = sender.send(Msg::Databases {
                    target: id,
                    result: Err(e.to_string()),
                });
                wake();
                return;
            }
        };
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
        wake();
    });
}

/// The server lost the tab's session and `Session` renewed it: say what was replayed.
pub fn session_renewed(s: &mut AppState, tab: TabId, replayed: usize, temporary_tables_lost: bool) {
    use crate::features::jobs::{ToastKind, ToastSpec};
    let mut body = match replayed {
        0 => "The server had lost this tab's session, so a new one was started.".to_owned(),
        1 => "The server had lost this tab's session; its SET/USE statement was replayed.".into(),
        n => format!(
            "The server had lost this tab's session; its {n} SET/USE statements were replayed."
        ),
    };
    if temporary_tables_lost {
        body.push_str(" Temporary tables created in it are gone.");
    }
    s.toasts.push(ToastSpec {
        key: format!("query-session-{}", tab.key()),
        title: "Session renewed".into(),
        body: Some(body),
        kind: ToastKind::Info,
        action: None,
    });
}

#[cfg(test)]
#[path = "conn_tests.rs"]
mod tests;
