//! Feature modules, one folder per feature under `features/`, and the registry the shell reads
//! (the `Feature` type is in `feature.rs`, WB-003).
//!
//! Registration point (design/06-swarm-playbook.md): to add a feature, append one
//! `pub mod <feature>;` line to the list below and one `&<feature>::FEATURE,` line to
//! `FEATURES`, each kept sorted by name. Its `Feature` literal ends with `..Feature::NONE`.
//! The shell asks features in this order (dock items, `on_key`, the first `Some` inspector);
//! sidebar sections sort by their own `SidebarSpec::order`.
//! `FEATURES` lists the feature modules sorted, then the app-level `crate::` features (`persist`, then `services`)
//! last: `services` polls last, after every feature has read this frame's state (it syncs visibility and ticks).

use crate::feature::Feature;

pub mod activity;
pub mod agents;
pub mod bridge;
pub mod chart;
pub mod cloud_auth;
pub mod cloud_create;
pub mod cloud_lifecycle;
pub mod cloud_postgres;
pub mod cloud_services;
pub mod commandlog;
pub mod compare;
pub mod completion;
pub mod connections;
pub mod demo;
pub mod env_tags;
pub mod explain;
pub mod export;
pub mod fleet;
pub mod history;
pub mod jobs;
pub mod lineage;
pub mod live;
pub mod local_lifecycle;
pub mod local_postgres;
pub mod local_servers;
pub mod map;
pub mod migration;
pub mod nochctl;
pub mod palette;
pub mod prodsafety;
pub mod project_home;
pub mod projects;
pub mod query;
pub mod remotes;
pub mod results;
pub mod schema;
pub mod sidebar_v2;
pub mod table;
pub mod terminal;
pub mod versions;

#[rustfmt::skip]
pub static FEATURES: &[&Feature] = &[
    &activity::FEATURE,
    &agents::FEATURE,
    &bridge::FEATURE,
    &chart::FEATURE,
    &cloud_auth::FEATURE,
    &cloud_create::FEATURE,
    &cloud_lifecycle::FEATURE,
    &cloud_postgres::FEATURE,
    &cloud_services::FEATURE,
    &commandlog::FEATURE,
    &compare::FEATURE,
    &completion::FEATURE,
    &connections::FEATURE,
    &demo::FEATURE,
    &env_tags::FEATURE,
    &explain::FEATURE,
    &export::FEATURE,
    &fleet::FEATURE,
    &history::FEATURE,
    &jobs::FEATURE,
    &lineage::FEATURE,
    &lineage::metrics::FEATURE,
    &live::FEATURE,
    &local_lifecycle::FEATURE,
    &local_postgres::FEATURE,
    &local_servers::FEATURE,
    &map::FEATURE,
    &migration::FEATURE,
    &nochctl::FEATURE,
    &palette::FEATURE,
    &prodsafety::FEATURE,
    &project_home::FEATURE,
    &projects::FEATURE,
    &query::FEATURE,
    &remotes::FEATURE,
    &results::FEATURE,
    &schema::FEATURE,
    &sidebar_v2::FEATURE,
    &sidebar_v2::account::FEATURE,
    &table::FEATURE,
    &terminal::FEATURE,
    &versions::FEATURE,
    &crate::persist::FEATURE,
    &crate::platform::mac::FEATURE,
    &crate::services::FEATURE,
];
