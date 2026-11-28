//! `wb-chctl`: the clickhousectl boundary (design/01-architecture.md, "Crates").
//!
//! Owns locating the binary, the version gate, spawning, `--json` parsing, the error envelope,
//! exit codes, cancellation, the command log record and `FakeChctl`. No UI.
//!
//! Everything else talks to clickhousectl through the [`Chctl`] trait, so `FakeChctl` (WB-005) is
//! a drop-in for [`ChctlRunner`].

pub mod envelope;
pub mod error;
pub mod fake;
pub mod invocation;
pub mod locate;
pub mod models;
pub mod notice;
pub mod record;
pub mod redact;
pub mod runner;
pub mod secret;
pub mod stream;

pub use envelope::{ErrorEnvelope, Guidance};
pub use error::ChctlError;
pub use fake::FakeChctl;
pub use invocation::{BudgetTicket, Invocation, PROJECT_DIR_ENV};
pub use locate::{LocateError, Located, MIN_VERSION, locate};
pub use record::{CommandRecord, CommandSink, CommandTracker, Outcome, VecSink};
pub use runner::{ChctlRunner, RunnerConfig};
pub use secret::Secret;
pub use stream::{LineStream, StreamEvent};

/// A finished exit-0 invocation.
#[derive(Clone, Debug)]
pub struct Output {
    pub stdout: String,
    pub record: CommandRecord,
}

/// Runs clickhousectl. Implemented by [`ChctlRunner`] and WB-005's `FakeChctl`.
#[async_trait::async_trait]
pub trait Chctl: Send + Sync {
    /// Runs to completion. Dropping the future kills the child and records `Cancelled`.
    async fn run(&self, inv: Invocation) -> Result<Output, ChctlError>;
    /// Yields stdout lines as they arrive; the last event carries the exit mapping.
    async fn stream_lines(&self, inv: Invocation) -> Result<LineStream, ChctlError>;
    /// The version found by the version gate.
    fn version(&self) -> &semver::Version;
}

/// Runs `inv` and decodes stdout as `T`. Pass an invocation built with [`Invocation::json`].
pub async fn json<T: serde::de::DeserializeOwned>(
    c: &dyn Chctl,
    inv: Invocation,
) -> Result<T, ChctlError> {
    let out = c.run(inv).await?;
    decode(&out.stdout)
}

/// Decodes chctl JSON stdout, mapping failure to [`ChctlError::Decode`].
pub fn decode<T: serde::de::DeserializeOwned>(stdout: &str) -> Result<T, ChctlError> {
    serde_json::from_str(stdout).map_err(|err| ChctlError::decode(stdout, err))
}
