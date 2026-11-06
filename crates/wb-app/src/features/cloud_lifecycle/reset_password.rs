//! Reset password: confirm ("Existing connections that use the old password will fail to
//! authenticate.", simple, typed for prod), then a direct mutating `cloud service reset-password
//! <id> --org-id <org> --json` (not a job: its output is needed and there is nothing to poll;
//! 60 s). The `{ password }` answer opens WB-018's `secret_reveal`, whose Save replaces the
//! target's keychain entry ("Replace saved password" when there is one). `--new-password-hash`
//! is never used.
//!
//! Failures: `resource_not_found` removes the service; `timeout`/`transport` (or a timed-out
//! run) may have reset it, so the toast says the old password may have stopped working; exit 4
//! goes to WB-016; any other envelope is a failure toast with its message. Nothing is retried.

use std::time::Duration;

use wb_chctl::models::cloud_service_ops::PasswordReset;
use wb_chctl::{ChctlError, Invocation};
use wb_core::{Confirmation, Target};

use super::jobs::{self, Lifecycle};
use super::{Resetting, ask, display, ids};
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::state::AppState;
use crate::widgets::secret_reveal::{SecretReveal, cloud_username};

pub const WARNING: &str =
    "Existing connections that use the old password will fail to authenticate.";
pub const MAYBE_RESET: &str = "The reset may have gone through, so the old password may no longer \
     work. Reset again to get a password you can use.";

/// `cloud service reset-password <id> --org-id <org> --json`.
pub fn reset_args(org: &str, id: &str) -> Vec<String> {
    jobs::args("reset-password", org, id, &[])
}

/// Asks, then resets `t`'s password.
pub fn request(s: &mut AppState, t: &Target) {
    let Some((org, id)) = ids(&t.id) else {
        return;
    };
    let args = reset_args(org, id);
    let title = format!("Reset the password of {}?", t.display_name);
    let t2 = t.clone();
    ask(
        s,
        Lifecycle::ResetPassword,
        t,
        Confirmation::Simple,
        (
            title,
            vec![WARNING.to_owned()],
            vec![display(&args)],
            "Reset password",
        ),
        move |s| run(s, &t2, args),
    );
}

fn username(t: &Target) -> String {
    t.endpoints
        .iter()
        .find(|e| e.protocol == wb_core::Protocol::Https)
        .and_then(|e| e.username.clone())
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| "default".to_owned())
}

fn run(s: &mut AppState, t: &Target, args: Vec<String>) {
    let Some(b) = crate::features::cloud_create::job::backend(s) else {
        return;
    };
    let mut inv = Invocation::new(args)
        .mutating()
        .timeout(Duration::from_secs(jobs::ONE_CALL_SECS))
        .label(format!("Reset password {}", t.display_name));
    inv.target = Some(t.id.key());
    if let Some(d) = crate::features::cloud_auth::cloud_cwd(s) {
        inv = inv.cwd(d);
    }
    s.cloud_lifecycle.resetting = Some(Resetting {
        target: t.id.clone(),
        name: t.display_name.clone(),
        username: username(t),
        call: b.run(inv),
    });
    s.cloud_lifecycle.changed();
}

fn toast(s: &mut AppState, kind: ToastKind, title: String, body: Option<String>) {
    s.toasts.push(ToastSpec {
        key: "cloud_lifecycle-reset".to_owned(),
        title,
        body,
        kind,
        action: None,
    });
}

/// Lands the reset. True when it did.
pub fn land(s: &mut AppState) -> bool {
    let Some(r) = s.cloud_lifecycle.resetting.as_mut() else {
        return false;
    };
    let Some(result) = r.call.take() else {
        return false;
    };
    let Some(r) = s.cloud_lifecycle.resetting.take() else {
        return false;
    };
    let name = r.name.clone();
    match result {
        Ok(out) => match wb_chctl::decode::<PasswordReset>(&out.stdout) {
            Ok(PasswordReset {
                password: Some(pw), ..
            }) => {
                let store = crate::features::cloud_create::secret_store(s);
                let username = s
                    .cloud_services
                    .pages
                    .values()
                    .find(|p| p.target == r.target)
                    .and_then(|p| p.service.as_ref())
                    .map_or(r.username.clone(), |svc| cloud_username(&svc.endpoints));
                s.cloud_lifecycle.reveal = Some(SecretReveal::new(
                    r.target.clone(),
                    name,
                    username,
                    pw,
                    store,
                ));
                super::check_replace(s, &r.target);
            }
            Ok(_) => toast(
                s,
                ToastKind::Failure,
                format!("{name}: no password was returned"),
                Some(MAYBE_RESET.to_owned()),
            ),
            Err(_) => toast(
                s,
                ToastKind::Unknown,
                format!("Couldn't read the reset of {name}"),
                Some(MAYBE_RESET.to_owned()),
            ),
        },
        Err(e) => failed(s, &r, &e),
    }
    true
}

fn failed(s: &mut AppState, r: &Resetting, e: &ChctlError) {
    let name = &r.name;
    match e {
        ChctlError::Runtime { code, .. } if code == wb_core::jobs::check::NOT_FOUND => {
            let now = s.cloud_lifecycle.now;
            super::remove(s, &r.target, now);
            toast(
                s,
                ToastKind::Failure,
                format!("{name} no longer exists"),
                None,
            );
        }
        ChctlError::Runtime { code, .. } if code == "timeout" || code == "transport" => toast(
            s,
            ToastKind::Unknown,
            format!("Reset password of {name}: unknown"),
            Some(MAYBE_RESET.to_owned()),
        ),
        ChctlError::Timeout | ChctlError::Cancelled | ChctlError::Crashed { .. } => toast(
            s,
            ToastKind::Unknown,
            format!("Reset password of {name}: unknown"),
            Some(MAYBE_RESET.to_owned()),
        ),
        ChctlError::AuthRequired { message, .. } => {
            // A window's chctl reports it through `AuthAware`; the inline fake doesn't.
            if s.services.runtime_handle().is_none() {
                crate::features::cloud_auth::on_auth_required(s, true, message.clone());
            }
        }
        other => toast(
            s,
            ToastKind::Failure,
            format!("Couldn't reset the password of {name}"),
            Some(other.to_string()),
        ),
    }
}
