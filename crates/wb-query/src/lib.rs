//! `wb-query`: the data plane (design/01-architecture.md, "Crates" and "Query transport").
//!
//! Owns `QueryTransport`, connection resolution, the streaming decoder, the statement splitter,
//! progress, cancel, the completion index and history. No UI.
//!
//! WB-024-a (this layer) is pure: types, decoder, exception parser, lexer and splitter,
//! progress, the transport types and, behind feature `fake`, `ScriptedTransport`. WB-024-c adds
//! [`chctl::ChctlQueryApi`], `QueryError::Chctl` and `ResolveError`. WB-024-b adds
//! [`http::HttpDirect`], [`conn::ConnectionResolver`], [`session::Session`] and, behind feature
//! `fake`, `FakeClickHouse`.

pub mod cancel;
pub mod catalog;
pub mod chctl;
pub mod complete;
pub mod conn;
pub mod decode;
pub mod error;
pub mod explain;
pub mod export;
#[cfg(feature = "fake")]
pub mod fake;
pub mod http;
pub mod lex;
pub mod metadata_policy;
pub mod progress;
pub mod query_log;
pub mod result;
#[cfg(feature = "fake")]
pub mod scripted;
pub mod session;
pub mod split;
pub mod sql_class;
pub mod transport;
pub mod types;

pub use metadata_policy::{MetadataBudget, MetadataPolicy};
