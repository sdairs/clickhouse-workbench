//! Named scenes for `--scene`, `--snap` and `--snap-all`.
//!
//! Registration point (design/06-swarm-playbook.md): append one `("<feature>/<state>", fn),` line
//! per scene, sorted after `empty`. A scene is a plain `fn(&mut AppState)` applied to the initial
//! state before setup; it cannot await, so prime chctl data synchronously (WB-005).

pub mod jobs;
pub mod palette;
pub mod shell;
pub mod theme_gallery;

use crate::state::AppState;

/// A named scene: `(name, apply)`, Rune's `AppSpec::scenes` item type.
pub type Scene = (&'static str, fn(&mut AppState));

#[rustfmt::skip]
pub static SCENES: &[Scene] = &[
    ("empty", |_| {}),
    ("cloud-auth-api-key", crate::features::cloud_auth::scenes::api_key),
    ("cloud-auth-checking", crate::features::cloud_auth::scenes::checking),
    ("cloud-auth-env", crate::features::cloud_auth::scenes::env),
    ("cloud-auth-key-dialog", crate::features::cloud_auth::scenes::key_dialog),
    ("cloud-auth-key-dialog-error", crate::features::cloud_auth::scenes::key_dialog_error),
    ("cloud-auth-login-required", crate::features::cloud_auth::scenes::login_required),
    ("cloud-auth-oauth", crate::features::cloud_auth::scenes::oauth),
    ("cloud-auth-oauth-dialog", crate::features::cloud_auth::scenes::oauth_dialog),
    ("cloud-auth-offline", crate::features::cloud_auth::scenes::offline),
    ("cloud-auth-popover", crate::features::cloud_auth::scenes::popover),
    ("cloud-auth-rejected", crate::features::cloud_auth::scenes::rejected),
    ("cloud-auth-signed-out", crate::features::cloud_auth::scenes::signed_out),
    ("cloud-service-awaking", crate::features::cloud_services::scenes::awaking),
    ("cloud-service-gone", crate::features::cloud_services::scenes::gone),
    ("cloud-service-overview-idle", crate::features::cloud_services::scenes::overview_idle),
    ("cloud-service-overview-loading", crate::features::cloud_services::scenes::overview_loading),
    ("cloud-service-overview-running", crate::features::cloud_services::scenes::overview_running),
    ("cloud-services-empty", crate::features::cloud_services::scenes::empty),
    ("cloud-services-mixed", crate::features::cloud_services::scenes::mixed),
    ("cloud-services-stale", crate::features::cloud_services::scenes::stale),
    ("cloud-services-two-orgs", crate::features::cloud_services::scenes::two_orgs),
    ("commandlog-empty", crate::features::commandlog::scenes::empty),
    ("commandlog-filtered-failed", crate::features::commandlog::scenes::filtered_failed),
    ("commandlog-populated", crate::features::commandlog::scenes::populated),
    ("commandlog-previous-session", crate::features::commandlog::scenes::previous_session),
    ("env-tags-badges", crate::features::env_tags::scenes::badges),
    ("env-tags-basic", crate::features::env_tags::scenes::basic),
    ("env-tags-confirm-typed", crate::features::env_tags::scenes::confirm_typed),
    ("env-tags-empty", crate::features::env_tags::scenes::empty),
    ("env-tags-error", crate::features::env_tags::scenes::error),
    ("env-tags-menu", crate::features::env_tags::scenes::menu),
    ("env-tags-remove-prod", crate::features::env_tags::scenes::remove_prod),
    ("jobs-empty", jobs::empty),
    ("jobs-finished", jobs::finished),
    ("jobs-running", jobs::running),
    ("jobs-toasts", jobs::toasts),
    ("palette-actions", palette::actions),
    ("palette-no-results", palette::no_results),
    ("palette-open-empty", palette::open_empty),
    ("palette-targets", palette::targets),
    ("projects-init-done", crate::features::projects::scenes::init_done),
    ("projects-init-running", crate::features::projects::scenes::init_running),
    ("projects-none", crate::features::projects::scenes::none),
    ("projects-one-active", crate::features::projects::scenes::one_active),
    ("projects-picker-error", crate::features::projects::scenes::picker_error),
    ("projects-three-open-with-recents", crate::features::projects::scenes::three_open_with_recents),
    ("query-api-route", crate::features::query::scenes::api_route),
    ("query-dirty", crate::features::query::scenes::dirty),
    ("query-empty", crate::features::query::scenes::empty),
    ("query-error-mark", crate::features::query::scenes::error_mark),
    ("query-not-ready", crate::features::query::scenes::not_ready),
    ("query-results", crate::features::query::scenes::results),
    ("query-running", crate::features::query::scenes::running),
    ("query-typed", crate::features::query::scenes::typed),
    ("shell-collapsed", shell::collapsed),
    ("shell-dock", shell::dock),
    ("shell-empty", shell::empty),
    ("shell-inspector", shell::inspector),
    ("shell-tabs", shell::tabs),
    ("terminal-box-drawing", crate::features::terminal::scenes::box_drawing),
    ("terminal-claude", crate::features::terminal::scenes::claude),
    ("terminal-colors", crate::features::terminal::scenes::colors),
    ("terminal-empty", crate::features::terminal::scenes::empty),
    ("terminal-exited", crate::features::terminal::scenes::exited),
    ("terminal-selection", crate::features::terminal::scenes::selection),
    ("terminal-shell-prompt", crate::features::terminal::scenes::shell_prompt),
    ("terminal-tui-altscreen", crate::features::terminal::scenes::tui_altscreen),
    ("terminal-wide-chars", crate::features::terminal::scenes::wide_chars),
    ("theme-gallery", theme_gallery::scene),
    ("versions-install-ok", crate::features::versions::scenes::install_ok),
    ("versions-installing", crate::features::versions::scenes::installing),
    ("versions-none-installed", crate::features::versions::scenes::none_installed),
    ("versions-populated", crate::features::versions::scenes::populated),
    ("versions-remote-offline", crate::features::versions::scenes::remote_offline),
    ("versions-remove-default", crate::features::versions::scenes::remove_default),
    ("versions-remove-in-use", crate::features::versions::scenes::remove_in_use),
];
