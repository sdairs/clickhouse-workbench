//! Scenes over the `local-pg-*` scenarios, with `/fixture/acme` open and active (fake folders).
//! Everything lands before the first frame, so `--tree` is the same on every run.
//!
//! - `local-pg-mixed`: ClickHouse `default` (running) and `test` (stopped), then Postgres `default`
//!   on 18 (running, :5433) and on 17 (stopped); the running one selected.
//! - `local-pg-docker-down`: the same rows after the next Postgres list exits 1 with
//!   `docker_unavailable`: Postgres rows Unknown ("Docker?") under ClickHouse rows still Running,
//!   then "Docker isn't running", selected, chctl's message in the inspector.
//! - `local-pg-start-dialog`: the Start dialog on a project with no Postgres, `app` typed with one
//!   extra env row.
//! - `local-pg-password-once`: `app` started fresh; the password dialog with the password masked
//!   (WB-048's sentinel, so the tree guard proves the masking).

use std::sync::Arc;

use wb_core::TargetId;
use wb_core::secrets::{MemoryStore, Secret};

use super::password::Reveal;
use super::{rows, start};
use crate::features::local_servers::scenes::{PROJECT, on};
use crate::state::AppState;
use crate::widgets::secret_reveal::SecretReveal;

/// WB-048's sentinel (scenes that show a password use it).
pub const SENTINEL: &str = "wb-sentinel-secret";

/// `<name>-pg<major>` in `/fixture/acme`.
pub fn pg(key: &str) -> TargetId {
    TargetId::LocalPostgres {
        project: PROJECT.into(),
        key: key.to_owned(),
    }
}

pub fn mixed(s: &mut AppState) {
    on(s, "local-pg-mixed");
    super::select(s, pg("default-pg18").key());
}

/// The first Postgres list landed at 0 s; the next (at 5 s) finds Docker down.
pub fn docker_down(s: &mut AppState) {
    on(s, "local-pg-docker-down");
    crate::services::tick_now(s, 5.0);
    super::select(s, rows::docker_id(std::path::Path::new(PROJECT)));
    s.shell.inspector.set_open(true);
}

pub fn start_dialog(s: &mut AppState) {
    on(s, "local-pg-start-fresh");
    start::open(s, PROJECT.into());
    if let Some(d) = s.local_postgres.start.as_mut() {
        d.name = rune::TextEdit::new("app");
        d.env = vec![rune::TextEdit::new("TZ=UTC")];
    }
}

pub fn password_once(s: &mut AppState) {
    on(s, "local-pg-start-fresh");
    let store = Arc::new(MemoryStore::new());
    s.local_postgres.secrets = Some(store.clone());
    s.local_postgres.reveal = Some(Reveal {
        secret: SecretReveal::new(
            pg("app-pg18"),
            "app",
            "postgres",
            Secret::from(SENTINEL),
            store,
        ),
        database: "postgres".to_owned(),
        port: Some(5434),
    });
}
