//! The Postgres Overview: a [`ServicePageTab`] on WB-017's Service page shell (one tab per
//! service, opened from a row), with its own `cloud postgres get` poll.
//!
//! - Cards: status (state, version, size, storage, HA, role, created), connection (host, port
//!   5432, database `postgres`, user, TLS required, as `cloud postgres --help` states), location,
//!   access rules (source, ports, description), restore point, tags, the actions, an "All fields"
//!   raw view and the `get` command. `get` returns no credentials: when the keychain has no
//!   password the page links to Reset password.
//! - Polling: every 5 s in a transitional state, else 30 s, while the page shows; held while the
//!   window is hidden, unfocused past a minute, or Cloud is paused; failures back off to the Cloud cap. A job on the service
//!   polls it instead. WB-017's Refresh (which clears the shell's `last_poll`) polls at once.
//! - `resource_not_found` removes the target and the shell says "This service no longer exists".

use std::sync::mpsc;
use std::time::Duration;

use rune::{El, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Spinner};
use serde_json::Value;
use wb_chctl::models::cloud_postgres::PostgresService;
use wb_chctl::{ChctlError, Invocation, Output};
use wb_core::secrets::{Redactor, SecretKind};
use wb_core::{Scope, Target, TargetId, Update, map};

use super::page_cards::{access, card, copy_button, kv, kv_with, line, or_dash, pair, raw, tags};
use super::{actions, source, status};
use crate::feature::ViewCtx;
use crate::features::cloud_auth::status::{Backend, Call};
use crate::features::cloud_services::overview::{age, created_line};
use crate::features::cloud_services::page::{self as shell_page, ServicePageTab, backoff_interval};
use crate::shell::{self, TabId};
use crate::state::AppState;

/// WB-017's page-tab registry entry.
pub static TAB: ServicePageTab = ServicePageTab {
    id: "postgres",
    title: "Overview",
    applies: |id| matches!(id, TargetId::CloudPostgres { .. }),
    view,
    // The shell polls ClickHouse `service get` only; this tab polls itself.
    polls: false,
};

pub const FAST_POLL: f64 = 5.0;
pub const SLOW_POLL: f64 = 30.0;
pub const NOT_FOUND: &str = "resource_not_found";
pub const DATABASE: &str = "postgres";

/// Whether the keychain has a password for the service.
pub enum PwCheck {
    Unknown,
    Checking(mpsc::Receiver<bool>),
    Known(bool),
}

/// One open Postgres Overview.
pub struct PgPage {
    pub target: TargetId,
    pub service: Option<PostgresService>,
    pub raw: Option<Value>,
    pub call: Option<Call>,
    pub last_poll: Option<f64>,
    pub last_ok: Option<f64>,
    pub error: Option<(String, String)>,
    pub failures: u32,
    pub held: bool,
    pub raw_open: bool,
    pub password: PwCheck,
}

impl PgPage {
    pub fn new(target: TargetId) -> Self {
        Self {
            target,
            service: None,
            raw: None,
            call: None,
            last_poll: None,
            last_ok: None,
            error: None,
            failures: 0,
            held: false,
            raw_open: false,
            password: PwCheck::Unknown,
        }
    }
}

/// `cloud_postgres/page/<target key>`.
pub fn page_key(id: &TargetId) -> String {
    format!("cloud_postgres/page/{}", id.key())
}

/// Opens `id`'s page (WB-017's shell), or re-focuses it.
pub fn open(s: &mut AppState, id: &TargetId) -> TabId {
    // Selected as soon as its page opens: the row highlighted, the inspector filled (FU-18 31).
    super::select(s, id);
    let tab = shell_page::open(s, id);
    s.cloud_postgres
        .pages
        .entry(tab)
        .or_insert_with(|| PgPage::new(id.clone()));
    s.cloud_postgres.changed();
    tab
}

/// Marks every page of `id` gone (the shell shows "This service no longer exists").
pub fn mark_gone(s: &mut AppState, id: &TargetId) {
    for p in s.cloud_services.pages.values_mut() {
        if &p.target == id {
            p.gone = true;
        }
    }
    s.cloud_services.changed();
}

/// The poll interval for a service in `state`.
pub fn poll_interval(state: &str) -> f64 {
    if status::TRANSITIONAL.contains(&state) {
        FAST_POLL
    } else {
        SLOW_POLL
    }
}

fn state_of<'a>(s: &'a AppState, p: &'a PgPage) -> &'a str {
    s.inventory
        .store
        .get(&p.target)
        .map(status::state)
        .filter(|st| !st.is_empty())
        .or_else(|| p.service.as_ref().map(|svc| svc.state.as_str()))
        .unwrap_or("")
}

fn interval(s: &AppState, p: &PgPage) -> f64 {
    backoff_interval(
        poll_interval(state_of(s, p)),
        p.failures,
        s.inventory.scheduler.cadence().cloud_backoff_cap,
    )
}

fn backend(s: &AppState) -> Option<Backend> {
    actions::backend(s)
}

/// Issues and lands the visible page's `get`, and its keychain check. True when it changed.
pub fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    // Pages whose shell tab closed are dropped; shell pages of Postgres targets get one.
    let open: Vec<TabId> = s.cloud_postgres.pages.keys().copied().collect();
    for tab in open {
        if !s.cloud_services.pages.contains_key(&tab) {
            s.cloud_postgres.pages.remove(&tab);
        }
    }
    let shells: Vec<(TabId, TargetId)> = s
        .cloud_services
        .pages
        .iter()
        .filter(|(_, p)| matches!(p.target, TargetId::CloudPostgres { .. }))
        .map(|(t, p)| (*t, p.target.clone()))
        .collect();
    for (tab, id) in shells {
        s.cloud_postgres
            .pages
            .entry(tab)
            .or_insert_with(|| PgPage::new(id));
    }
    let mut changed = land(s, now);
    changed |= check_password(s);
    let Some(tab) = s.shell.tabs.active() else {
        return changed;
    };
    let (Some(shell), Some(p)) = (
        s.cloud_services.pages.get(&tab),
        s.cloud_postgres.pages.get(&tab),
    ) else {
        return changed;
    };
    if shell.gone || p.call.is_some() || actions::job_running(s, &p.target) {
        return changed;
    }
    // WB-017's Refresh clears its `last_poll`: poll now.
    let refresh = shell.last_poll.is_none();
    let TargetId::CloudPostgres { org, id } = p.target.clone() else {
        return changed;
    };
    let sched = &s.inventory.scheduler;
    // Hidden, unfocused past a minute (FU-21) or paused by an exit 4.
    if sched.background_paused() || sched.cloud_paused() {
        if let Some(p) = s.cloud_postgres.pages.get_mut(&tab) {
            p.held = true;
        }
        return changed;
    }
    let mut last = if p.held { None } else { p.last_poll };
    if refresh {
        last = None;
    }
    let due = last.map_or(now, |t| t + interval(s, p));
    if due > now {
        tx.wake_after(Duration::from_secs_f64(due - now));
        return changed;
    }
    let Some(b) = backend(s) else {
        return changed;
    };
    let inline = matches!(b, Backend::Inline(_));
    let mut inv = Invocation::new(source::get_args(&org, &id))
        .label("Refresh Postgres service")
        .target(p.target.key());
    if let Some(d) = crate::features::cloud_auth::cloud_cwd(s) {
        inv = inv.cwd(d);
    }
    let call = b.run(inv);
    if let Some(p) = s.cloud_postgres.pages.get_mut(&tab) {
        p.call = Some(call);
        p.last_poll = Some(now);
        p.held = false;
    }
    if let Some(sp) = s.cloud_services.pages.get_mut(&tab) {
        sp.last_poll = Some(now);
    }
    if inline {
        changed |= land(s, now);
        if let Some(p) = s.cloud_postgres.pages.get(&tab) {
            tx.wake_after(Duration::from_secs_f64(interval(s, p)));
        }
    }
    changed
}

fn land(s: &mut AppState, now: f64) -> bool {
    let mut done: Vec<(TabId, TargetId, Result<Output, ChctlError>)> = Vec::new();
    for (tab, p) in s.cloud_postgres.pages.iter_mut() {
        if let Some(call) = p.call.as_mut()
            && let Some(r) = call.take()
        {
            p.call = None;
            done.push((*tab, p.target.clone(), r));
        }
    }
    let inline = s.services.runtime_handle().is_none();
    let changed = !done.is_empty();
    for (tab, target, r) in done {
        let TargetId::CloudPostgres { org, id } = &target else {
            continue;
        };
        let scope = Scope::CloudPostgres {
            org: org.clone(),
            id: id.clone(),
        };
        let outcome = r.and_then(|out| {
            let svc: PostgresService = wb_chctl::decode(&out.stdout)?;
            let mut raw = serde_json::from_str::<Value>(&out.stdout).ok();
            if let Some(Value::Object(m)) = raw.as_mut() {
                // `get` never returns credentials; drop them should a newer chctl ever do.
                m.remove("password");
                m.remove("connectionString");
            }
            if let Some(v) = raw.as_mut() {
                Redactor::global().redact_json(v);
            }
            Ok((svc, raw))
        });
        match outcome {
            Ok((svc, raw)) => {
                let targets: Vec<Target> = map::cloud_postgres_get(org, &svc, now)
                    .into_iter()
                    .collect();
                s.inventory.store.apply(Update {
                    scope,
                    targets,
                    at: now,
                });
                if let Some(sp) = s.cloud_services.pages.get_mut(&tab)
                    && !svc.name.is_empty()
                {
                    sp.name.clone_from(&svc.name);
                }
                if let Some(p) = s.cloud_postgres.pages.get_mut(&tab) {
                    p.service = Some(svc);
                    p.raw = raw;
                    p.last_ok = Some(now);
                    p.error = None;
                    p.failures = 0;
                }
            }
            Err(e) if e.code() == Some(NOT_FOUND) => {
                s.inventory.store.apply(Update {
                    scope,
                    targets: Vec::new(),
                    at: now,
                });
                if let Some(sp) = s.cloud_services.pages.get_mut(&tab) {
                    sp.gone = true;
                }
            }
            Err(e) => {
                if inline && let ChctlError::AuthRequired { message, .. } = &e {
                    crate::features::cloud_auth::on_auth_required(s, false, message.clone());
                }
                if let Some(p) = s.cloud_postgres.pages.get_mut(&tab) {
                    p.failures = p.failures.saturating_add(1);
                    p.error = Some((wb_core::inventory::error_code(&e), e.to_string()));
                }
            }
        }
    }
    if changed {
        s.cloud_postgres.changed();
        s.cloud_services.changed();
    }
    changed
}

/// Starts (and lands) the keychain check of each page that hasn't one; a reveal that saved
/// resets it.
fn check_password(s: &mut AppState) -> bool {
    let mut changed = false;
    if s.cloud_postgres.reveal.as_ref().is_some_and(|r| r.saved()) {
        let id = s.cloud_postgres.reveal.as_ref().map(|r| r.target.clone());
        for p in s.cloud_postgres.pages.values_mut() {
            if Some(&p.target) == id.as_ref() && !matches!(p.password, PwCheck::Known(true)) {
                p.password = PwCheck::Known(true);
                changed = true;
            }
        }
    }
    let todo: Vec<(TabId, TargetId)> = s
        .cloud_postgres
        .pages
        .iter()
        .filter(|(_, p)| matches!(p.password, PwCheck::Unknown))
        .map(|(t, p)| (*t, p.target.clone()))
        .collect();
    for (tab, id) in todo {
        let store = super::secret_store(s);
        let check = match s.services.runtime_handle() {
            Some(rt) => {
                let (tx, rx) = mpsc::channel();
                let wake = crate::services::wake(&s.services);
                rt.spawn_blocking(move || {
                    let has = matches!(store.get(&id, SecretKind::Password), Ok(Some(_)));
                    let _ = tx.send(has);
                    wake();
                });
                PwCheck::Checking(rx)
            }
            None => PwCheck::Known(matches!(store.get(&id, SecretKind::Password), Ok(Some(_)))),
        };
        if let Some(p) = s.cloud_postgres.pages.get_mut(&tab) {
            p.password = check;
            changed = true;
        }
    }
    for p in s.cloud_postgres.pages.values_mut() {
        if let PwCheck::Checking(rx) = &p.password
            && let Ok(has) = rx.try_recv()
        {
            p.password = PwCheck::Known(has);
            changed = true;
        }
    }
    changed
}

/// The space under the page's last card: a toast's height and its margin.
pub const TOAST_ROOM: f32 = 96.0;

pub fn view(s: &AppState, tab: TabId, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let Some(p) = s.cloud_postgres.pages.get(&tab) else {
        return col().key("cloud_postgres/page/loading");
    };
    let TargetId::CloudPostgres { org, id } = &p.target else {
        return col();
    };
    let cmd = source::command(&source::get_args(org, id));
    // Bottom room so the last card scrolls clear of the toast tray (FU-12 3).
    let mut out = col()
        .key(page_key(&p.target))
        .w_full()
        .gap(12.0)
        .pb(TOAST_ROOM);
    if let Some((code, message)) = &p.error {
        out = out.child(
            col()
                .key("cloud_postgres/page/error")
                .role("alert")
                .label(format!("Couldn't refresh: {code}"))
                .description(message.clone())
                .w_full()
                .padding(10.0)
                .gap(4.0)
                .radius(8.0)
                .fill(k.c.danger.bg)
                .border(1.0, k.c.danger.border)
                .child(
                    text(format!("Couldn't refresh · {code}"))
                        .font(k.ty.ui_medium)
                        .color(k.c.danger.fg),
                )
                .child(
                    text(message.clone())
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .wrap(),
                ),
        );
    }
    out = out.child(action_bar(s, p, vcx));
    // Read-only: why the header's writes are greyed, and the fix (FU-18 30, FU-08 4).
    if super::can_write(s).is_err() {
        out = out.child(crate::features::cloud_lifecycle::actions::use_key_note(
            vcx,
            "cloud_postgres/page/use-key",
        ));
    }
    if let Some(n) = s.cloud_postgres.notes.get(&p.target.key()) {
        out = out.child(
            col()
                .key("cloud_postgres/page/note")
                .role("status")
                .label(n.clone())
                .w_full()
                .padding(10.0)
                .radius(8.0)
                .fill(k.c.layer_02)
                .border(1.0, k.c.border_muted)
                .child(
                    code_text(n)
                        .font(k.ty.ui)
                        .color(k.c.text_base)
                        .wrap()
                        .a11y_hidden(),
                ),
        );
    }
    let Some(svc) = &p.service else {
        return out
            .child(
                row()
                    .key("cloud_postgres/page/loading")
                    .role("status")
                    .label("Loading the service")
                    .gap(8.0)
                    .center_y()
                    .child(Spinner::new().size(14.0).build(k))
                    .child(
                        text("Loading…")
                            .font(k.ty.ui)
                            .color(k.c.text_muted)
                            .a11y_hidden(),
                    ),
            )
            .child(command_card(vcx, &cmd));
    };
    // The header's pill says the state: no repeated "State" line (FU-18 31).
    let mut st = vec![kv(
        vcx,
        "Version",
        svc.postgres_version
            .as_deref()
            .map_or("—".to_owned(), |v| format!("Postgres {v}")),
    )];
    st.push(kv(vcx, "Size", or_dash(svc.size.as_deref())));
    st.push(kv(
        vcx,
        "Storage",
        svc.storage_size
            .map_or("—".to_owned(), |g| format!("{g} GiB")),
    ));
    st.push(kv(vcx, "HA", or_dash(svc.ha_type.as_deref())));
    st.push(kv(
        vcx,
        "Role",
        match svc.is_primary {
            Some(false) => "read replica",
            Some(true) => "primary",
            None => "not reported",
        },
    ));
    if svc.is_primary != Some(false) {
        st.push(kv(vcx, "Replicas", replicas_line(s, &p.target)));
    }
    if let Some(at) = &svc.created_at {
        st.push(kv(vcx, "Created", created_line(at)));
    }
    if let Some(at) = p.last_ok {
        st.push(kv(vcx, "Refreshed", age(s.cloud_postgres.now - at)));
    }
    let status_card = card(vcx, "cloud_postgres/page/status", "Status", st);
    let location = card(
        vcx,
        "cloud_postgres/page/location",
        "Location",
        vec![
            kv(vcx, "Provider", or_dash(Some(&svc.provider))),
            kv(vcx, "Region", or_dash(Some(&svc.region))),
        ],
    );
    let restore = card(
        vcx,
        "cloud_postgres/page/restore",
        "Restore",
        vec![match &svc.earliest_restore_time {
            Some(at) => kv(vcx, "Earliest point", created_line(at)),
            None => line(
                vcx,
                "No restore point yet (the first backup hasn't completed)",
            ),
        }],
    );
    out.child(pair(status_card, location))
        .child(connection(s, p, svc, tab, vcx))
        .child(access(svc, vcx))
        .child(pair(restore, tags(svc, vcx)))
        .child(raw(p, tab, vcx))
        .child(command_card(vcx, &cmd))
}

/// The primary's read replicas (FU-18 31): the ones linked to it, else the org's unlinked
/// replicas, said as such (chctl doesn't name a replica's primary).
fn replicas_line(s: &AppState, primary: &TargetId) -> String {
    let TargetId::CloudPostgres { org, id } = primary else {
        return "—".to_owned();
    };
    let list = super::rows::ordered(s.inventory.store.iter(), org, &s.cloud_postgres.replica_of);
    let linked: Vec<&str> = list
        .iter()
        .filter(|(_, t)| match &t.id {
            TargetId::CloudPostgres { id: r, .. } => s.cloud_postgres.replica_of.get(r) == Some(id),
            _ => false,
        })
        .map(|(_, t)| t.display_name.as_str())
        .collect();
    if !linked.is_empty() {
        return linked.join(", ");
    }
    let unlinked: Vec<&str> = list
        .iter()
        .filter(|(place, _)| *place == super::rows::Place::Unlinked)
        .map(|(_, t)| t.display_name.as_str())
        .collect();
    if unlinked.is_empty() {
        "none".to_owned()
    } else {
        format!("{} (not linked)", unlinked.join(", "))
    }
}

fn command_card(vcx: &ViewCtx<'_>, cmd: &str) -> El {
    col()
        .key("cloud_postgres/page/command")
        .role("group")
        .label(format!("$ {cmd}"))
        .w_full()
        .child(shell::command_card(
            vcx.th.kit,
            cmd,
            "cloud_postgres/page/command/copy",
        ))
}

fn action_bar(s: &AppState, p: &PgPage, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let mut bar = row()
        .key("cloud_postgres/page/actions")
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            text("Postgres (Beta)")
                .font(k.ty.small_medium)
                .color(k.c.text_muted),
        )
        .child(spacer());
    if actions::job_running(s, &p.target) {
        bar = bar.child(
            text("A job is in progress")
                .font(k.ty.small)
                .color(k.c.text_muted),
        );
    }
    // No header actions until the first `get` lands, as on the ClickHouse page (FU-18 31).
    if p.service.is_some() {
        for b in actions::buttons(s, &p.target, "cloud_postgres", vcx) {
            bar = bar.child(b);
        }
    }
    bar
}

fn connection(
    s: &AppState,
    p: &PgPage,
    svc: &PostgresService,
    tab: TabId,
    vcx: &ViewCtx<'_>,
) -> El {
    let k = vcx.th.kit;
    let host = svc.hostname.clone().unwrap_or_default();
    let user = svc
        .username
        .clone()
        .unwrap_or_else(|| "postgres".to_owned());
    let mut lines = vec![
        kv_with(
            vcx,
            "Host",
            or_dash(Some(&host)),
            (!host.is_empty()).then(|| {
                copy_button(
                    vcx,
                    "cloud_postgres/page/connection/copy-host".into(),
                    "host",
                    host.clone(),
                )
            }),
        ),
        kv_with(
            vcx,
            "Port",
            map::PG_PORT.to_string(),
            Some(copy_button(
                vcx,
                "cloud_postgres/page/connection/copy-port".into(),
                "port",
                map::PG_PORT.to_string(),
            )),
        ),
        kv_with(
            vcx,
            "Database",
            DATABASE,
            Some(copy_button(
                vcx,
                "cloud_postgres/page/connection/copy-database".into(),
                "database",
                DATABASE.to_owned(),
            )),
        ),
        kv_with(
            vcx,
            "User",
            user.clone(),
            Some(copy_button(
                vcx,
                "cloud_postgres/page/connection/copy-user".into(),
                "username",
                user,
            )),
        ),
        kv(vcx, "TLS", "required"),
    ];
    match p.password {
        PwCheck::Known(true) => lines.push(kv(vcx, "Password", "saved in the keychain")),
        PwCheck::Known(false) => {
            let target = p.target.clone();
            let why = actions::enabled_for(s, actions::Verb::ResetPassword, &target).err();
            let mut link = Button::new("Reset password…")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .disabled(why.is_some());
            if let Some(w) = why {
                link = link.help(w);
            }
            lines.push(
                // The button follows its line, not the card's right edge, where the toast
                // tray sits over the page (FU-12 3).
                row()
                    .key("cloud_postgres/page/reset-link")
                    .w_full()
                    .flex_wrap()
                    .gap(8.0)
                    .center_y()
                    .child(
                        code_text("No saved password: `get` never returns one.")
                            .font(k.ty.ui)
                            .color(k.c.text_muted)
                            .shrink()
                            .wrap(),
                    )
                    .child(
                        link.on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                            actions::run_for(s, actions::Verb::ResetPassword, &target);
                            tx.wake_after(Duration::ZERO);
                        })
                        .build(k),
                    ),
            );
        }
        _ => {}
    }
    let _ = tab;
    card(vcx, "cloud_postgres/page/connection", "Connection", lines).w_full()
}

/// `text` with each `backticked` run drawn in mono, the backticks dropped (FU-08: no literal
/// backticks on screen).
pub fn code_text(s: &str) -> El {
    let mut out = String::new();
    let mut spans = Vec::new();
    for (i, part) in s.split('`').enumerate() {
        let start = out.len();
        out.push_str(part);
        if i % 2 == 1 && !part.is_empty() {
            spans.push(rune::Span::new(start, out.len()).mono());
        }
    }
    text(out).spans(spans)
}
