//! Cloud access section (`project-home/cloud-access`) and Cloud access classification.
//!
//! Covers:
//! - Classifying a project's Cloud access (`Local only` / `Cloud · read-only` / `Cloud · read/write`)
//!   from `cloud_auth::org_pin::read_local_context_org_id` and `s.cloud_auth`.
//! - Showing and updating the project's pinned Cloud organization via `cloud use`.
//! - Showing the active credential state (`OAuth read-only`, `Project API key read/write`,
//!   `Signed out`) and OAuth / sign-up entry points when signed out.
//! - Pasting a `.env` snippet or `KEY:SECRET` pair via `cloud_auth::parse_key_paste` and saving it
//!   to this project via `cloud_auth::api_key::direct_api_key_login_invocation` (D-19: scoped to
//!   this project only, never falling back to global OAuth).

use std::path::Path;
use std::time::Duration;

use rune::{El, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, TextInput};
use wb_chctl::models::cloud_auth::{AuthScope, AuthState, LoginReport, Whoami, trailing_json};
use wb_chctl::models::cloud_use::CloudUse;
use wb_chctl::{ChctlError, Secret};
use wb_core::RefreshKind;
use wb_core::projects::ProjectId;

use super::{Feedback, ProjectPage, effective_org_id, org_display_name, pinned_org_id};
use crate::feature::ViewCtx;
use crate::features::cloud_auth::api_key::direct_api_key_login_invocation;
use crate::features::cloud_auth::state::Reason;
use crate::features::cloud_auth::{self, chip, key_dialog, org_pin, parse_key_paste, status};
use crate::features::cloud_services::orgs;
use crate::features::fleet::cards::part;
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::state::AppState;
use crate::theme::{self, StatusHue};

/// Explicit D-19 note explaining project API key scoping and lack of OAuth fallback.
pub const D19_SCOPING_NOTE: &str = "Project API keys are saved in this project's \
    .clickhouse/credentials.json and scoped only to this project. ClickHouse CLI will not fall \
    back to global OAuth if the key lacks read permissions.";

/// High-level Cloud access state for a project, shown in the Project Home header pill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloudAccessLevel {
    LocalOnly,
    CloudReadOnly,
    CloudReadWrite,
}

impl CloudAccessLevel {
    pub fn label(self) -> &'static str {
        match self {
            CloudAccessLevel::LocalOnly => "Local only",
            CloudAccessLevel::CloudReadOnly => "Cloud · read-only",
            CloudAccessLevel::CloudReadWrite => "Cloud · read/write",
        }
    }

    pub fn hue(self) -> StatusHue {
        match self {
            CloudAccessLevel::LocalOnly => StatusHue::Stopped,
            CloudAccessLevel::CloudReadOnly => StatusHue::Transition,
            CloudAccessLevel::CloudReadWrite => StatusHue::Running,
        }
    }
}

/// Classifies a project's Cloud access from its pinned/active organization and `s.cloud_auth`.
pub fn classify_cloud_access(s: &AppState, project_path: &Path) -> CloudAccessLevel {
    let Some(AuthState::Active(active)) = s.cloud_auth.state() else {
        return CloudAccessLevel::LocalOnly;
    };
    match active.scope {
        AuthScope::ReadWrite => CloudAccessLevel::CloudReadWrite,
        AuthScope::ReadOnly | AuthScope::Unknown(_) => {
            if effective_org_id(s, project_path).is_some() {
                CloudAccessLevel::CloudReadOnly
            } else {
                CloudAccessLevel::LocalOnly
            }
        }
    }
}

/// Human-readable credential state label for the Cloud access panel.
pub fn credential_state_label(s: &AppState) -> &'static str {
    if s.cloud_auth.failure().is_some() {
        return "Couldn't check credentials";
    }
    match s.cloud_auth.state() {
        Some(AuthState::Active(a)) => match a.scope {
            AuthScope::ReadWrite => "Project API key read/write",
            AuthScope::ReadOnly => "OAuth read-only",
            AuthScope::Unknown(_) => "Signed in",
        },
        Some(AuthState::NeedsSignIn { .. }) => "Sign in again",
        Some(AuthState::LoginRequired { .. }) => "Sign-in required",
        Some(AuthState::SignedOut) | None => "Signed out",
    }
}

/// Validates pasted `.env` or `KEY:SECRET` text via `cloud_auth::parse_key_paste`.
pub fn validate_paste(input: &str) -> Result<(String, Secret), String> {
    if input.trim().is_empty() {
        return Err(
            "Paste a .env snippet (CLICKHOUSE_CLOUD_API_KEY / CLICKHOUSE_CLOUD_API_SECRET) or \
             KEY:SECRET pair first."
                .to_owned(),
        );
    }
    parse_key_paste(input).ok_or_else(|| {
        "Could not parse both an API key and secret. Expected CLICKHOUSE_CLOUD_API_KEY + \
         CLICKHOUSE_CLOUD_API_SECRET or KEY:SECRET."
            .to_owned()
    })
}

/// Starts `clickhousectl cloud use --org-id <org_id> --json` scoped to `project_path`.
pub fn pin_org(s: &mut AppState, pid: &ProjectId, project_path: &Path, org_id: &str) {
    if s.project_home.org_pin_call.is_some() {
        return;
    }
    if let Some(other) = s
        .projects
        .projects
        .project_for_org(org_id)
        .filter(|p| &p.id != pid)
    {
        let msg = format!(
            "Organization {} is already attached to project {}.",
            org_display_name(s, org_id),
            other.name
        );
        if let Some(page) = s.project_home.page_mut(pid) {
            page.feedback = Some(Feedback::Error(msg));
        }
        s.project_home.changed();
        return;
    }
    let Some(b) = status::backend(s) else {
        if let Some(page) = s.project_home.page_mut(pid) {
            page.feedback = Some(Feedback::Error("clickhousectl isn't available yet.".into()));
        }
        s.project_home.changed();
        return;
    };
    let inv = org_pin::pin_org_invocation(project_path, org_id);
    let call = b.run(inv);
    s.project_home.org_pin_call = Some((pid.clone(), Some(org_id.to_owned()), call));
    s.project_home.changed();
    land_org_pin(s);
}

/// Starts `clickhousectl cloud use --clear --json` scoped to `project_path`.
pub fn clear_pin(s: &mut AppState, pid: &ProjectId, project_path: &Path) {
    if s.project_home.org_pin_call.is_some() {
        return;
    }
    let Some(b) = status::backend(s) else {
        if let Some(page) = s.project_home.page_mut(pid) {
            page.feedback = Some(Feedback::Error("clickhousectl isn't available yet.".into()));
        }
        s.project_home.changed();
        return;
    };
    let inv = org_pin::clear_pin_invocation(project_path);
    let call = b.run(inv);
    s.project_home.org_pin_call = Some((pid.clone(), None, call));
    s.project_home.changed();
    land_org_pin(s);
}

/// Lands an in-flight `cloud use` pin/clear invocation.
pub fn land_org_pin(s: &mut AppState) -> bool {
    let Some((_, _, call)) = s.project_home.org_pin_call.as_mut() else {
        return false;
    };
    let Some(result) = call.take() else {
        return false;
    };
    let Some((pid, requested, _)) = s.project_home.org_pin_call.take() else {
        return false;
    };
    match result {
        Ok(out) => {
            let parsed = wb_chctl::decode::<CloudUse>(&out.stdout).ok();
            let resolved_org = parsed
                .as_ref()
                .and_then(|u| u.org.as_ref().map(|o| o.id.clone()))
                .or(requested);
            let msg = match &resolved_org {
                Some(org_id) => {
                    let name = org_display_name(s, org_id);
                    if s.projects.projects.get(&pid).is_some() {
                        let _ = s.projects.projects.detach_cloud_org(&pid);
                        let _ = s.projects.projects.attach_cloud_org(&pid, org_id);
                        s.sidebar_v2.collapsed.remove(&pid);
                        s.sidebar_v2.changed();
                        crate::persist::save_workspace(s);
                    }
                    s.inventory.set_expanded(org_id, true);
                    s.inventory.set_active_org(org_id);
                    s.inventory
                        .scheduler
                        .refresh_now(&RefreshKind::CloudServices {
                            org: org_id.clone(),
                        });
                    s.inventory
                        .scheduler
                        .refresh_now(&RefreshKind::CloudPostgres {
                            org: org_id.clone(),
                        });
                    format!("Pinned Cloud organization {name}")
                }
                None => {
                    if s.projects.projects.get(&pid).is_some() {
                        let _ = s.projects.projects.detach_cloud_org(&pid);
                        s.sidebar_v2.changed();
                        crate::persist::save_workspace(s);
                    }
                    "Cleared pinned Cloud organization".to_owned()
                }
            };
            if let Some(page) = s.project_home.page_mut(&pid) {
                page.pinned_org_cache = Some(resolved_org);
                page.feedback = Some(Feedback::Success(msg.clone()));
            }
            s.project_home.toast_seq += 1;
            let seq = s.project_home.toast_seq;
            s.toasts.push(ToastSpec {
                key: format!("project_home-pin-{seq}"),
                title: msg,
                body: None,
                kind: ToastKind::Success,
                action: None,
            });
        }
        Err(ChctlError::AuthRequired { message, .. }) => {
            cloud_auth::on_auth_required(s, true, message.clone());
            if let Some(page) = s.project_home.page_mut(&pid) {
                page.feedback = Some(Feedback::Error(message));
            }
        }
        Err(e) => {
            if let Some(page) = s.project_home.page_mut(&pid) {
                page.feedback = Some(Feedback::Error(e.to_string()));
            }
        }
    }
    s.project_home.changed();
    true
}

/// Validates the paste box, wipes the raw secret from the draft, and saves the API key for this
/// project via `cloud_auth::api_key::direct_api_key_login_invocation`.
pub fn submit_key_paste(s: &mut AppState, pid: &ProjectId, project_path: &Path) {
    if s.project_home.key_save_call.is_some() {
        return;
    }
    let raw = s
        .project_home
        .pages
        .get(pid)
        .map(|p| p.paste_draft.text.clone())
        .unwrap_or_default();
    let (key, secret) = match validate_paste(&raw) {
        Ok(pair) => pair,
        Err(msg) => {
            if let Some(page) = s.project_home.page_mut(pid) {
                page.paste_status = Some(Feedback::Error(msg));
            }
            s.project_home.changed();
            return;
        }
    };
    let Some(b) = status::backend(s) else {
        if let Some(page) = s.project_home.page_mut(pid) {
            page.paste_status = Some(Feedback::Error("clickhousectl isn't available yet.".into()));
        }
        s.project_home.changed();
        return;
    };
    // Wipe the raw secret from the input field before starting the command.
    if let Some(page) = s.project_home.page_mut(pid) {
        page.paste_draft = TextEdit::new("").secure();
        page.paste_status = Some(Feedback::Info(format!("Saving API key {key}…")));
    }
    let inv = direct_api_key_login_invocation(&key, &secret, Some(project_path));
    let call = b.run(inv);
    s.project_home.key_save_call = Some((pid.clone(), call));
    s.project_home.changed();
    land_key_save(s);
}

/// Lands an in-flight direct API-key login invocation.
pub fn land_key_save(s: &mut AppState) -> bool {
    let Some((_, call)) = s.project_home.key_save_call.as_mut() else {
        return false;
    };
    let Some(result) = call.take() else {
        return false;
    };
    let Some((pid, _)) = s.project_home.key_save_call.take() else {
        return false;
    };
    match result {
        Ok(out) => {
            let report = trailing_json(&out.stdout)
                .and_then(|v| serde_json::from_value::<LoginReport>(v).ok());
            match report {
                Some(r) if r.verified() => {
                    let name = match &r.identity {
                        Some(Whoami::ApiKey(k)) => k.name.clone(),
                        _ => None,
                    }
                    .unwrap_or_else(|| "API key".to_owned());
                    let msg = format!("Saved {name} for this project (read/write).");
                    if let Some(page) = s.project_home.page_mut(&pid) {
                        page.paste_status = Some(Feedback::Success(msg.clone()));
                    }
                    s.toasts.push(ToastSpec {
                        key: "cloud_auth-key-saved".to_owned(),
                        title: "Signed in with an API key".to_owned(),
                        body: Some(msg),
                        kind: ToastKind::Success,
                        action: None,
                    });
                    status::request(s, Reason::Login);
                }
                Some(r) => {
                    let warning = r
                        .warning
                        .unwrap_or_else(|| "API key saved, could not verify offline.".to_owned());
                    if let Some(page) = s.project_home.page_mut(&pid) {
                        page.paste_status = Some(Feedback::Info(warning.clone()));
                    }
                    s.toasts.push(ToastSpec {
                        key: "cloud_auth-key-saved".to_owned(),
                        title: "API key saved, not verified".to_owned(),
                        body: Some(warning),
                        kind: ToastKind::Info,
                        action: None,
                    });
                    status::request(s, Reason::Login);
                }
                None => {
                    if let Some(page) = s.project_home.page_mut(&pid) {
                        page.paste_status = Some(Feedback::Error(
                            "clickhousectl printed no login report.".to_owned(),
                        ));
                    }
                }
            }
        }
        Err(ChctlError::AuthRequired { message, .. }) => {
            if let Some(page) = s.project_home.page_mut(&pid) {
                page.paste_status = Some(Feedback::Error(format!(
                    "The API rejected this key. Nothing was saved: {}",
                    message.trim()
                )));
            }
        }
        Err(e) => {
            if let Some(page) = s.project_home.page_mut(&pid) {
                page.paste_status = Some(Feedback::Error(e.to_string()));
            }
        }
    }
    s.project_home.changed();
    true
}

/// Renders the `Cloud access` section of the Project Home tab.
pub fn view(s: &AppState, pid: &ProjectId, page: &ProjectPage, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    col()
        .key("project-home/cloud-access")
        .w_full()
        .gap(16.0)
        .child(credentials_card(s, page, vcx))
        .child(org_pin_card(s, pid, page, vcx))
        .child(api_key_card(s, pid, page, k))
}

fn section_card(k: &Kit, key: &'static str, title: &str) -> El {
    col()
        .key(key)
        .role("group")
        .label(title.to_owned())
        .w_full()
        .padding(14.0)
        .gap(10.0)
        .radius(k.radius.lg)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(
            text(title.to_owned())
                .role("heading")
                .font(k.ty.ui_medium)
                .color(k.c.text_strong),
        )
}

fn credentials_card(s: &AppState, page: &ProjectPage, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let level = classify_cloud_access(s, &page.path);
    let state_label = credential_state_label(s);
    let signed_out = s.cloud_auth.needs_sign_in() || s.cloud_auth.state().is_none();

    let mut card = section_card(k, "project-home/cloud-access/credentials", "Credentials").child(
        row()
            .key("project-home/cloud-access/credential-state")
            .w_full()
            .gap(8.0)
            .center_y()
            .child(theme::status_dot(vcx.th.t, level.hue(), false))
            .child(
                text(state_label)
                    .font(k.ty.ui_medium)
                    .color(k.c.text_strong),
            ),
    );

    if let Some(AuthState::Active(active)) = s.cloud_auth.state() {
        let src_line = chip::stored(s, &active.source);
        card = card.child(text(src_line).font(k.ty.small).color(k.c.text_muted).wrap());
        if let Some(identity) = &active.identity {
            let who = match identity {
                Whoami::User(u) => u
                    .email
                    .clone()
                    .or_else(|| u.name.clone())
                    .unwrap_or_default(),
                Whoami::ApiKey(a) => a
                    .name
                    .clone()
                    .or_else(|| a.key_id.clone())
                    .unwrap_or_default(),
                Whoami::Other(_) => String::new(),
            };
            if !who.is_empty() {
                card = card.child(
                    text(format!("Signed in as {who}"))
                        .font(k.ty.small)
                        .color(k.c.text_faint),
                );
            }
        }
    }

    if signed_out {
        let prompt = row()
            .w_full()
            .gap(8.0)
            .center_y()
            .flex_wrap()
            .child(
                text(
                    "Sign in or create a ClickHouse Cloud account from the Cloud menu in the top \
                     right.",
                )
                .font(k.ty.small)
                .color(k.c.text_muted)
                .wrap()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
            )
            .child(
                Button::new("Open Cloud menu")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                        cloud_auth::open_popover(s);
                        tx.wake_after(Duration::ZERO);
                    })
                    .build(k)
                    .key("project-home/cloud-access/open-auth"),
            );
        card = card.child(prompt);
    }

    card
}

fn org_pin_card(s: &AppState, pid: &ProjectId, page: &ProjectPage, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let pinned = pinned_org_id(s, &page.path);
    let active_fallback = s.inventory.active_org().map(str::to_owned);
    let busy = s.project_home.org_pin_call.is_some();

    let summary = match (&pinned, &active_fallback) {
        (Some(id), _) => format!(
            "Pinned organization: {} ({id}) via .clickhouse/context.json",
            org_display_name(s, id)
        ),
        (None, Some(id)) => format!(
            "No organization pinned in this folder (falling back to active org: {} · {id})",
            org_display_name(s, id)
        ),
        (None, None) => "No Cloud organization pinned to this project.".to_owned(),
    };

    let mut summary_row = row().w_full().gap(8.0).center_y().flex_wrap().child(
        text(summary)
            .key("project-home/cloud-access/pinned-org")
            .font(k.ty.ui)
            .color(k.c.text_base)
            .wrap()
            .grow(1.0)
            .shrink()
            .min_w(0.0),
    );
    if pinned.is_some() {
        let pid_c = pid.clone();
        let path_c = page.path.clone();
        summary_row = summary_row.child(
            Button::new("Clear pin")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .disabled(busy)
                .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                    clear_pin(s, &pid_c, &path_c);
                    tx.wake_after(Duration::ZERO);
                })
                .build(k)
                .key("project-home/cloud-access/clear-pin"),
        );
    }

    let mut card = section_card(
        k,
        "project-home/cloud-access/org-pin",
        "Pinned Cloud organization",
    )
    .child(summary_row);

    let available = orgs::sorted(&s.inventory);
    if available.is_empty() {
        let mut empty_row = row().w_full().gap(8.0).center_y().flex_wrap().child(
            text(if s.cloud_auth.signed_in() {
                "No ClickHouse Cloud organizations found for this account."
            } else {
                "Sign in from the Cloud menu (top right) to attach an organization to this project."
            })
            .font(k.ty.small)
            .color(k.c.text_muted)
            .wrap()
            .grow(1.0)
            .shrink()
            .min_w(0.0),
        );
        if !s.cloud_auth.signed_in() {
            empty_row = empty_row.child(
                Button::new("Open Cloud menu")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                        cloud_auth::open_popover(s);
                        tx.wake_after(Duration::ZERO);
                    })
                    .build(k)
                    .key("project-home/cloud-access/org-pin/open-auth"),
            );
        }
        card = card.child(empty_row);
    } else {
        let mut list = col()
            .key("project-home/cloud-access/org-list")
            .role("list")
            .label("Available Cloud organizations")
            .w_full()
            .gap(4.0);
        for o in available {
            let is_pinned = pinned.as_deref() == Some(o.id.as_str());
            let oid = o.id.clone();
            let oid_key = part(&o.id);
            let name = if o.name.is_empty() {
                o.id.clone()
            } else {
                o.name.clone()
            };
            let mut r = row()
                .key(format!("project-home/cloud-access/org/{oid_key}"))
                .role("listitem")
                .label(name.clone())
                .w_full()
                .px(8.0)
                .py(6.0)
                .gap(8.0)
                .center_y()
                .radius(k.radius.md)
                .fill(k.c.layer_02)
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(2.0)
                        .child(text(name).font(k.ty.ui_medium).color(k.c.text_strong))
                        .child(text(o.id.clone()).font(k.ty.mono).color(k.c.text_faint)),
                );
            let owned_by_other = s
                .projects
                .projects
                .project_for_org(&o.id)
                .filter(|other| &other.id != pid);
            if is_pinned {
                r = r.child(
                    row()
                        .key(format!("project-home/cloud-access/org/{oid_key}/pinned"))
                        .h(20.0)
                        .px(8.0)
                        .center()
                        .radius(10.0)
                        .fill(k.c.success.bg)
                        .border(1.0, k.c.success.border)
                        .child(text("Pinned").font(k.ty.small_medium).color(k.c.success.fg)),
                );
            } else if let Some(other) = owned_by_other {
                r = r.child(
                    text(format!("In {}", other.name))
                        .key(format!("project-home/cloud-access/org/{oid_key}/assigned"))
                        .font(k.ty.small)
                        .color(k.c.text_faint),
                );
            } else {
                let pid_c = pid.clone();
                let path_c = page.path.clone();
                r = r.child(
                    Button::new("Pin to project")
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Small)
                        .disabled(busy)
                        .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                            pin_org(s, &pid_c, &path_c, &oid);
                            tx.wake_after(Duration::ZERO);
                        })
                        .build(k)
                        .key(format!("project-home/cloud-access/pin/{oid_key}")),
                );
            }
            list = list.child(r);
        }
        card = card.child(list);
    }

    if let Some(fb) = &page.feedback {
        card = card.child(feedback_banner(
            k,
            "project-home/cloud-access/org-feedback",
            fb,
        ));
    }

    card
}

fn api_key_card(s: &AppState, pid: &ProjectId, page: &ProjectPage, k: &Kit) -> El {
    let busy = s.project_home.key_save_call.is_some();
    let pid_edit = pid.clone();
    let pid_submit = pid.clone();
    let path_submit = page.path.clone();
    let pid_save = pid.clone();
    let path_save = page.path.clone();
    let pid_clear = pid.clone();

    let input = TextInput::new(&page.paste_draft)
        .label("API key or .env paste")
        .placeholder("Paste .env (CLICKHOUSE_CLOUD_API_KEY=…) or KEY:SECRET")
        .width(None)
        .on_edit(move |s: &mut AppState| {
            if let Some(p) = s.project_home.pages.get_mut(&pid_edit) {
                &mut p.paste_draft
            } else {
                &mut s.project_home.scratch
            }
        })
        .on_submit(move |s: &mut AppState, tx: &mut Tx| {
            submit_key_paste(s, &pid_submit, &path_submit);
            tx.wake_after(Duration::ZERO);
        })
        .build(k)
        .w_full()
        .key("project-home/cloud-access/paste-input");

    let mut card = section_card(
        k,
        "project-home/cloud-access/api-key",
        "Project API key (.env or KEY:SECRET)",
    )
    .child(
        col()
            .key("project-home/cloud-access/d19-note")
            .w_full()
            .padding(10.0)
            .radius(k.radius.md)
            .fill(k.c.layer_02)
            .border(1.0, k.c.border_muted)
            .child(
                text(D19_SCOPING_NOTE)
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .wrap(),
            ),
    )
    .child(input);

    if !page.paste_draft.text.trim().is_empty() {
        let preview = match validate_paste(&page.paste_draft.text) {
            Ok((key_id, _)) => format!("Detected API key {key_id} (secret hidden)"),
            Err(_) => "Waiting for both CLICKHOUSE_CLOUD_API_KEY and CLICKHOUSE_CLOUD_API_SECRET \
                 (or KEY:SECRET)"
                .to_owned(),
        };
        card = card.child(
            text(preview)
                .key("project-home/cloud-access/paste-preview")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .wrap(),
        );
    }

    let actions = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(
            Button::new(if busy { "Saving…" } else { "Save API key" })
                .variant(ButtonVariant::Submit)
                .control_size(ControlSize::Small)
                .disabled(busy)
                .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                    submit_key_paste(s, &pid_save, &path_save);
                    tx.wake_after(Duration::ZERO);
                })
                .build(k)
                .key("project-home/cloud-access/paste-save"),
        )
        .child(
            Button::new("Clear")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .disabled(busy)
                .on_press(move |s: &mut AppState| {
                    if let Some(p) = s.project_home.page_mut(&pid_clear) {
                        p.paste_draft = TextEdit::new("").secure();
                        p.paste_status = None;
                    }
                    s.project_home.changed();
                })
                .build(k)
                .key("project-home/cloud-access/paste-clear"),
        )
        .child(el().grow(1.0).min_w(0.0))
        .child(
            Button::new("Use key dialog…")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                    key_dialog::open(s);
                    tx.wake_after(Duration::ZERO);
                })
                .build(k)
                .key("project-home/cloud-access/key-dialog"),
        );

    card = card.child(actions);

    if let Some(status_msg) = &page.paste_status {
        card = card.child(feedback_banner(
            k,
            "project-home/cloud-access/paste-status",
            status_msg,
        ));
    }

    card
}

fn feedback_banner(k: &Kit, key: &'static str, fb: &Feedback) -> El {
    let (role, bg, border, fg) = match fb {
        Feedback::Error(_) => ("alert", k.c.danger.bg, k.c.danger.border, k.c.danger.fg),
        Feedback::Success(_) => ("status", k.c.success.bg, k.c.success.border, k.c.success.fg),
        Feedback::Info(_) => ("status", k.c.info.bg, k.c.info.border, k.c.info.fg),
    };
    col()
        .key(key)
        .role(role)
        .label(fb.text().to_owned())
        .w_full()
        .padding(8.0)
        .radius(k.radius.md)
        .fill(bg)
        .border(1.0, border)
        .child(
            text(fb.text().to_owned())
                .font(k.ty.small)
                .color(fg)
                .wrap()
                .a11y_hidden(),
        )
}
