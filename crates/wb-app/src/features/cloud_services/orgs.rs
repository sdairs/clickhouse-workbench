//! Organizations and their refresh: `cloud org list` every 10 minutes (orgs rarely change), and
//! a boost on an org's `cloud service list` while any of its services is transitional.
//!
//! WB-006's `Inventory` already watches `CloudServices { org }` for every org the org list finds
//! and unwatches the ones that disappear; this module only retimes them.

use std::collections::BTreeSet;

use wb_chctl::models::cloud_orgs::Org;
use wb_core::{AppTime, Inventory, Lane, RefreshKind, Scope};

use super::rows;

/// `cloud org list` interval (seconds), focused or not.
pub const ORG_INTERVAL: f64 = 600.0;

/// Sets the org list's cadence (idempotent).
pub fn set_cadence(inv: &mut Inventory) {
    inv.scheduler
        .set_interval(RefreshKind::CloudOrgs, ORG_INTERVAL);
}

/// The organizations, ordered by name (then id).
pub fn sorted(inv: &Inventory) -> Vec<&Org> {
    let mut orgs: Vec<&Org> = inv.orgs.iter().collect();
    orgs.sort_by(|a, b| (a.name.as_str(), a.id.as_str()).cmp(&(b.name.as_str(), b.id.as_str())));
    orgs
}

/// Whether any service of `org` is transitional.
pub fn org_transitional(inv: &Inventory, org: &str) -> bool {
    let scope = Scope::CloudOrg(org.to_owned());
    inv.store
        .iter()
        .any(|t| scope.contains(t) && rows::transitional(t))
}

/// Boosts each org's `CloudServices` kind (2 s rising to 5 s) while one of its services is
/// transitional, and ends the boost when none is. `boosted` holds the orgs this module boosts.
/// A boost someone else ended (a job finishing, WB-010) is started again while needed.
pub fn sync_boosts(inv: &mut Inventory, boosted: &mut BTreeSet<String>, now: AppTime) {
    let boost_max = inv.scheduler.cadence().boost_max;
    let orgs: Vec<String> = inv.orgs.iter().map(|o| o.id.clone()).collect();
    for org in &orgs {
        let kind = RefreshKind::CloudServices { org: org.clone() };
        let lane = Lane {
            kind: kind.clone(),
            engine: None,
        };
        if org_transitional(inv, org) {
            let fast = inv
                .scheduler
                .interval(&lane, now)
                .is_some_and(|i| i <= boost_max);
            if !fast {
                inv.scheduler.boost(kind, f64::INFINITY);
            }
            boosted.insert(org.clone());
        } else if boosted.remove(org) {
            inv.scheduler.boost(kind, now);
        }
    }
    // Orgs that went away take their boost with them (the kind is unwatched).
    boosted.retain(|o| orgs.contains(o));
}
