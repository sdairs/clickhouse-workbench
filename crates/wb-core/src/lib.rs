//! `wb-core`: the domain model and its stores (design/01-architecture.md, "Crates").
//!
//! Owns the domain model, `InventoryStore`, the refresh scheduler, `JobRunner`, `ActivityStore`,
//! persistence, secrets, environment tags and the safety policy. No UI.

pub mod driver;
pub mod inventory;
pub mod map;
pub mod model;
pub mod persist;
pub mod refresh;
pub mod scheduler;
pub mod target_id;

pub use driver::{Completion, Driver, InlineDriver, Request, TokioDriver, Wake};
pub use inventory::InventoryStore;
pub use model::{
    AppTime, Changes, Endpoint, Engine, EnvTag, Location, Protocol, Scope, ScopeHealth, Source,
    Status, Target, TargetFacts, Update,
};
pub use refresh::Inventory;
pub use scheduler::{Cadence, Lane, RefreshKind, Scheduler, Visibility};
pub use target_id::TargetId;
