//! `cloud_create` (WB-018): a wizard that builds `cloud service create` from real options, shows
//! the exact command before it runs, reveals the one-time password with an offer to save it to
//! the keychain (the shared [`crate::widgets::secret_reveal`]), and follows the new service as a
//! WB-010 job until it is running.
//!
//! - Opens from `cloud.create` ([`CREATE`]: the palette, and WB-017's empty-org row). Signed in
//!   with OAuth, or signed out, it opens with a banner and Create disabled.
//! - Steps (Basics, Size, Idle, Network, Options, Review) in one dialog; Next validates the step
//!   inline, and a later step is reachable only through valid earlier ones. [`args::create_args`]
//!   is the one source of the argv, for the Review preview and the run.
//! - Instance profiles come from `cloud service profile list --region R --org-id O --json`, per
//!   (org, region), once the Size step shows; the field hides when the list is empty or fails.
//! - [`job`] runs the create and starts the follow-up job; failures follow contract rule 3.
//!
//! Keys: `cloud_create/wizard`, `cloud_create/steps`, `cloud_create/step/<step>`,
//! `cloud_create/{name,org,provider,region,mode,replicas,min-mem,max-mem,min-replicas,
//! max-replicas,mem,profile,idle,idle-timeout,ip-only,ip-anywhere,ip-anywhere-ack,ip/add,channel,
//! tag/add,mysql,preview,create,error,readonly-banner,back,next,cancel,refresh}`,
//! `cloud_create/ip/<i>` (`…/description`, `…/remove`), `cloud_create/tag/<i>` (`…/value`,
//! `…/remove`), `cloud_create/<field>/error`, `cloud_create/preview/copy`,
//! `cloud_create/readonly-banner/use-key`, `cloud_create/found/open`; and `secret_reveal/…`.

pub mod args;
pub mod form;
pub mod job;
pub mod regions;
pub mod review;
pub mod rows;
pub mod scenes;
pub mod steps;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use rune::{Cx, Tx};
use rune_kit::ComboboxState;
use wb_chctl::models::cloud_service_create::ServiceProfile;
use wb_chctl::{Invocation, Output};
use wb_core::secrets::{SecretStore, store_from_env};
use wb_core::{JobId, TargetId};

use crate::action::Action;
use crate::feature::{Feature, Selection, ViewCtx};
use crate::features::cloud_auth::WriteAbility;
use crate::features::cloud_auth::status::Call;
use crate::state::AppState;
use crate::widgets::secret_reveal::{self, SecretReveal};

use form::{CreateForm, Step};

pub const FEATURE_ID: &str = "cloud_create";

pub static FEATURE: Feature = Feature {
    id: FEATURE_ID,
    overlays: Some(overlays),
    poll: Some(poll),
    ..Feature::NONE
};

/// Shown when the credentials can't write.
pub const NEEDS_KEY: &str = "Creating a service needs an API key";

/// `cloud.create`: opens the wizard.
pub static CREATE: Action = Action {
    id: "cloud.create",
    title: "Create a Cloud service…",
    section: "Cloud",
    keywords: &["new", "service", "cloud", "provision", "wizard"],
    command_preview: Some(|_| Some("clickhousectl cloud service create --name … --json".into())),
    run: |s, tx| {
        open(s, None);
        tx.wake_after(Duration::ZERO);
    },
    ..Action::BASE
};

/// `cloud.open-created`: the service the wizard last created, from its "is running" toast.
pub static OPEN_CREATED: Action = Action {
    id: "cloud.open-created",
    title: "Open the service just created",
    section: "Cloud",
    keywords: &["service", "new", "created"],
    enabled: |s| match &s.cloud_create.last_created {
        Some(id) if s.inventory.store.get(id).is_some() => Ok(()),
        _ => Err("No service created in this session"),
    },
    run: |s, tx| {
        if let Some(id) = s.cloud_create.last_created.clone() {
            job::open_service(s, &id, tx);
        }
    },
    ..Action::BASE
};

/// Why a create failed, which decides what the Review step offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// An envelope (`http_4xx`, `http_5xx`, `other`, …): edit and Create again.
    Refused,
    /// May have been accepted: no Create until the list is refreshed.
    Uncertain,
    /// The refreshed list has a service by this name.
    Found,
    /// Exit 4: WB-016 handles it.
    Auth,
    /// Exit 2: the app built a bad argv.
    Bug,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateError {
    pub kind: ErrorKind,
    pub message: String,
}

/// The open wizard.
pub struct Wizard {
    pub form: CreateForm,
    /// UX v2 streamlined one-form mode ("Quick create") vs multi-step wizard mode.
    pub compact_form: bool,
    /// Collapsible "Advanced" section state in Quick create mode.
    pub advanced_open: bool,
    pub step: Step,
    /// Steps whose errors show (Next or Create was pressed on them).
    pub shown: BTreeSet<Step>,
    /// The open `Select`, by its field key.
    pub open_select: Option<&'static str>,
    pub region_combo: ComboboxState,
    pub creating: Option<Call>,
    pub refresh: Option<Call>,
    pub error: Option<CreateError>,
    /// A create may have gone through: Create stays hidden until the list is refreshed.
    pub uncertain: bool,
    /// The refreshed list's service with the form's name.
    pub found: Option<TargetId>,
    /// The error envelope's Details is open.
    pub details_open: bool,
}

impl Wizard {
    pub fn new(form: CreateForm) -> Self {
        Self {
            form,
            compact_form: true,
            advanced_open: false,
            step: Step::Basics,
            shown: BTreeSet::new(),
            open_select: None,
            region_combo: ComboboxState::default(),
            creating: None,
            refresh: None,
            error: None,
            uncertain: false,
            found: None,
            details_open: false,
        }
    }

    /// The refused create named the form's name as taken (FU-18 8): chctl's envelope is only
    /// `http_4xx`, so the API's reason is the one place that says so.
    pub fn name_conflict(&self) -> bool {
        let name = self.form.name().trim();
        self.error.as_ref().is_some_and(|e| {
            e.kind == ErrorKind::Refused
                && !name.is_empty()
                && e.message.contains("already exists")
                && e.message.contains(name)
        })
    }
}

/// A job the wizard started, followed for its toast.
pub struct Followed {
    pub job: JobId,
    pub target: TargetId,
    pub name: String,
}

/// One (org, region)'s instance profiles.
pub enum Profiles {
    Loading(Call),
    Ready(Vec<ServiceProfile>),
    /// The call failed (most organizations have no profiles): the field hides.
    Failed,
}

/// `AppState::cloud_create`.
#[derive(Default)]
pub struct State {
    pub wizard: Option<Wizard>,
    pub reveal: Option<SecretReveal>,
    pub profiles: BTreeMap<(String, String), Profiles>,
    pub followed: Vec<Followed>,
    pub last_created: Option<TargetId>,
    /// Where "Save to keychain" saves: the keychain in a window, memory headless and in tests.
    pub secrets: Option<Arc<dyn SecretStore>>,
    /// What a field's accessor edits when the wizard has just closed.
    pub scratch: rune::TextEdit,
    pub scratch_combo: ComboboxState,
    generation: u64,
    seen: u64,
}

impl State {
    pub fn changed(&mut self) {
        self.generation += 1;
    }
}

/// The store "Save to keychain" uses, built on first use.
pub fn secret_store(s: &mut AppState) -> Arc<dyn SecretStore> {
    s.cloud_create
        .secrets
        .get_or_insert_with(|| store_from_env(rune::is_headless() || cfg!(test)))
        .clone()
}

/// The reveal dialog's slot, for [`secret_reveal::overlay`].
fn reveal_slot(s: &mut AppState) -> &mut Option<SecretReveal> {
    &mut s.cloud_create.reveal
}

/// `Ok` when the credentials can create services (an API key, or not known yet).
pub fn can_write(s: &AppState) -> Result<(), &'static str> {
    match s.cloud_auth.write_ability() {
        WriteAbility::NeedsApiKey | WriteAbility::SignedOut => Err(NEEDS_KEY),
        WriteAbility::Yes | WriteAbility::Unknown => Ok(()),
    }
}

/// The org to preselect: `org`, else the selected Cloud service's, else the first by name.
fn default_org(s: &AppState, org: Option<String>) -> Option<String> {
    org.or_else(|| match &s.shell.selection {
        Selection::Item { id, .. } => match TargetId::from_key(id) {
            Some(TargetId::CloudService { org, .. }) => Some(org),
            _ => None,
        },
        Selection::None => None,
    })
    .or_else(|| {
        crate::features::cloud_services::orgs::sorted(&s.inventory)
            .first()
            .map(|o| o.id.clone())
    })
}

/// Opens the wizard on a fresh form (or re-shows the open one).
pub fn open(s: &mut AppState, org: Option<String>) {
    if s.cloud_create.wizard.is_none() {
        let org = default_org(s, org);
        s.cloud_create.wizard = Some(Wizard::new(CreateForm::for_org(org)));
    }
    s.cloud_create.changed();
}

/// Closes the wizard, dropping the form. Not while a create is in flight.
pub fn close(s: &mut AppState) {
    if s.cloud_create
        .wizard
        .as_ref()
        .is_some_and(|w| w.creating.is_some())
    {
        return;
    }
    s.cloud_create.wizard = None;
    s.cloud_create.changed();
}

/// `cloud service profile list --region R --org-id O --json`.
pub fn profile_args(org: &str, region: &str) -> Vec<String> {
    [
        "cloud", "service", "profile", "list", "--region", region, "--org-id", org, "--json",
    ]
    .map(str::to_owned)
    .to_vec()
}

/// The (org, region) the open wizard wants profiles for, in Quick create or once past Basics.
fn profile_key(s: &AppState) -> Option<(String, String)> {
    let w = s.cloud_create.wizard.as_ref()?;
    if !w.compact_form && w.step < Step::Size {
        return None;
    }
    let org = w.form.org.clone()?;
    let region = w.form.region.trim().to_owned();
    (!region.is_empty()).then_some((org, region))
}

/// The profiles for the open wizard's (org, region), once known.
pub fn profiles(s: &AppState) -> Option<&[ServiceProfile]> {
    let w = s.cloud_create.wizard.as_ref()?;
    let key = (w.form.org.clone()?, w.form.region.trim().to_owned());
    match s.cloud_create.profiles.get(&key)? {
        Profiles::Ready(p) => Some(p),
        _ => None,
    }
}

fn fetch_profiles(s: &mut AppState) -> bool {
    let Some(key) = profile_key(s) else {
        return false;
    };
    if s.cloud_create.profiles.contains_key(&key) {
        return false;
    }
    let Some(b) = job::backend(s) else {
        return false;
    };
    let mut inv = Invocation::new(profile_args(&key.0, &key.1)).label("List instance profiles");
    if let Some(d) = crate::features::cloud_auth::cloud_cwd(s) {
        inv = inv.cwd(d);
    }
    s.cloud_create
        .profiles
        .insert(key, Profiles::Loading(b.run(inv)));
    true
}

fn land_profiles(s: &mut AppState) -> bool {
    let mut changed = false;
    for p in s.cloud_create.profiles.values_mut() {
        let Profiles::Loading(call) = p else {
            continue;
        };
        let Some(r) = call.take() else {
            continue;
        };
        *p = match r.and_then(|out: Output| wb_chctl::decode::<Vec<ServiceProfile>>(&out.stdout)) {
            Ok(list) => Profiles::Ready(
                list.into_iter()
                    .filter(|p| p.profile.as_deref().is_some_and(|n| !n.is_empty()))
                    .collect(),
            ),
            Err(_) => Profiles::Failed,
        };
        changed = true;
    }
    // A profile the new list doesn't have is dropped.
    if changed
        && let Some(w) = s.cloud_create.wizard.as_ref()
        && let Some(chosen) = w.form.profile.clone()
        && profiles(s).is_some_and(|p| !p.iter().any(|p| p.profile.as_deref() == Some(&chosen)))
        && let Some(w) = s.cloud_create.wizard.as_mut()
    {
        w.form.profile = None;
    }
    changed
}

fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    let mut changed = job::land(s, now);
    changed |= land_profiles(s);
    if fetch_profiles(s) {
        changed |= land_profiles(s);
    }
    changed |= secret_reveal::poll(s, reveal_slot);
    changed |= job::follow(s, now);
    if changed {
        // A create may have started a job: let it tick this frame.
        tx.wake_after(Duration::ZERO);
    }
    let st = &mut s.cloud_create;
    let moved = st.generation != st.seen;
    st.seen = st.generation;
    changed || moved
}

fn overlays(s: &AppState, cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    // WB-016's key dialog opens from the banner: the wizard waits under it, not over it.
    if let Some(w) = &s.cloud_create.wizard
        && !s.cloud_auth.key.open
    {
        steps::overlay(s, w, cx, vcx);
    }
    if let Some(r) = &s.cloud_create.reveal {
        secret_reveal::overlay(r, reveal_slot, vcx);
    }
}

#[cfg(test)]
mod tests;
