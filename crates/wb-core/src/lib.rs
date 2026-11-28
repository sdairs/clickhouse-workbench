//! `wb-core`: the domain model and its stores (design/01-architecture.md, "Crates").
//!
//! Owns the domain model, `InventoryStore`, the refresh scheduler, `JobRunner`, `ActivityStore`,
//! persistence, secrets, environment tags and the safety policy. No UI.

pub mod activity;
pub mod agents;
pub mod budget;
pub mod command_log;
pub mod compare_pairs;
pub mod consumers;
pub mod driver;
pub mod env_tags;
pub mod facts_cache;
pub mod history;
pub mod inventory;
pub mod jobs;
pub mod live;
pub mod map;
pub mod model;
pub mod persist;
pub mod projects;
pub mod refresh;
pub mod remotes;
pub mod safety;
pub mod scheduler;
pub mod secrets;
pub mod target_id;

pub use driver::{Completion, Driver, InlineDriver, Request, TokioDriver, Wake};
pub use env_tags::{EnvTags, Suggestion, suggest};
pub use facts_cache::{FactKind, FactsCache};
pub use inventory::InventoryStore;
pub use jobs::{Job, JobEvent, JobId, JobRunner, JobSpec, JobState};
pub use model::{
    AppTime, Changes, Endpoint, Engine, EnvTag, Location, Protocol, Scope, ScopeHealth, Source,
    Status, Target, TargetFacts, Update,
};
pub use refresh::Inventory;
pub use safety::{ActionKind, Confirmation, SafetyPolicy};
pub use scheduler::{Cadence, Lane, RefreshKind, Scheduler, Visibility};
pub use target_id::TargetId;
