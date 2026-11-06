//! Scenes over the `local-servers-*` scenarios, with `/fixture/acme` open and active (fake
//! folders). The inventory lands at time 0 (`services::prime`).
//!
//! `local-servers-mixed` (`default` running, `test` stopped, `default` selected),
//! `local-servers-empty`, `local-servers-error` (one good list, then `io_error`: rows dimmed, the
//! footer selected), `local-servers-global` ("all projects" open), `local-servers-loading` (the
//! first lists still in flight, "all projects" open) and `local-servers-menu` (the Target menu on the stopped `test`).

use rune::PointerPress;
use wb_core::TargetId;

use crate::state::AppState;

use super::{MenuOpen, sections};

pub const PROJECT: &str = "/fixture/acme";
#[cfg_attr(not(test), allow(dead_code))]
pub const BILLING: &str = "/fixture/billing";

/// `name` in `/fixture/acme`.
pub fn server(name: &str) -> TargetId {
    TargetId::LocalClickHouse {
        project: PROJECT.into(),
        name: name.to_owned(),
    }
}

/// Primes `scenario` (a name under `fixtures/scenarios/`) with `/fixture/acme` open.
pub fn on(s: &mut AppState, scenario: &str) {
    if let Err(e) = crate::services::prime(s, &format!("{scenario}.toml"), PROJECT) {
        s.services.error = Some(e.to_string());
    }
}

fn select(s: &mut AppState, id: String) {
    sections::select(s, id);
}

pub fn mixed(s: &mut AppState) {
    on(s, "local-servers-mixed");
    select(s, server("default").key());
}

pub fn empty(s: &mut AppState) {
    on(s, "local-servers-empty");
}

/// One good list, then the next refresh (at 5 s) fails: rows stay, dimmed, under the footer.
pub fn error(s: &mut AppState) {
    on(s, "local-servers-error");
    crate::services::tick_now(s, 5.0);
    if let Some(p) = s.projects.active().map(|p| p.id.0.clone()) {
        select(s, sections::stale_id(&p));
    }
}

/// "All projects" open: billing's and scratch's servers under it, acme's `default` only above.
pub fn global(s: &mut AppState) {
    on(s, "local-servers-global");
    super::set_global_open(s, true);
    crate::services::tick_now(s, 0.0);
}

/// The first lists are in flight (taken from the scheduler and never answered): `?` rows.
pub fn loading(s: &mut AppState) {
    let sc = wb_chctl::fake::Scenario::load(
        &wb_chctl::fake::scenarios_dir().join("local-servers-mixed.toml"),
    );
    match sc {
        Ok(sc) => {
            let fake = wb_chctl::FakeChctl::new(sc, crate::services::sink(s));
            crate::services::start_inline(s, std::sync::Arc::new(fake));
        }
        Err(e) => s.services.error = Some(e.to_string()),
    }
    crate::features::projects::fixture(s, PROJECT);
    super::set_global_open(s, true);
    hold_in_flight(s);
}

/// Marks every due lane in flight without running it, so nothing lands.
pub fn hold_in_flight(s: &mut AppState) {
    s.inventory.scheduler.due_lanes(0.0);
}

/// The Target menu opened on the stopped `test` (as a right-click on its row does): "Copy HTTP
/// URL" is disabled with its reason.
pub fn menu(s: &mut AppState) {
    on(s, "local-servers-mixed");
    select(s, server("test").key());
    s.local_servers.menu = Some(MenuOpen {
        target: server("test"),
        at: Some(PointerPress { x: 120.0, y: 150.0 }),
    });
}
