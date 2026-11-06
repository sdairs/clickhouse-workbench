//! `wb-query`: the data plane (design/01-architecture.md, "Crates" and "Query transport").
//!
//! Owns `QueryTransport`, connection resolution, the streaming decoder, the statement splitter,
//! progress, cancel, the completion index and history. No UI.
