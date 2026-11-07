//! Where Cloud Postgres rows come from: `cloud postgres list --org-id <org> --json` for every
//! organization the org list found, through WB-006's scheduler (`RefreshKind::CloudPostgres`,
//! mapped by `wb_core::map::cloud_postgres` into `Scope::CloudPostgresOrg`), in WB-016's
//! `cloud_cwd()`.
//!
//! Cadence: the Cloud table's 30 s (90 s unfocused), 10 s while a service of the org is
//! transitional; paused with the rest of Cloud on exit 4 (the kind is a Cloud kind).
//!
//! A fake chctl lists Postgres only when its scenario has a `cloud postgres …` rule matching the
//! org's list (a catch-all such as `cloud **` doesn't count): scenarios written before WB-020 know nothing about Postgres, and an unmatched call would
//! read as a failed refresh in their scenes.

use wb_chctl::fake::Pattern;
use wb_chctl::fake::pattern::argv_matches;
use wb_core::{RefreshKind, Scope, Update};

use super::status;
use crate::state::AppState;

/// The list interval while a service of the org is transitional.
pub const FAST_LIST: f64 = 10.0;

/// `cloud postgres list --org-id <org> --json`.
pub fn list_args(org: &str) -> Vec<String> {
    ["cloud", "postgres", "list", "--org-id", org, "--json"]
        .map(str::to_owned)
        .to_vec()
}

/// `cloud postgres get <id> --org-id <org> --json`.
pub fn get_args(org: &str, id: &str) -> Vec<String> {
    ["cloud", "postgres", "get", id, "--org-id", org, "--json"]
        .map(str::to_owned)
        .to_vec()
}

pub fn command(args: &[String]) -> String {
    format!("clickhousectl {}", args.join(" "))
}

pub fn kind(org: &str) -> RefreshKind {
    RefreshKind::CloudPostgres {
        org: org.to_owned(),
    }
}

/// Whether `org`'s Postgres list should run: always on the real chctl; on a fake, only when the
/// scenario answers it.
fn lists(s: &AppState, org: &str) -> bool {
    match s.services.fake() {
        None => true,
        Some(f) => {
            let args = list_args(org);
            f.scenario()
                .rules
                .iter()
                // A rule that names `postgres` (not a catch-all such as `cloud **`).
                .any(|r| {
                    matches!(r.argv.get(1), Some(Pattern::Exact(p)) if p == "postgres")
                        && argv_matches(&r.argv, &args)
                })
        }
    }
}

/// Whether any Postgres service of `org` is transitional.
pub fn org_transitional(s: &AppState, org: &str) -> bool {
    let scope = Scope::CloudPostgresOrg(org.to_owned());
    s.inventory
        .store
        .iter()
        .any(|t| scope.contains(t) && status::transitional(t))
}

/// Watches each org's Postgres list (and unwatches orgs that went), and retimes it. True when
/// the store changed.
pub fn sync(s: &mut AppState) -> bool {
    // The orgs the inventory polls (FU-21: expanded ones, and the active one's first load).
    let orgs: Vec<String> = s.inventory.polled_orgs();
    let want: Vec<String> = orgs.iter().filter(|o| lists(s, o)).cloned().collect();
    let mut changed = false;
    let gone: Vec<String> = s
        .cloud_postgres
        .watched
        .iter()
        .filter(|o| !want.contains(o))
        .cloned()
        .collect();
    for org in gone {
        s.inventory.scheduler.unwatch(&kind(&org));
        s.cloud_postgres.watched.retain(|o| *o != org);
        if s.inventory.orgs.iter().any(|o| o.id == org) {
            // Collapsed, not gone: its loaded rows stay for open tabs.
            continue;
        }
        let at = s.cloud_postgres.now;
        changed |= !s
            .inventory
            .store
            .apply(Update {
                scope: Scope::CloudPostgresOrg(org.clone()),
                targets: Vec::new(),
                at,
            })
            .is_empty();
    }
    let slow = s.inventory.scheduler.cadence().cloud;
    for org in &want {
        if !s.cloud_postgres.watched.contains(org) {
            s.inventory.scheduler.watch(kind(org));
            s.cloud_postgres.watched.push(org.clone());
        }
        let every = if org_transitional(s, org) {
            FAST_LIST
        } else {
            slow
        };
        s.inventory.scheduler.set_interval(kind(org), every);
    }
    changed
}
