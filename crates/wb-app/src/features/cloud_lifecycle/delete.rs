//! Delete…: WB-022's confirmation, always with the name typed, saying what is lost and every
//! command the job runs (the stop first when the service is `running`, `idle` or `starting`);
//! then the Delete job ([`super::jobs::job_for`]). It never uses `--force`. On success the
//! service leaves the inventory and its keychain entry is deleted; its env tag is kept (WB-022
//! keeps tags of targets that may come back).

use wb_core::{Confirmation, Location, Target};

use super::jobs::{self, Lifecycle};
use super::{ask, display, ids, launch, service_of, state_of};
use crate::state::AppState;

/// What the dialog says is lost.
pub fn lost(t: &Target, id: &str) -> String {
    let at = match &t.location {
        Location::Cloud { provider, region } => format!("{provider}/{region}"),
        _ => "ClickHouse Cloud".to_owned(),
    };
    format!(
        "Deletes {} ({id}) in {at} and all its data. Its endpoints stop working. clickhousectl \
         also removes Query API keys it stored for it.",
        t.display_name
    )
}

/// The commands a delete of `t` runs, in order.
pub fn commands(t: &Target) -> Vec<String> {
    let Some((org, id)) = ids(&t.id) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if jobs::delete_stops_first(state_of(t)) {
        out.push(display(&jobs::args("stop", org, id, &[])));
    }
    out.push(display(&jobs::args("delete", org, id, &[])));
    out
}

/// Asks (typed), then deletes `t`.
pub fn request(s: &mut AppState, t: &Target) {
    let Some((_, id)) = ids(&t.id) else {
        return;
    };
    let mut body = vec![lost(t, id)];
    if jobs::delete_stops_first(state_of(t)) {
        body.push("It is running: the job stops it first, then deletes it.".to_owned());
    }
    let title = format!("Delete {}?", t.display_name);
    let t2 = t.clone();
    ask(
        s,
        Lifecycle::Delete,
        t,
        Confirmation::TypedName,
        (title, body, commands(t), "Delete service"),
        move |s| {
            // The plan reads the state now, when the job is built.
            let t = s.inventory.store.get(&t2.id).cloned().unwrap_or(t2);
            let svc = service_of(&t);
            launch(s, Lifecycle::Delete, &t, &svc, Vec::new());
        },
    );
}
