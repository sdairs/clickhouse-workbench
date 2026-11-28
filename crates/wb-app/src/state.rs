//! The app's whole state.
//!
//! Registration point (design/06-swarm-playbook.md): each feature appends one field line to
//! `AppState`, sorted, holding its own state struct by full path
//! (`pub <feature>: crate::features::<feature>::State,`), and makes that struct `Default` (or
//! adds its line to a hand-written `Default` here).

#[derive(Default)]
pub struct AppState {
    pub activity: crate::features::activity::State,
    pub agents: crate::features::agents::State,
    pub bridge: crate::features::bridge::State,
    pub chart: crate::features::chart::State,
    pub cloud_auth: crate::features::cloud_auth::CloudAuthState,
    pub cloud_create: crate::features::cloud_create::State,
    pub cloud_lifecycle: crate::features::cloud_lifecycle::State,
    pub cloud_postgres: crate::features::cloud_postgres::State,
    pub cloud_services: crate::features::cloud_services::State,
    pub commandlog: crate::features::commandlog::State,
    pub compare: crate::features::compare::State,
    pub completion: crate::features::completion::CompletionState,
    pub connections: crate::features::connections::State,
    pub demo: crate::features::demo::State,
    pub env_tags: crate::features::env_tags::State,
    pub explain: crate::features::explain::ExplainState,
    pub export: crate::features::export::State,
    pub fleet: crate::features::fleet::State,
    pub history: crate::features::history::HistoryState,
    pub inventory: wb_core::Inventory,
    pub jobs: crate::features::jobs::State,
    pub lineage: crate::features::lineage::State,
    pub lineage_metrics: crate::features::lineage::metrics::State,
    pub live: crate::features::live::State,
    pub local_lifecycle: crate::features::local_lifecycle::State,
    pub local_postgres: crate::features::local_postgres::State,
    pub local_servers: crate::features::local_servers::State,
    pub map: crate::features::map::State,
    pub migration: crate::features::migration::State,
    pub nochctl: crate::features::nochctl::State,
    pub palette: crate::features::palette::PaletteState,
    pub prodsafety: crate::features::prodsafety::State,
    pub project_home: crate::features::project_home::State,
    pub projects: crate::features::projects::State,
    pub query: crate::features::query::QueryFeatureState,
    pub remotes: crate::features::remotes::State,
    pub schema: crate::features::schema::SchemaState,
    pub services: crate::services::Services,
    pub shell: crate::shell::ShellState,
    pub store: crate::persist::Persist,
    pub table: crate::features::table::TablePages,
    pub terminal: crate::features::terminal::State,
    pub toasts: crate::features::jobs::Toasts,
    pub versions: crate::features::versions::State,
}
