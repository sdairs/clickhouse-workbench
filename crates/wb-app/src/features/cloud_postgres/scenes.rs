//! Scenes over the `cloud-pg-*` scenarios (project `/fixture/acme`, org "Acme Example", signed
//! in with an API key unless named otherwise). The inventory, Postgres lists included, lands at
//! time 0; a page's first `get` lands in the first frame's `poll`.

use std::sync::{Arc, mpsc};

use rune::TextEdit;
use wb_core::secrets::{MemoryStore, Secret};
use wb_core::{RefreshKind, TargetId};

use super::create::{Access, Dialog, PgCreateForm, RuleRow, TagRow};
use super::{actions, page, select, source};
use crate::features::cloud_auth::status::Call;
use crate::features::env_tags::confirm;
use crate::state::AppState;
use crate::widgets::secret_reveal::SecretReveal;

pub const PROJECT: &str = "/fixture/acme";
pub const ORG: &str = "00000000-0000-4000-8000-000000000001";
pub const PG_PROD: &str = "00000000-0000-4000-8000-000000000201";
#[cfg_attr(not(test), allow(dead_code))]
pub const PG_REPLICA: &str = "00000000-0000-4000-8000-000000000202";
/// What `cloud-pg-create-ok` creates.
pub const PG_NEW: &str = "00000000-0000-4000-8000-000000000205";
/// WB-048's sentinel (scenes that show a password use it, so the tree guard proves the masking).
pub const SENTINEL: &str = "wb-sentinel-secret";

pub fn pg(id: &str) -> TargetId {
    TargetId::CloudPostgres {
        org: ORG.to_owned(),
        id: id.to_owned(),
    }
}

/// Primes `scenario` and lands its Postgres lists at time 0.
pub fn on(s: &mut AppState, scenario: &str) {
    if let Err(e) = crate::services::prime(s, &format!("{scenario}.toml"), PROJECT) {
        s.services.error = Some(e.to_string());
        return;
    }
    source::sync(s);
    crate::services::tick_now(s, 0.0);
}

/// The user story's form: `pg-analytics`, Postgres 18 in aws/us-east-1, only the office on
/// 5432, tagged.
pub fn analytics_form() -> PgCreateForm {
    let mut f = PgCreateForm::for_org(Some(ORG.to_owned()));
    f.name = TextEdit::new("pg-analytics");
    f.region = TextEdit::new("us-east-1");
    f.size = TextEdit::new("c6gd.xlarge");
    f.version = Some("18");
    f.access = Access::Only;
    f.rules = vec![RuleRow::new("203.0.113.0/24", "5432", "Office")];
    f.tags = vec![TagRow::new("team", "data")];
    f
}

pub fn dialog(s: &mut AppState, form: PgCreateForm) {
    s.cloud_postgres.create = Some(Dialog::new(form));
    s.cloud_postgres.changed();
}

/// Postgres rows after the org's ClickHouse rows, the replica under "Read replicas", `pg-prod`
/// selected (the inspector filled).
pub fn rows(s: &mut AppState) {
    on(s, "cloud-pg-mixed");
    select(s, &pg(PG_PROD));
}

/// An org without Postgres services: its section is WB-017's alone.
pub fn empty(s: &mut AppState) {
    on(s, "cloud-pg-empty");
}

/// The Postgres list answered once, then failed: rows dimmed, the footer with Retry.
pub fn stale(s: &mut AppState) {
    on(s, "cloud-pg-stale");
    s.inventory
        .scheduler
        .refresh_now(&RefreshKind::CloudPostgres {
            org: ORG.to_owned(),
        });
    crate::services::tick_now(s, 0.0);
}

/// The replica selected: the inspector says why it sits apart.
pub fn replica(s: &mut AppState) {
    on(s, "cloud-pg-mixed");
    select(s, &pg(PG_REPLICA));
}

/// `pg-prod`'s Overview.
pub fn overview(s: &mut AppState) {
    on(s, "cloud-pg-mixed");
    select(s, &pg(PG_PROD));
    s.cloud_postgres.secrets = Some(Arc::new(MemoryStore::new()));
    page::open(s, &pg(PG_PROD));
}

/// `pg-prod`'s Overview before its first `get` answers.
pub fn overview_loading(s: &mut AppState) {
    on(s, "cloud-pg-mixed");
    s.cloud_postgres.secrets = Some(Arc::new(MemoryStore::new()));
    let tab = page::open(s, &pg(PG_PROD));
    let (tx, rx) = mpsc::channel();
    // The answer never comes: the scene stays loading.
    std::mem::forget(tx);
    if let Some(p) = s.cloud_postgres.pages.get_mut(&tab) {
        p.call = Some(Call::Waiting(rx));
        p.last_poll = Some(0.0);
    }
    if let Some(p) = s.cloud_services.pages.get_mut(&tab) {
        p.last_poll = Some(0.0);
    }
}

/// The create dialog, filled in.
pub fn create(s: &mut AppState) {
    on(s, "cloud-pg-create-ok");
    dialog(s, analytics_form());
}

/// The create dialog after the envelope came back.
pub fn create_error(s: &mut AppState) {
    on(s, "cloud-pg-create-4xx");
    let mut f = analytics_form();
    f.size = TextEdit::new("c6gd.huge");
    dialog(s, f);
    super::create::start_create(s);
    super::create::land(s, 0.0);
}

/// "Allow all" chosen, its acknowledgement missing (Create was pressed).
pub fn create_allow_all(s: &mut AppState) {
    on(s, "cloud-pg-create-ok");
    let mut f = analytics_form();
    f.access = Access::AllowAll;
    dialog(s, f);
    super::create::start_create(s);
}

/// The password dialog after the create, with the URI offered as Copy (FU-18 1): the create
/// really ran, so `pg-analytics` is in the sidebar (provisioning) and its wait job is in the Jobs
/// dock behind the dialog. The sentinel stands in for the password.
pub fn password(s: &mut AppState) {
    on(s, "cloud-pg-create-ok");
    let store = Arc::new(MemoryStore::new());
    s.cloud_postgres.secrets = Some(store.clone());
    dialog(s, analytics_form());
    super::create::start_create(s);
    super::create::land(s, 0.0);
    let uri = format!(
        "postgresql://postgres:{SENTINEL}@pg-analytics.us-east-1.aws.example.invalid:5432/postgres"
    );
    s.cloud_postgres.reveal = Some(
        SecretReveal::new(
            pg(PG_NEW),
            "pg-analytics",
            "postgres",
            Secret::from(SENTINEL),
            store,
        )
        .with_copy("URI", Secret::from(uri)),
    );
    crate::features::jobs::open_dock(s);
}

/// `pg-prod` restarted: the job is done and its page says what that proves.
pub fn restart_done(s: &mut AppState) {
    on(s, "cloud-pg-restart");
    select(s, &pg(PG_PROD));
    s.cloud_postgres.secrets = Some(Arc::new(MemoryStore::new()));
    page::open(s, &pg(PG_PROD));
    actions::run_for(s, actions::Verb::Restart, &pg(PG_PROD));
    // pg-prod's Cloud env tag makes it prod (FU-18 item 2): the restart takes the typed name.
    s.env_tags.confirm.typed = TextEdit::new("pg-prod");
    confirm::resolve(s, true);
    for i in 0..12 {
        let now = f64::from(i) * 5.0;
        actions::follow(s, now);
    }
}

/// Delete `pg-prod`: the typed confirmation, partly typed.
pub fn delete(s: &mut AppState) {
    on(s, "cloud-pg-mixed");
    select(s, &pg(PG_PROD));
    actions::run_for(s, actions::Verb::Delete, &pg(PG_PROD));
    s.env_tags.confirm.typed = TextEdit::new("pg-pr");
}

/// Signed in with OAuth: the rows and the page with every write disabled.
pub fn readonly(s: &mut AppState) {
    on(s, "cloud-pg-readonly");
    select(s, &pg(PG_PROD));
    s.cloud_postgres.secrets = Some(Arc::new(MemoryStore::new()));
    page::open(s, &pg(PG_PROD));
}
