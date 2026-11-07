//! Off-thread work for Compare: each side's read through the query feature's resolver, a Cloud
//! side's configured settings through chctl, and "Count exactly", on the Services runtime (or
//! `State::exec`, for tests), landing as [`Msg`]s. With no runtime (scenes, `AppState::default`)
//! nothing starts; scenes land their data directly.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use wb_chctl::models::cloud_service_settings::ServiceSettingsList;
use wb_chctl::{Chctl, ChctlError, Invocation};
use wb_core::TargetId;

use super::load::{self, Progress};
use super::{Msg, Side, SideState};
use crate::features::connections::ErrorView;
use crate::state::AppState;

/// Where workers run: `exec` (tests), else the Services runtime.
fn handle(s: &AppState) -> Option<tokio::runtime::Handle> {
    s.compare
        .exec
        .clone()
        .or_else(|| s.services.runtime_handle())
}

fn side_of(s: &AppState, side: Side) -> Option<(u64, TargetId, String)> {
    let r = s.compare.run.as_ref()?;
    let (t, db) = match side {
        Side::Left => (&r.pair.left, &r.pair.left_db),
        Side::Right => (&r.pair.right, &r.pair.right_db),
    };
    Some((r.run_id, t.clone(), db.clone()))
}

/// Reads `side` of the current run.
pub fn load_side(s: &mut AppState, side: Side) {
    let Some((run_id, id, db)) = side_of(s, side) else {
        return;
    };
    let Some(target) = s.inventory.store.get(&id).cloned() else {
        super::land_side(
            s,
            side,
            Err(ErrorView::plain(
                "This target is no longer in the inventory.",
            )),
        );
        return;
    };
    let Some(h) = handle(s) else {
        return;
    };
    let resolver = s.query.resolver.clone();
    let tx = s.compare.tx.clone();
    let wake = crate::services::wake(&s.services);
    h.spawn(async move {
        let result = match resolver(&target) {
            Err(e) => Err(ErrorView::plain(format!("{}: {e}", target.display_name))),
            Ok(r) => {
                let ptx = tx.clone();
                let pwake = wake.clone();
                let progress: Progress = Box::new(move |step, _of, what| {
                    let _ = ptx.send(Msg::Progress {
                        run_id,
                        side,
                        step,
                        what,
                    });
                    pwake();
                });
                load::read_side(&r.transport, &db, &progress)
                    .await
                    .map(|rows| Box::new(rows.into_data(id, &db)))
            }
        };
        let _ = tx.send(Msg::Side {
            run_id,
            side,
            result,
        });
        wake();
    });
}

/// `cloud service settings list <ID> --org-id <ORG> --json`.
pub fn settings_invocation(
    org: &str,
    service: &str,
    cwd: Option<&std::path::PathBuf>,
) -> Invocation {
    let mut i = Invocation::new([
        "cloud", "service", "settings", "list", service, "--org-id", org,
    ])
    .json()
    .label("Read service settings for Compare".to_owned());
    if let Some(c) = cwd {
        i = i.cwd(c.clone());
    }
    i
}

fn settings_of(r: Result<String, ChctlError>) -> Result<Vec<(String, String)>, String> {
    let message = |e: &ChctlError| match e {
        ChctlError::AuthRequired { message, .. } => format!("Sign in to read them: {message}"),
        e => e
            .envelope()
            .map(|env| env.message)
            .unwrap_or_else(|| e.to_string()),
    };
    r.and_then(|out| wb_chctl::decode::<ServiceSettingsList>(&out))
        .map(|l| l.pairs())
        .map_err(|e| message(&e))
}

/// A Cloud side's configured settings: on the runtime, or inline from the fake (scenes).
pub fn cloud_settings(s: &mut AppState, side: Side) {
    let Some((run_id, TargetId::CloudService { org, id }, _)) = side_of(s, side) else {
        return;
    };
    let cwd = crate::features::cloud_auth::cloud_cwd(s);
    let inv = settings_invocation(&org, &id, cwd.as_ref());
    let chctl: Option<Arc<dyn Chctl>> = crate::features::cloud_auth::aware_chctl(s)
        .or_else(|| s.services.fake().map(|f| f.clone() as Arc<dyn Chctl>));
    match (handle(s), chctl) {
        (Some(h), Some(chctl)) => {
            let tx = s.compare.tx.clone();
            let wake = crate::services::wake(&s.services);
            h.spawn(async move {
                let result = settings_of(chctl.run(inv).await.map(|o| o.stdout));
                let _ = tx.send(Msg::Cloud {
                    run_id,
                    side,
                    result,
                });
                wake();
            });
        }
        (None, _) => {
            let Some(fake) = s.services.fake().cloned() else {
                return;
            };
            let result = settings_of(fake.respond_now(&inv).map(|o| o.stdout));
            if let Some(r) = s.compare.run.as_mut() {
                r.cloud[side.i()] = match result {
                    Ok(v) => super::CloudSettings::Ready(v),
                    Err(e) => super::CloudSettings::Failed(e),
                };
            }
        }
        (Some(_), None) => {}
    }
}

/// "Count exactly": `count()` for every table on both sides, 4 at a time a side.
pub fn count_exact(s: &mut AppState) {
    let Some(h) = handle(s) else {
        return;
    };
    let resolver = s.query.resolver.clone();
    let Some(r) = s.compare.run.as_mut() else {
        return;
    };
    if r.counts.running {
        return;
    }
    r.counts.running = true;
    r.counts.stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    r.counts.exact = Default::default();
    let run_id = r.run_id;
    let mut jobs = Vec::new();
    for side in Side::BOTH {
        let (t, db) = match side {
            Side::Left => (&r.pair.left, &r.pair.left_db),
            Side::Right => (&r.pair.right, &r.pair.right_db),
        };
        if let SideState::Ready(d) = &r.sides[side.i()] {
            let names: Vec<String> = d
                .inv
                .objects
                .values()
                .filter(|o| countable(&o.engine))
                .map(|o| o.name.clone())
                .collect();
            jobs.push((side, t.clone(), db.clone(), names));
        }
    }
    let stop = r.counts.stop.clone();
    let targets: Vec<_> = jobs
        .into_iter()
        .filter_map(|(side, t, db, names)| {
            Some((side, s.inventory.store.get(&t)?.clone(), db, names))
        })
        .collect();
    let tx = s.compare.tx.clone();
    let wake = crate::services::wake(&s.services);
    h.spawn(async move {
        let mut tasks = Vec::new();
        for (side, target, db, names) in targets {
            let Ok(res) = resolver(&target) else {
                continue;
            };
            let (tx, wake, stop) = (tx.clone(), wake.clone(), stop.clone());
            tasks.push(tokio::spawn(async move {
                let each = move |(name, result): load::Count| {
                    let _ = tx.send(Msg::Count {
                        run_id,
                        side,
                        name,
                        result,
                    });
                    wake();
                };
                load::count_rows(&res.transport, &db, &names, stop, &each).await;
            }));
        }
        for t in tasks {
            let _ = t.await;
        }
        let _ = tx.send(Msg::CountsDone { run_id });
        wake();
    });
}

/// Stops "Count exactly" (statements already sent finish; nothing new starts).
pub fn stop_counts(s: &mut AppState) {
    if let Some(r) = s.compare.run.as_mut() {
        r.counts.stop.store(true, Ordering::Relaxed);
        r.counts.running = false;
    }
}

/// Views and dictionaries have no rows of their own to count.
pub fn countable(engine: &str) -> bool {
    !matches!(
        engine,
        "MaterializedView" | "View" | "Dictionary" | "LiveView" | "WindowView"
    )
}

/// A `count()` over this engine reads a remote source (WB-039: `PostgreSQL`, `URL`, …), so the
/// row counts warn there; `Merge`, `Buffer` and `Null` read only this server.
pub fn reads_remote(engine: &str) -> bool {
    let family = engine.split('(').next().unwrap_or(engine);
    matches!(
        family,
        "PostgreSQL"
            | "MaterializedPostgreSQL"
            | "MySQL"
            | "MongoDB"
            | "Redis"
            | "SQLite"
            | "ODBC"
            | "JDBC"
            | "URL"
            | "S3"
            | "S3Queue"
            | "AzureBlobStorage"
            | "AzureQueue"
            | "HDFS"
            | "Hive"
            | "Iceberg"
            | "IcebergS3"
            | "IcebergAzure"
            | "IcebergHDFS"
            | "DeltaLake"
            | "Hudi"
            | "Kafka"
            | "RabbitMQ"
            | "NATS"
            | "Distributed"
            | "ExternalDistributed"
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_remote_reading_engines_warn() {
        for e in ["PostgreSQL", "URL", "S3", "MySQL", "Distributed"] {
            assert!(super::reads_remote(e), "{e}");
        }
        for e in [
            "MergeTree",
            "SharedMergeTree",
            "Merge",
            "Buffer",
            "Null",
            "Memory",
        ] {
            assert!(!super::reads_remote(e), "{e}");
        }
    }
}
