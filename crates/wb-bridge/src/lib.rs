//! `wb-bridge`: the agent context bridge (design/01-architecture.md, "Context bridge").
//!
//! Owns the MCP server over a unix socket, the context snapshot and action requests back to the
//! app. Depends only on `wb-core`; the app supplies schema, lineage and results. No UI.
