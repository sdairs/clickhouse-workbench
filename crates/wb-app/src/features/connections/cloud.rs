//! The Cloud side of Connections (WB-037 "Cloud side"): for a Cloud ClickHouse service, the
//! ClickPipes that load into it and the Query API endpoints that read it, through chctl (all
//! read-only), cached 60 s per service. Each section fails on its own: a chctl failure (exit 4,
//! a permission error) is a chip on that section only.
//!
//! - `cloud clickpipe list <SERVICE_ID> --org-id <ORG> --json` (WB-034's allow-listed row type)
//! - `cloud service query-endpoint get <SERVICE_ID> --org-id <ORG> --json` (`resource_not_found`
//!   or a `null` body reads as "not enabled")
//! - `cloud query-api-endpoint list <SERVICE_ID> --org-id <ORG> --json`
//!
//! Calls go through the auth-aware chctl (an exit 4 reaches WB-016's flow) in `cloud_cwd()`. With
//! no runtime (scenes) the fake Services runs on answers inline, so scenes read the fixtures.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Sender;

use serde::de::DeserializeOwned;
use wb_chctl::models::query_endpoints::{QueryApiEndpointList, ServiceQueryEndpoint};
use wb_chctl::{Chctl, ChctlError, Invocation};
use wb_core::TargetId;
use wb_lineage::ClickPipeRow;

use super::Msg;
use crate::state::AppState;

/// How long a Cloud-side read is used as is.
pub const FRESH_FOR: f64 = 60.0;

/// Why one section is missing: the chip text and the full error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chip {
    pub text: String,
    pub detail: String,
}

impl Chip {
    fn of(what: &str, e: &ChctlError) -> Chip {
        match e {
            ChctlError::AuthRequired { message, .. } => Chip {
                text: format!("{what}: sign in to see them"),
                detail: message.clone(),
            },
            other => {
                let detail = other
                    .envelope()
                    .map(|env| env.message)
                    .unwrap_or_else(|| other.to_string());
                Chip {
                    text: format!("{what} unavailable"),
                    detail,
                }
            }
        }
    }
}

/// One section's result.
pub type Part<T> = Option<Result<T, Chip>>;

/// The Cloud side of one service.
#[derive(Clone, Debug, Default)]
pub struct Side {
    pub pipes: Part<Vec<ClickPipeRow>>,
    /// `Ok(None)`: the service has no Query API endpoint.
    pub endpoint: Part<Option<ServiceQueryEndpoint>>,
    pub saved: Part<QueryApiEndpointList>,
    pub fetched_at: Option<f64>,
    pub busy: bool,
}

/// What a fetch brings back.
#[derive(Clone, Debug)]
pub struct Fetched {
    pub pipes: Result<Vec<ClickPipeRow>, Chip>,
    pub endpoint: Result<Option<ServiceQueryEndpoint>, Chip>,
    pub saved: Result<QueryApiEndpointList, Chip>,
}

/// The three invocations for `service` in `org`.
pub fn invocations(org: &str, service: &str, cwd: Option<&PathBuf>) -> [Invocation; 3] {
    let inv = |args: &[&str], label: &str| {
        let mut i = Invocation::new(args.iter().copied())
            .json()
            .label(label.to_owned());
        if let Some(c) = cwd {
            i = i.cwd(c.clone());
        }
        i
    };
    [
        inv(
            &["cloud", "clickpipe", "list", service, "--org-id", org],
            "Read ClickPipes for Connections",
        ),
        inv(
            &[
                "cloud",
                "service",
                "query-endpoint",
                "get",
                service,
                "--org-id",
                org,
            ],
            "Read the Query API endpoint",
        ),
        inv(
            &[
                "cloud",
                "query-api-endpoint",
                "list",
                service,
                "--org-id",
                org,
            ],
            "Read saved Query API endpoints",
        ),
    ]
}

fn not_found(e: &ChctlError) -> bool {
    matches!(e, ChctlError::Runtime { code, .. } if code == "resource_not_found" || code == "not_found")
}

fn endpoint_of(r: Result<String, ChctlError>) -> Result<Option<ServiceQueryEndpoint>, Chip> {
    match r {
        Ok(stdout) if stdout.trim().is_empty() || stdout.trim() == "null" => Ok(None),
        Ok(stdout) => wb_chctl::decode(&stdout)
            .map(Some)
            .map_err(|e| Chip::of("Query API endpoint", &e)),
        Err(e) if not_found(&e) => Ok(None),
        Err(e) => Err(Chip::of("Query API endpoint", &e)),
    }
}

fn decoded<T: DeserializeOwned>(what: &str, r: Result<String, ChctlError>) -> Result<T, Chip> {
    r.and_then(|s| wb_chctl::decode(&s))
        .map_err(|e| Chip::of(what, &e))
}

fn assemble(outs: [Result<String, ChctlError>; 3]) -> Fetched {
    let [p, e, l] = outs;
    Fetched {
        pipes: decoded("ClickPipes", p),
        endpoint: endpoint_of(e),
        saved: decoded("Saved endpoints", l),
    }
}

/// Starts a read of `target`'s Cloud side unless it is fresh or running (`force` refetches).
pub fn ensure(s: &mut AppState, target: &TargetId, force: bool) {
    let TargetId::CloudService { org, id } = target else {
        return;
    };
    let now = s.connections.now;
    let view = s.connections.views.entry(target.clone()).or_default();
    if view.cloud.busy {
        return;
    }
    if !force && view.cloud.fetched_at.is_some_and(|t| now - t < FRESH_FOR) {
        return;
    }
    let cwd = crate::features::cloud_auth::cloud_cwd(s);
    let [a, b, c] = invocations(org, id, cwd.as_ref());
    let handle = s
        .connections
        .exec
        .clone()
        .or_else(|| s.services.runtime_handle());
    let chctl: Option<Arc<dyn Chctl>> = crate::features::cloud_auth::aware_chctl(s)
        .or_else(|| s.services.fake().map(|f| f.clone() as Arc<dyn Chctl>));
    match (handle, chctl) {
        (Some(h), Some(chctl)) => {
            let tx: Sender<Msg> = s.connections.tx.clone();
            let wake = crate::services::wake(&s.services);
            let t = target.clone();
            s.connections.views.entry(t.clone()).or_default().cloud.busy = true;
            h.spawn(async move {
                let run = |i: Invocation| {
                    let chctl = chctl.clone();
                    async move { chctl.run(i).await.map(|o| o.stdout) }
                };
                let (p, e, l) = tokio::join!(run(a), run(b), run(c));
                let _ = tx.send(Msg::Cloud {
                    target: t,
                    fetched: assemble([p, e, l]),
                });
                wake();
            });
        }
        (None, _) => {
            // Headless: answer from the fake inline (scenes read the fixtures).
            let Some(fake) = s.services.fake().cloned() else {
                return;
            };
            let run = |i: &Invocation| fake.respond_now(i).map(|o| o.stdout);
            let f = assemble([run(&a), run(&b), run(&c)]);
            land(s, target, f);
        }
        (Some(_), None) => {}
    }
}

/// A fetch landed.
pub fn land(s: &mut AppState, target: &TargetId, f: Fetched) {
    let now = s.connections.now;
    let v = s.connections.views.entry(target.clone()).or_default();
    v.cloud = Side {
        pipes: Some(f.pipes),
        endpoint: Some(f.endpoint),
        saved: Some(f.saved),
        fetched_at: Some(now),
        busy: false,
    };
    s.connections.dirty = true;
}

/// A pipe's source kind, as the line shows it.
pub fn source_kind(p: &ClickPipeRow) -> &'static str {
    let Some(src) = &p.source else {
        return "unknown source";
    };
    if src.kafka.is_some() {
        "Kafka"
    } else if src.object_storage.is_some() {
        "Object storage"
    } else if src.postgres.is_some() {
        "Postgres CDC"
    } else if src.mysql.is_some() {
        "MySQL CDC"
    } else if src.mongodb.is_some() {
        "MongoDB CDC"
    } else if src.kinesis.is_some() {
        "Kinesis"
    } else if src.pubsub.is_some() {
        "Pub/Sub"
    } else {
        "unknown source"
    }
}

/// `database.table`, when the pipe names one.
pub fn destination(p: &ClickPipeRow) -> Option<String> {
    let d = p.destination.as_ref()?;
    match (&d.database, &d.table) {
        (Some(db), Some(t)) => Some(format!("{db}.{t}")),
        (None, Some(t)) => Some(t.clone()),
        _ => None,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn invocations_are_read_only_json() {
        let [a, b, c] = invocations("o", "s", None);
        assert_eq!(
            a.args,
            ["cloud", "clickpipe", "list", "s", "--org-id", "o", "--json"]
        );
        assert_eq!(
            b.args,
            [
                "cloud",
                "service",
                "query-endpoint",
                "get",
                "s",
                "--org-id",
                "o",
                "--json"
            ]
        );
        assert_eq!(
            c.args,
            [
                "cloud",
                "query-api-endpoint",
                "list",
                "s",
                "--org-id",
                "o",
                "--json"
            ]
        );
        assert!(!a.mutating && !b.mutating && !c.mutating);
    }

    #[test]
    fn sections_fail_on_their_own() {
        let pipes = include_str!("../../../../../fixtures/chctl/cloud-clickpipe-list.json");
        let f = assemble([
            Ok(pipes.to_owned()),
            Err(ChctlError::AuthRequired {
                code: "auth_required".into(),
                message: "sign in".into(),
            }),
            Ok("{\"items\": []}".into()),
        ]);
        let p = f.pipes.unwrap();
        assert_eq!(source_kind(&p[0]), "Kafka");
        assert_eq!(destination(&p[0]).as_deref(), Some("ingest.events"));
        assert!(f.endpoint.unwrap_err().text.contains("sign in"));
        assert!(f.saved.unwrap().endpoints().is_empty());
        let f = assemble([Ok("[]".into()), Ok("null".into()), Ok("[]".into())]);
        assert_eq!(f.endpoint.unwrap(), None);
    }
}
