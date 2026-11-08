//! The ClickPipes auth chip the Map and Lineage share (FU-19): a `clickpipe list` that exited 4
//! is worded for its real cause, from the Cloud auth state the toolbar chip shows:
//!
//! - signed out (or the saved sign-in can't be used): "Sign in to see ClickPipes" (sign in);
//! - OAuth, or any read-only credentials: "ClickPipes need an API key" (use an API key);
//! - read/write credentials: no auth chip at all; the pipes are just unavailable.
//!
//! The chip is neutral (layer fill, strong border), never amber: auth-needed is the faint `?`.

use rune::{El, Tx, row, text};
use rune_kit::Kit;
use wb_chctl::models::cloud_auth::{AuthScope, AuthSource, AuthState};

use crate::features::cloud_auth::state::Check;
use crate::state::AppState;

/// What a ClickPipes exit 4 needs, given the auth state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PipesAuth {
    SignIn,
    ApiKey,
}

impl PipesAuth {
    pub fn label(self) -> &'static str {
        match self {
            PipesAuth::SignIn => "Sign in to see ClickPipes",
            PipesAuth::ApiKey => "ClickPipes need an API key",
        }
    }

    /// The palette action the chip runs.
    pub fn action(self) -> &'static str {
        match self {
            PipesAuth::SignIn => "cloud.sign-in",
            PipesAuth::ApiKey => "cloud.use-api-key",
        }
    }
}

/// Why a ClickPipes exit 4 happened under `check`, or `None` when the credentials can write (the
/// toolbar says "read/write", so asking to sign in would contradict it).
pub fn cause(check: &Check) -> Option<PipesAuth> {
    match check {
        Check::Known(AuthState::Active(a)) => (a.source == AuthSource::OAuth
            || a.scope == AuthScope::ReadOnly)
            .then_some(PipesAuth::ApiKey),
        Check::Known(_) | Check::Unchecked | Check::Failed(_) => Some(PipesAuth::SignIn),
    }
}

/// [`cause`] for the app's current auth state.
pub fn current(s: &AppState) -> Option<PipesAuth> {
    cause(&s.cloud_auth.check)
}

/// The neutral chip for `why`, keyed `key`; pressing it runs the action that fixes it.
pub fn chip(why: PipesAuth, key: String, k: &Kit) -> El {
    row()
        .key(key)
        .role("button")
        .label(why.label())
        .h(24.0)
        .px(8.0)
        .radius(k.radius.sm)
        .center()
        .fill(k.c.layer_02)
        .border(1.0, k.c.border_strong)
        .child(
            text(why.label())
                .font(k.ty.small_medium)
                .color(k.c.text_base)
                .a11y_hidden(),
        )
        .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
            if let Some(a) = crate::action::find(why.action())
                && (a.enabled)(s).is_ok()
            {
                (a.run)(s, tx);
            }
        })
}

/// A scene's auth state from a `cloud auth status` fixture (`chctl/cloud-auth-status.<name>.json`),
/// landed as the startup check would land it, so the first poll doesn't check again.
pub fn scene_auth(s: &mut AppState, name: &str) {
    use crate::features::cloud_auth::status;
    let path = wb_chctl::fake::fixtures_dir().join(format!("chctl/cloud-auth-status.{name}.json"));
    let Some(st) = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
    else {
        s.services.error = Some(format!("scene: no cloud-auth-status.{name}.json"));
        return;
    };
    s.cloud_auth.last_check = Some(0.0);
    status::apply(
        s,
        wb_chctl::models::cloud_auth::parse_auth_status(&st),
        crate::features::cloud_auth::state::Reason::Startup,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use wb_chctl::models::cloud_auth::{Active, Verification};

    fn active(source: AuthSource, scope: AuthScope) -> Check {
        Check::Known(AuthState::Active(Active {
            source,
            scope,
            identity: None,
            verification: Verification::Verified,
            warning: None,
        }))
    }

    #[test]
    fn exit_4_is_worded_for_its_real_cause() {
        assert_eq!(
            cause(&Check::Known(AuthState::SignedOut)),
            Some(PipesAuth::SignIn)
        );
        assert_eq!(
            cause(&active(AuthSource::OAuth, AuthScope::ReadOnly)),
            Some(PipesAuth::ApiKey)
        );
        // Signed in with a key that can write: no sign-in chip (the toolbar says read/write).
        assert_eq!(
            cause(&active(AuthSource::ApiKey, AuthScope::ReadWrite)),
            None
        );
    }
}
