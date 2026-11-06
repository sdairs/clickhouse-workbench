//! `wb-lineage`: lineage graphs (design/01-architecture.md, "Crates").
//!
//! Owns graph extraction from `system.*` rows and Cloud ClickPipes, its own small ClickHouse SQL
//! tokenizer, the layered layout and throughput overlay data. Pure: no IO, no UI.
