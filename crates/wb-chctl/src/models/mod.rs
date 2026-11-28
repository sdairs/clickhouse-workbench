//! Typed models for the chctl JSON the app reads (design/03-chctl-contract.md).
//!
//! Registration point (design/06-swarm-playbook.md): one `pub mod <command>;` line per model
//! module, sorted, appended by the issue that adds it. Each model has a fixture under
//! `workbench/fixtures/chctl/` and a decode test.

pub mod activity;
pub mod cloud_auth;
pub mod cloud_orgs;
pub mod cloud_postgres;
pub mod cloud_service_create;
pub mod cloud_service_ops;
pub mod cloud_service_settings;
pub mod cloud_services;
pub mod cloud_use;
pub mod local_init;
pub mod local_postgres;
pub mod local_server_ops;
pub mod local_servers;
pub mod local_versions;
pub mod query_endpoints;
pub mod saved_query;
pub mod skills;
pub mod update;
