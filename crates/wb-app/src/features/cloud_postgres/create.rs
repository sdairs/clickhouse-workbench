//! Create a Cloud Postgres service (`cloud.pg.create`): the form, [`create_args`] (the one argv
//! source, for the preview and the run), and the run itself, as WB-018 does it:
//!
//! 1. The dialog runs `cloud postgres create … --org-id O --json` (mutating, 120 s) → a
//!    `PostgresService` with `password` and `connectionString`. The service goes into the
//!    inventory at once and is selected; WB-018's `secret_reveal` opens for the password, with the
//!    connection string (it embeds the password) offered as Copy only, never stored or logged.
//! 2. A WB-010 job "Create Postgres <name>" polls `cloud postgres get` until `running`
//!    (`unavailable` fails it), for up to 30 min.
//!
//! Failures (contract rule 3): an envelope keeps the dialog open with its message; a timeout or
//! transport failure may have been accepted, so Create hides until "Refresh list" has looked.
//! `--pg-config-file` and `--pg-bouncer-config-file` are out of scope.

use std::net::Ipv4Addr;
use std::time::Duration;

use rune::{TextEdit, Tx};
use wb_chctl::models::cloud_postgres::{PostgresListItem, PostgresService};
use wb_chctl::{ChctlError, Invocation, Output};
use wb_core::{Scope, TargetId, Update, map};

use super::actions::{self, PgAction};
use super::{can_write, select, source};
use crate::feature::Selection;
use crate::features::cloud_auth::status::Call;
use crate::features::cloud_create::ErrorKind;
use crate::features::cloud_create::job::{MAYBE_ACCEPTED, classify};
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::state::AppState;
use crate::widgets::secret_reveal::SecretReveal;

pub use super::create_view::overlay;

/// `cloud postgres create`'s timeout.
pub const CREATE_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Provider {
    #[default]
    Aws,
    Gcp,
}

impl Provider {
    pub const ALL: [Provider; 2] = [Provider::Aws, Provider::Gcp];

    pub fn as_str(self) -> &'static str {
        match self {
            Provider::Aws => "aws",
            Provider::Gcp => "gcp",
        }
    }
}

/// Who may connect.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Access {
    /// chctl's default without `--ip-allow`: every address on 5432 and 6432 (needs the
    /// acknowledgement).
    AllowAll,
    /// `--ip-allow SRC:PORTS[=DESC]` per row.
    #[default]
    Only,
    /// `--block-public-access`.
    Block,
}

/// The `--pg-version` values (blank = server default).
pub const VERSIONS: [&str; 2] = ["18", "17"];
/// The `--ha-type` values (blank = server default).
pub const HA_TYPES: [&str; 3] = ["none", "async", "sync"];
/// The ports a rule may name.
pub const PORT_HINT: &str = "5432 (Postgres), 6432 (PgBouncer) or 5432..6432";

/// One `--ip-allow` row.
#[derive(Clone, Debug, Default)]
pub struct RuleRow {
    pub source: TextEdit,
    pub ports: TextEdit,
    pub description: TextEdit,
}

impl RuleRow {
    pub fn new(source: &str, ports: &str, description: &str) -> Self {
        Self {
            source: TextEdit::new(source),
            ports: TextEdit::new(ports),
            description: TextEdit::new(description),
        }
    }

    pub fn is_blank(&self) -> bool {
        self.source.text.trim().is_empty() && self.description.text.trim().is_empty()
    }
}

/// One `--tag K=V` row.
#[derive(Clone, Debug, Default)]
pub struct TagRow {
    pub key: TextEdit,
    pub value: TextEdit,
}

impl TagRow {
    pub fn new(key: &str, value: &str) -> Self {
        Self {
            key: TextEdit::new(key),
            value: TextEdit::new(value),
        }
    }
}

/// What the dialog edits: one value per flag.
#[derive(Clone, Debug, Default)]
pub struct PgCreateForm {
    pub org: Option<String>,
    pub name: TextEdit,
    pub provider: Provider,
    pub region: TextEdit,
    pub size: TextEdit,
    pub version: Option<&'static str>,
    pub ha: Option<&'static str>,
    pub access: Access,
    /// "I understand…" for [`Access::AllowAll`].
    pub ack: bool,
    pub rules: Vec<RuleRow>,
    pub tags: Vec<TagRow>,
}

impl PgCreateForm {
    pub fn for_org(org: Option<String>) -> Self {
        Self {
            org,
            rules: vec![RuleRow::new("", "5432", "")],
            ..Self::default()
        }
    }

    pub fn name(&self) -> &str {
        self.name.text.trim()
    }
}

/// A field an error points at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Name,
    Org,
    Region,
    Size,
    Ack,
    Rules,
    Source(usize),
    Ports(usize),
    Tag(usize),
}

impl Field {
    /// `cloud_postgres/create/<key>/error`.
    pub fn key(self) -> String {
        match self {
            Field::Name => "name".into(),
            Field::Org => "org".into(),
            Field::Region => "region".into(),
            Field::Size => "size".into(),
            Field::Ack => "access/ack".into(),
            Field::Rules => "access".into(),
            Field::Source(i) => format!("rule/{i}"),
            Field::Ports(i) => format!("rule/{i}/ports"),
            Field::Tag(i) => format!("tag/{i}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldError {
    pub field: Field,
    pub message: String,
}

fn err(field: Field, message: impl Into<String>) -> FieldError {
    FieldError {
        field,
        message: message.into(),
    }
}

/// An IPv4 address or CIDR (`203.0.113.0/24`).
pub fn valid_source(s: &str) -> bool {
    let (ip, bits) = match s.split_once('/') {
        Some((ip, bits)) => (ip, Some(bits)),
        None => (s, None),
    };
    ip.parse::<Ipv4Addr>().is_ok() && bits.is_none_or(|b| b.parse::<u8>().is_ok_and(|n| n <= 32))
}

/// A port (`5432`) or inclusive range (`5432..6432`) from 1 to 65535.
pub fn valid_ports(s: &str) -> bool {
    let port = |p: &str| p.parse::<u16>().ok().filter(|p| *p > 0);
    match s.split_once("..") {
        Some((a, b)) => matches!((port(a), port(b)), (Some(a), Some(b)) if a <= b),
        None => port(s).is_some(),
    }
}

/// The argv for `form`, `--json` included, or every field error. Defaults are omitted: the
/// minimal form is `cloud postgres create --name N --region R --size S --org-id O --json`.
pub fn create_args(f: &PgCreateForm) -> Result<Vec<String>, Vec<FieldError>> {
    let mut errs = Vec::new();
    let mut a: Vec<String> = ["cloud", "postgres", "create"].map(str::to_owned).to_vec();
    let flag = |a: &mut Vec<String>, k: &str, v: &str| {
        a.push(k.to_owned());
        a.push(v.to_owned());
    };
    if f.name().is_empty() {
        errs.push(err(Field::Name, "Name the service"));
    }
    flag(&mut a, "--name", f.name());
    let region = f.region.text.trim();
    if region.is_empty() {
        errs.push(err(Field::Region, "Enter a region, such as us-east-1"));
    }
    flag(&mut a, "--region", region);
    let size = f.size.text.trim();
    if size.is_empty() {
        errs.push(err(Field::Size, "Enter a size, such as c6gd.xlarge"));
    }
    flag(&mut a, "--size", size);
    if f.provider != Provider::Aws {
        flag(&mut a, "--provider", f.provider.as_str());
    }
    if let Some(v) = f.version {
        flag(&mut a, "--pg-version", v);
    }
    if let Some(h) = f.ha {
        flag(&mut a, "--ha-type", h);
    }
    match f.access {
        Access::AllowAll => {
            if !f.ack {
                errs.push(err(
                    Field::Ack,
                    "Confirm that any address may connect on 5432 and 6432",
                ));
            }
        }
        Access::Block => a.push("--block-public-access".to_owned()),
        Access::Only => {
            let mut any = false;
            for (i, r) in f.rules.iter().enumerate() {
                if r.is_blank() {
                    continue;
                }
                any = true;
                let src = r.source.text.trim();
                let ports = r.ports.text.trim();
                if !valid_source(src) {
                    errs.push(err(Field::Source(i), "An IPv4 address or CIDR"));
                }
                if !valid_ports(ports) {
                    errs.push(err(Field::Ports(i), PORT_HINT));
                }
                let desc = r.description.text.trim();
                let rule = if desc.is_empty() {
                    format!("{src}:{ports}")
                } else {
                    format!("{src}:{ports}={desc}")
                };
                flag(&mut a, "--ip-allow", &rule);
            }
            if !any {
                errs.push(err(
                    Field::Rules,
                    "Add a rule, or choose Block public access or Allow all",
                ));
            }
        }
    }
    for (i, t) in f.tags.iter().enumerate() {
        let (k, v) = (t.key.text.trim(), t.value.text.trim());
        if k.is_empty() && v.is_empty() {
            continue;
        }
        if k.is_empty() || k.contains('=') {
            errs.push(err(Field::Tag(i), "A tag needs a key without ="));
        }
        let tag = if v.is_empty() {
            k.to_owned()
        } else {
            format!("{k}={v}")
        };
        flag(&mut a, "--tag", &tag);
    }
    match &f.org {
        Some(o) => flag(&mut a, "--org-id", o),
        None => errs.push(err(Field::Org, "Sign in and pick an organization")),
    }
    a.push("--json".to_owned());
    if errs.is_empty() { Ok(a) } else { Err(errs) }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateError {
    pub kind: ErrorKind,
    pub message: String,
}

/// The open dialog.
pub struct Dialog {
    pub form: PgCreateForm,
    pub open_select: Option<&'static str>,
    /// Create was pressed: field errors show.
    pub shown: bool,
    pub creating: Option<Call>,
    pub refresh: Option<Call>,
    pub error: Option<CreateError>,
    /// A create may have gone through: Create hides until the list is refreshed.
    pub uncertain: bool,
    /// The error envelope's Details is open.
    pub details_open: bool,
}

impl Dialog {
    pub fn new(form: PgCreateForm) -> Self {
        Self {
            form,
            open_select: None,
            shown: false,
            creating: None,
            refresh: None,
            error: None,
            uncertain: false,
            details_open: false,
        }
    }
}

/// The org to preselect: `org`, else the selected Cloud target's, else the first by name.
fn default_org(s: &AppState, org: Option<String>) -> Option<String> {
    org.or_else(|| match &s.shell.selection {
        Selection::Item { id, .. } => match TargetId::from_key(id) {
            Some(TargetId::CloudService { org, .. } | TargetId::CloudPostgres { org, .. }) => {
                Some(org)
            }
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

/// Opens the dialog on a fresh form (or re-shows the open one).
pub fn open(s: &mut AppState, org: Option<String>) {
    if s.cloud_postgres.create.is_none() {
        let org = default_org(s, org);
        s.cloud_postgres.create = Some(Dialog::new(PgCreateForm::for_org(org)));
    }
    s.cloud_postgres.changed();
}

/// Closes it, dropping the form; not while a create is in flight.
pub fn close(s: &mut AppState) {
    if s.cloud_postgres
        .create
        .as_ref()
        .is_some_and(|d| d.creating.is_some())
    {
        return;
    }
    s.cloud_postgres.create = None;
    s.cloud_postgres.changed();
}

/// Create: runs the form's argv. True when it started.
pub fn start_create(s: &mut AppState) -> bool {
    if can_write(s).is_err() {
        return false;
    }
    let cwd = crate::features::cloud_auth::cloud_cwd(s);
    let b = actions::backend(s);
    let Some(d) = s.cloud_postgres.create.as_mut() else {
        return false;
    };
    if d.creating.is_some() || d.uncertain {
        return false;
    }
    d.shown = true;
    let Ok(args) = create_args(&d.form) else {
        s.cloud_postgres.changed();
        return false;
    };
    let Some(b) = b else {
        d.error = Some(CreateError {
            kind: ErrorKind::Refused,
            message: "clickhousectl isn't available yet.".into(),
        });
        return false;
    };
    let mut inv = Invocation::new(args)
        .mutating()
        .timeout(CREATE_TIMEOUT)
        .label(format!("Create Postgres service {}", d.form.name()));
    if let Some(dir) = cwd {
        inv = inv.cwd(dir);
    }
    d.error = None;
    d.creating = Some(b.run(inv));
    s.cloud_postgres.changed();
    true
}

/// "Refresh list" after a create that may have gone through.
pub fn refresh_list(s: &mut AppState, tx: &mut Tx) {
    let cwd = crate::features::cloud_auth::cloud_cwd(s);
    let b = actions::backend(s);
    let Some(d) = s.cloud_postgres.create.as_mut() else {
        return;
    };
    let (Some(b), Some(org)) = (b, d.form.org.clone()) else {
        return;
    };
    if d.refresh.is_some() {
        return;
    }
    let mut inv = Invocation::new(source::list_args(&org)).label("Refresh Postgres services");
    if let Some(dir) = cwd {
        inv = inv.cwd(dir);
    }
    d.refresh = Some(b.run(inv));
    s.cloud_postgres.changed();
    tx.wake_after(Duration::ZERO);
}

fn take(call: &mut Option<Call>) -> Option<Result<Output, ChctlError>> {
    let r = call.as_mut()?.take()?;
    *call = None;
    Some(r)
}

/// Lands a finished create or list refresh. True when something changed.
pub fn land(s: &mut AppState, now: f64) -> bool {
    let mut changed = false;
    if let Some(r) = s
        .cloud_postgres
        .create
        .as_mut()
        .and_then(|d| take(&mut d.creating))
    {
        land_create(s, r, now);
        changed = true;
    }
    if let Some(r) = s
        .cloud_postgres
        .create
        .as_mut()
        .and_then(|d| take(&mut d.refresh))
    {
        land_refresh(s, r, now);
        changed = true;
    }
    if changed {
        s.cloud_postgres.changed();
    }
    changed
}

fn fail(s: &mut AppState, kind: ErrorKind, message: String) {
    if let Some(d) = s.cloud_postgres.create.as_mut() {
        d.uncertain = kind == ErrorKind::Uncertain;
        d.error = Some(CreateError { kind, message });
    }
}

fn land_create(s: &mut AppState, r: Result<Output, ChctlError>, now: f64) {
    let inline = s.services.runtime_handle().is_none();
    let out = match r {
        Ok(out) => out,
        Err(e) => {
            let (kind, message) = classify(&e);
            if inline && let ChctlError::AuthRequired { message, .. } = &e {
                crate::features::cloud_auth::on_auth_required(s, true, message.clone());
            }
            if kind == ErrorKind::Bug {
                log::error!("cloud_postgres: clickhousectl refused the argv: {e}");
            }
            return fail(s, kind, message);
        }
    };
    let svc = match wb_chctl::decode::<PostgresService>(&out.stdout) {
        Ok(svc) if !svc.id.is_empty() => svc,
        _ => return fail(s, ErrorKind::Uncertain, MAYBE_ACCEPTED.into()),
    };
    let Some(d) = s.cloud_postgres.create.take() else {
        return;
    };
    let Some(org) = d.form.org.clone() else {
        return;
    };
    let id = TargetId::CloudPostgres {
        org: org.clone(),
        id: svc.id.clone(),
    };
    let name = if svc.name.is_empty() {
        d.form.name().to_owned()
    } else {
        svc.name.clone()
    };
    let targets = map::cloud_postgres_get(&org, &svc, now)
        .into_iter()
        .collect();
    s.inventory.store.apply(Update {
        scope: Scope::CloudPostgres {
            org: org.clone(),
            id: svc.id.clone(),
        },
        targets,
        at: now,
    });
    select(s, &id);
    let PostgresService {
        password,
        connection_string,
        username,
        ..
    } = svc;
    match password {
        Some(pw) => {
            let store = super::secret_store(s);
            let user = username
                .filter(|u| !u.is_empty())
                .unwrap_or_else(|| "postgres".to_owned());
            let mut r = SecretReveal::new(id.clone(), name.clone(), user, pw, store);
            if let Some(cs) = connection_string {
                r = r.with_copy("URI", cs);
            }
            s.cloud_postgres.reveal = Some(r);
        }
        None => s.toasts.push(ToastSpec {
            key: format!("cloud_postgres-no-password-{}", id.key()),
            title: format!("{name}: no password was returned"),
            body: Some("Reset it with Reset password to get one.".into()),
            kind: ToastKind::Info,
            action: None,
        }),
    }
    let cwd = crate::features::cloud_auth::cloud_cwd(s);
    if let Some(spec) = actions::pg_job_for(PgAction::Create, &id, &name, cwd) {
        let job = s.jobs.runner.start(spec);
        s.cloud_postgres.followed.push(super::Followed {
            job,
            target: id,
            name,
            action: PgAction::Create,
        });
    }
}

fn land_refresh(s: &mut AppState, r: Result<Output, ChctlError>, now: f64) {
    let Some(org) = s
        .cloud_postgres
        .create
        .as_ref()
        .and_then(|d| d.form.org.clone())
    else {
        return;
    };
    let list = match r.and_then(|out| wb_chctl::decode::<Vec<PostgresListItem>>(&out.stdout)) {
        Ok(l) => l,
        Err(e) => {
            if let Some(d) = s.cloud_postgres.create.as_mut() {
                d.error = Some(CreateError {
                    kind: ErrorKind::Uncertain,
                    message: format!("{MAYBE_ACCEPTED} The list didn't refresh: {e}"),
                });
            }
            return;
        }
    };
    let targets = list
        .iter()
        .filter_map(|p| map::cloud_postgres(&org, p, now))
        .collect();
    s.inventory.store.apply(Update {
        scope: Scope::CloudPostgresOrg(org.clone()),
        targets,
        at: now,
    });
    let Some(d) = s.cloud_postgres.create.as_mut() else {
        return;
    };
    let name = d.form.name().to_owned();
    d.uncertain = false;
    d.error = list.iter().any(|p| p.name == name).then(|| CreateError {
        kind: ErrorKind::Found,
        message: format!("{name} is in the list: the create went through."),
    });
}
