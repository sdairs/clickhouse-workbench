//! Scenes over the `cloud-create-*` scenarios (project `/fixture/acme`, org "Acme Example"). A
//! create a scene starts lands in the first frame's `poll` (the inline fake answers at once).

use std::sync::{Arc, mpsc};

use rune::TextEdit;
use wb_core::TargetId;
use wb_core::secrets::{MemoryStore, Secret};

use super::form::{Access, CreateForm, IpRow, Mode, Step, TagRow};
use super::{Wizard, job};
use crate::features::cloud_auth::status::Call;
use crate::state::AppState;
use crate::widgets::secret_reveal::SecretReveal;

pub const PROJECT: &str = "/fixture/acme";
pub const ORG: &str = "00000000-0000-4000-8000-000000000001";
/// The service `cloud-create-ok` creates.
pub const NEW: &str = "00000000-0000-4000-8000-000000000018";
/// WB-048's sentinel: scenes that show a password use it, so the tree guard proves the masking.
pub const SENTINEL: &str = "wb-sentinel-secret";

pub fn new_service() -> TargetId {
    TargetId::CloudService {
        org: ORG.to_owned(),
        id: NEW.to_owned(),
    }
}

fn on(s: &mut AppState, scenario: &str) {
    if let Err(e) = crate::services::prime(s, &format!("{scenario}.toml"), PROJECT) {
        s.services.error = Some(e.to_string());
    }
}

/// The user story's form: `analytics-staging` in `aws/eu-west-1`, 2 replicas, idle after 15 min,
/// open only to the office range, tagged.
pub fn staging_form() -> CreateForm {
    let mut f = CreateForm::for_org(Some(ORG.to_owned()));
    f.name = TextEdit::new("analytics-staging");
    f.region = "eu-west-1".into();
    f.replicas = TextEdit::new("2");
    f.idle_timeout = TextEdit::new("15");
    f.ip_rows = vec![IpRow::new("203.0.113.0/24", "office")];
    f.tags = vec![TagRow::new("team", "data")];
    f
}

/// Opens the wizard on `form` at `step` (step-by-step mode, keeping existing scenes unchanged).
pub fn wizard(s: &mut AppState, form: CreateForm, step: Step) {
    let mut w = Wizard::new(form);
    w.compact_form = false;
    w.step = step;
    s.cloud_create.wizard = Some(w);
    s.cloud_create.changed();
}

/// Opens the UX v2 streamlined one-form Quick create mode on `form`.
#[allow(dead_code, reason = "used by quick-form tests and UX v2 create flows")]
pub fn quick_form(s: &mut AppState, form: CreateForm) {
    let w = Wizard::new(form);
    s.cloud_create.wizard = Some(w);
    s.cloud_create.changed();
}

/// Basics, filled in.
pub fn basics(s: &mut AppState) {
    on(s, "cloud-create-ok");
    wizard(s, staging_form(), Step::Basics);
}

/// Size in horizontal mode; this organization has no instance profiles, so the field hides.
pub fn size_horizontal(s: &mut AppState) {
    on(s, "cloud-create-ok");
    let mut f = staging_form();
    f.mode = Mode::Horizontal;
    f.min_replicas = TextEdit::new("2");
    f.max_replicas = TextEdit::new("6");
    f.h_mem = TextEdit::new("16");
    wizard(s, f, Step::Size);
}

/// Size on an organization with two instance profiles, the Profile list open.
pub fn size_profiles(s: &mut AppState) {
    on(s, "cloud-create-profiles");
    let mut f = staging_form();
    // Inside what unpaid organizations allow (FU-18 7).
    f.min_mem = TextEdit::new("8");
    f.max_mem = TextEdit::new("64");
    wizard(s, f, Step::Size);
    if let Some(w) = s.cloud_create.wizard.as_mut() {
        w.open_select = Some("profile");
    }
}

/// Network on "Anywhere" without the acknowledgement, after Next was pressed.
pub fn network_anywhere(s: &mut AppState) {
    on(s, "cloud-create-ok");
    let mut f = staging_form();
    f.access = Access::Anywhere;
    wizard(s, f, Step::Network);
    if let Some(w) = s.cloud_create.wizard.as_mut() {
        w.shown.insert(Step::Network);
    }
}

/// Review: the summary and the exact command (the `cloud-create-ok` walkthrough starts here).
pub fn review(s: &mut AppState) {
    on(s, "cloud-create-ok");
    wizard(s, staging_form(), Step::Review);
}

/// Signed in with OAuth: the banner, and Create disabled.
pub fn readonly(s: &mut AppState) {
    on(s, "cloud-create-readonly");
    wizard(s, staging_form(), Step::Review);
}

/// Review while the create runs (its answer never comes).
pub fn creating(s: &mut AppState) {
    on(s, "cloud-create-ok");
    wizard(s, staging_form(), Step::Review);
    let (tx, rx) = mpsc::channel();
    std::mem::forget(tx);
    if let Some(w) = s.cloud_create.wizard.as_mut() {
        w.creating = Some(Call::Waiting(rx));
    }
}

/// The create refused with an `http_4xx` envelope: back on Review with its message.
pub fn error(s: &mut AppState) {
    on(s, "cloud-create-4xx");
    wizard(s, staging_form(), Step::Review);
    job::start_create(s);
}

/// The create timed out: "may have been accepted", Refresh list instead of Create.
pub fn uncertain(s: &mut AppState) {
    on(s, "cloud-create-timeout");
    wizard(s, staging_form(), Step::Review);
    job::start_create(s);
}

/// The password dialog over the new, provisioning row (the sentinel stands in for the
/// password).
pub fn password(s: &mut AppState) {
    on(s, "cloud-create-ok");
    wizard(s, staging_form(), Step::Review);
    job::start_create(s);
    job::land(s, 0.0);
    s.cloud_create.reveal = Some(SecretReveal::new(
        new_service(),
        "analytics-staging",
        "default",
        Secret::from(SENTINEL),
        Arc::new(MemoryStore::new()),
    ));
}

/// After Done: the row provisioning and the job polling, the Jobs tab open.
pub fn job_provisioning(s: &mut AppState) {
    on(s, "cloud-create-ok");
    wizard(s, staging_form(), Step::Review);
    job::start_create(s);
    job::land(s, 0.0);
    s.cloud_create.reveal = None;
    crate::features::jobs::open_dock(s);
}
