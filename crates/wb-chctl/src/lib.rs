//! `wb-chctl`: the clickhousectl boundary (design/01-architecture.md, "Crates").
//!
//! Owns locating the binary, the version gate, spawning, `--json` parsing, the error envelope,
//! exit codes, cancellation, the command log record and `FakeChctl`. No UI.

pub mod models;
