//! Feature modules, one folder per feature under `features/` (WB-003 defines the `Feature` type).
//!
//! Registration point (design/06-swarm-playbook.md): append one `pub mod <feature>;` line, sorted,
//! and one entry to the `FEATURES` registry once it exists. Struct literals end with
//! `..Feature::NONE`.
