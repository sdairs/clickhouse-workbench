//! Scenes over the `env-tags-basic` scenario (`/fixture/acme`: local `default`, `dev` and Postgres
//! `default`; Cloud `prod-eu`, `orders-prod`, `staging-eu`, `product-analytics`).
//!
//! `env-tags-basic` (nothing tagged), `env-tags-badges` (all four hues, a custom tag and a
//! suggestion), `env-tags-menu`, `env-tags-confirm-typed`, `env-tags-remove-prod`,
//! `env-tags-empty`, `env-tags-error`.

use wb_core::{Confirmation, Engine, EnvTag, TargetId};

use crate::feature::Selection;
use crate::state::AppState;

use super::confirm::{self, ConfirmRequest};
use super::page;

pub const SCENARIO: &str = "env-tags-basic.toml";
pub const PROJECT: &str = "/fixture/acme";

/// The target named `name` (of `kind`), from the primed inventory.
pub fn find(s: &AppState, name: &str, kind: Engine) -> Option<TargetId> {
    s.inventory
        .store
        .iter()
        .find(|t| t.display_name == name && t.kind == kind)
        .map(|t| t.id.clone())
}

fn tag(s: &mut AppState, name: &str, kind: Engine, t: EnvTag) {
    if let Some(id) = find(s, name, kind) {
        s.env_tags.tags.set(&id, t);
    }
}

/// The scenario primed, the Environments tab open, nothing tagged. Tags persist under `WB_HOME`
/// when it is set (the scripted walkthrough), else stay in memory.
pub fn basic(s: &mut AppState) {
    if let Err(e) = crate::services::prime(s, SCENARIO, PROJECT) {
        s.services.error = Some(e.to_string());
    }
    super::open_page(s);
}

/// Every hue: dev, test, staging, prod and a custom label; `orders-prod` shows "prod?".
pub fn badges(s: &mut AppState) {
    basic(s);
    // Scene tags stay in memory, whatever `WB_HOME` says.
    s.env_tags.use_store(None);
    tag(s, "default", Engine::ClickHouse, EnvTag::Dev);
    tag(s, "dev", Engine::ClickHouse, EnvTag::Test);
    tag(
        s,
        "default",
        Engine::Postgres,
        EnvTag::Custom("perf".into()),
    );
    tag(s, "staging-eu", Engine::ClickHouse, EnvTag::Staging);
    tag(s, "prod-eu", Engine::ClickHouse, EnvTag::Prod);
    let tags = s.env_tags.tags.clone();
    s.inventory.store.set_env_tags(&tags);
    if let Some(id) = find(s, "prod-eu", Engine::ClickHouse) {
        s.shell.selection = Selection::Item {
            feature: "env_tags",
            id: id.key(),
        };
    }
}

/// [`badges`] with "Set environment…" open on `orders-prod`.
pub fn menu(s: &mut AppState) {
    badges(s);
    s.shell.selection = Selection::None;
    if let Some(id) = find(s, "orders-prod", Engine::ClickHouse) {
        let anchor = format!("{}/set-env", page::row_key(&id));
        super::menu::open(s, id, anchor);
    }
}

/// [`badges`] with a typed-name confirmation open for stopping `prod-eu`.
pub fn confirm_typed(s: &mut AppState) {
    badges(s);
    let Some(id) = find(s, "prod-eu", Engine::ClickHouse) else {
        return;
    };
    let level = s.env_tags.policy().confirmation_for(
        wb_core::ActionKind::Stop,
        match s.inventory.store.get(&id) {
            Some(t) => t,
            None => return,
        },
    );
    let (org, svc) = match &id {
        TargetId::CloudService { org, id } => (org.clone(), id.clone()),
        _ => return,
    };
    confirm::request(
        s,
        ConfirmRequest {
            title: "Stop prod-eu?".to_owned(),
            body: vec!["Queries and inserts to prod-eu fail until it is started again.".to_owned()],
            commands: vec![format!(
                "clickhousectl cloud service stop {svc} --org-id {org} --json"
            )],
            confirm_label: "Stop".to_owned(),
            ..ConfirmRequest::new(level, "prod-eu", |_, _| {})
        },
    );
    debug_assert_eq!(level, Confirmation::TypedName);
    // Part of the name typed: the field reads as in progress and Stop stays disabled.
    s.env_tags.confirm.typed = rune::TextEdit::new("prod-");
}

/// [`badges`] after choosing dev for the prod-tagged `prod-eu`: "Remove prod protections".
pub fn remove_prod(s: &mut AppState) {
    badges(s);
    if let Some(id) = find(s, "prod-eu", Engine::ClickHouse) {
        super::set(s, &id, Some(EnvTag::Dev));
    }
}

/// The tab with nothing found.
pub fn empty(s: &mut AppState) {
    s.env_tags.use_store(None);
    super::open_page(s);
}

/// The tab when `env-tags.toml` doesn't parse: the error, and nothing is saved.
pub fn error(s: &mut AppState) {
    basic(s);
    s.env_tags.use_store(None);
    let err = wb_core::EnvTags::from_toml("version = 1\n[tags\n")
        .err()
        .map(|e| wb_core::env_tags::LoadError::Parse(e).to_string());
    s.env_tags.error = err;
}
