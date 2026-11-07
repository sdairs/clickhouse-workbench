//! The Connections scenes (WB-037), project `/fixture/acme`. Scenes can't await, so Live and Last
//! N hours are primed from `fixtures/connections/` (the Cloud side reads the scenario's chctl
//! fixtures inline in the first frame):
//!
//! - `connections-local`: m0-demo's `default` with an agent, a Python service (pinned as
//!   `orders-api`, selected), Grafana and the app's own hidden query.
//! - `connections-cloud`: `prod-eu` on the Service page over the Query API, OAuth (kill disabled),
//!   its two busiest clients, ClickPipes and Query API endpoints.
//! - `connections-live-selected`: the agent's query selected, whole in the inspector.
//! - `connections-no-query-log`, `connections-kill-confirm`, `connections-kill-prod` (`default`
//!   tagged prod, the name partly typed), `connections-idle` (`staging-eu`), `connections-error`,
//!   `connections-loading`, `connections-empty`.

use std::path::PathBuf;

use rune::TextEdit;
use wb_core::consumers::ConsumerPin;
use wb_core::{EnvTag, TargetId};
use wb_query::transport::{Caps, Route};

use super::rows::{HistoryRow, LiveRow, classify_live, group};
use super::{ErrorView, History, View, Window, kill, open};
use crate::state::AppState;

pub const PROJECT: &str = "/fixture/acme";
/// `orders-api`'s group: `svc_orders` over clickhouse-connect from 10.0.8.3.
pub const ORDERS_USER: &str = "svc_orders";

/// `workbench/fixtures/connections/`.
pub fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/connections")
}

fn read<T: serde::de::DeserializeOwned>(name: &str) -> Vec<T> {
    std::fs::read_to_string(fixtures_dir().join(name))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn live_rows(cloud: bool) -> Vec<LiveRow> {
    read(if cloud {
        "processes-cloud.json"
    } else {
        "processes-local.json"
    })
}

pub fn history_rows(cloud: bool) -> Vec<HistoryRow> {
    read(if cloud {
        "query-log-cloud.json"
    } else {
        "query-log-local.json"
    })
}

fn prime(s: &mut AppState, scenario: &str) {
    if let Err(e) = crate::services::prime(s, scenario, PROJECT) {
        s.services.error = Some(format!("{scenario}: {e}"));
    }
    // The consumers file is the scene's own (a memory store headless): nothing to load over it.
    s.connections.consumers_loaded = true;
}

fn find(s: &AppState, name: &str) -> Option<TargetId> {
    s.inventory
        .store
        .iter()
        .find(|t| t.display_name == name && t.kind == wb_core::Engine::ClickHouse)
        .map(|t| t.id.clone())
}

/// m0-demo's local `default`.
pub fn local(s: &AppState) -> Option<TargetId> {
    find(s, "default")
}

/// A view that has just read both halves.
pub fn primed_view(cloud: bool) -> View {
    let route = if cloud {
        (Route::QueryApi, Caps::QUERY_API)
    } else {
        (Route::Http, Caps::HTTP)
    };
    View {
        route: Some(route),
        live: Some(Ok(classify_live(live_rows(cloud)))),
        live_issued: Some(0.0),
        history: Some(Ok(History::Groups {
            groups: group(&history_rows(cloud)),
            capped: false,
        })),
        history_window: Some(Window::H24),
        ..View::default()
    }
}

fn pin_orders(s: &mut AppState, t: &TargetId) {
    let v = primed_view(matches!(t, TargetId::CloudService { .. }));
    if let Some(Ok(History::Groups { groups, .. })) = &v.history
        && let Some(g) = groups.iter().find(|g| g.user == ORDERS_USER)
    {
        s.connections.consumers.add(ConsumerPin::for_group(
            t.clone(),
            "orders-api",
            &g.client_group(),
        ));
    }
}

/// The local tab, primed; returns the target.
pub fn local_tab(s: &mut AppState) -> Option<TargetId> {
    prime(s, "m0-demo.toml");
    let t = local(s)?;
    s.connections.views.insert(t.clone(), primed_view(false));
    open(s, t.clone());
    Some(t)
}

pub fn local_scene(s: &mut AppState) {
    let Some(t) = local_tab(s) else {
        return;
    };
    pin_orders(s, &t);
    let key = primed_view(false)
        .history
        .and_then(Result::ok)
        .and_then(|h| match h {
            History::Groups { groups, .. } => groups
                .iter()
                .find(|g| g.user == ORDERS_USER)
                .map(|g| g.key.clone()),
            History::NoQueryLog => None,
        });
    if let Some(k) = key {
        super::select_group(s, Some(k.clone()));
        s.connections.history_table.select(k);
    }
}

/// The agent's long query selected: the inspector shows all of it, its id and what it read.
pub fn live_selected(s: &mut AppState) {
    let Some(_) = local_tab(s) else {
        return;
    };
    if let Some(q) = live_rows(false).first().map(|r| r.query_id.clone()) {
        super::select_live(s, &q);
        s.connections.live_table.select(q);
    }
}

pub fn cloud_scene(s: &mut AppState) {
    prime(s, "connections-cloud.toml");
    let Some(t) = find(s, "prod-eu") else {
        return;
    };
    let mut v = primed_view(true);
    // The two busiest clients, so the Cloud section's ClickPipes and Query API endpoints lines
    // fit on the page at 1280 x 800 too.
    if let Some(Ok(History::Groups { groups, .. })) = &mut v.history {
        groups.sort_by_key(|g| std::cmp::Reverse(g.queries));
        groups.truncate(2);
    }
    s.connections.views.insert(t.clone(), v);
    pin_orders(s, &t);
    let tab = crate::features::cloud_services::page::open(s, &t);
    if let Some(p) = s.cloud_services.pages.get_mut(&tab) {
        p.tab = super::KIND;
    }
}

pub fn no_query_log(s: &mut AppState) {
    let Some(t) = local_tab(s) else {
        return;
    };
    if let Some(v) = s.connections.views.get_mut(&t) {
        v.history = Some(Ok(History::NoQueryLog));
    }
}

/// The kill confirm for the agent's long query.
fn ask_kill(s: &mut AppState, t: &TargetId) {
    if let Some(q) = live_rows(false).first().map(|r| r.query_id.clone()) {
        kill::ask(s, t, &q);
    }
}

pub fn kill_confirm(s: &mut AppState) {
    if let Some(t) = local_tab(s) {
        ask_kill(s, &t);
    }
}

pub fn kill_prod(s: &mut AppState) {
    let Some(t) = local_tab(s) else {
        return;
    };
    let store = s.store.store().clone();
    s.env_tags.use_store(Some(store));
    crate::features::env_tags::set(s, &t, Some(EnvTag::Prod));
    ask_kill(s, &t);
    let mut e = TextEdit::new("defa");
    e.set_caret(4);
    e.focused = true;
    s.env_tags.confirm.typed = e;
}

pub fn idle(s: &mut AppState) {
    prime(s, "connections-cloud.toml");
    if let Some(t) = find(s, "staging-eu") {
        let tab = crate::features::cloud_services::page::open(s, &t);
        if let Some(p) = s.cloud_services.pages.get_mut(&tab) {
            p.tab = super::KIND;
        }
    }
}

pub fn error(s: &mut AppState) {
    let Some(t) = local_tab(s) else {
        return;
    };
    if let Some(v) = s.connections.views.get_mut(&t) {
        v.live = Some(Err(ErrorView {
            message: "Code 497 ACCESS_DENIED: default: Not enough privileges.".into(),
            details: Some(
                "default: Not enough privileges. To execute this query, it's necessary to have \
                 the grant SHOW PROCESSLIST ON *.*"
                    .into(),
            ),
        }));
        v.history = Some(Err(ErrorView {
            message: "Code 497 ACCESS_DENIED: default: Not enough privileges.".into(),
            details: Some(
                "Code: 497. DB::Exception: default: Not enough privileges. To execute this query, \
                 it's necessary to have the grant SELECT(user, client_name, http_user_agent) ON \
                 system.query_log. (ACCESS_DENIED)"
                    .into(),
            ),
        }));
        v.details_open = true;
        v.live_details_open = true;
    }
}

pub fn loading(s: &mut AppState) {
    let Some(t) = local_tab(s) else {
        return;
    };
    if let Some(v) = s.connections.views.get_mut(&t) {
        *v = View {
            live_issued: Some(0.0),
            live_busy: true,
            history_window: Some(Window::H24),
            history_busy: true,
            ..View::default()
        };
    }
}

pub fn empty(s: &mut AppState) {
    let Some(t) = local_tab(s) else {
        return;
    };
    if let Some(v) = s.connections.views.get_mut(&t) {
        v.live = Some(Ok(classify_live(
            live_rows(false)
                .into_iter()
                .filter(|r| r.log_comment.starts_with("chwb:"))
                .collect(),
        )));
        v.history = Some(Ok(History::Groups {
            groups: Vec::new(),
            capped: false,
        }));
    }
}
