//! `wb-query`: the data plane (design/01-architecture.md, "Crates" and "Query transport").
//!
//! Owns `QueryTransport`, connection resolution, the streaming decoder, the statement splitter,
//! progress, cancel, the completion index and history. No UI.
//!
//! WB-024-a (this layer) is pure: types, decoder, exception parser, lexer and splitter,
//! progress, the transport types and, behind feature `fake`, `ScriptedTransport`. WB-024-c adds
//! [`chctl::ChctlQueryApi`], `QueryError::Chctl` and `ResolveError`.

pub mod chctl;
pub mod decode;
pub mod error;
pub mod lex;
pub mod progress;
pub mod result;
#[cfg(feature = "fake")]
pub mod scripted;
pub mod split;
pub mod transport;
pub mod types;
