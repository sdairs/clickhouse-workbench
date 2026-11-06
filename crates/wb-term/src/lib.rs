//! `wb-term`: the embedded terminal core (design/01-architecture.md, "Crates").
//!
//! Owns the PTY, the VT backend trait and its implementations, scrollback, the selection model and
//! grid snapshots. No UI.
