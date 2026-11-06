//! The action and palette-provider registry (WB-009; the types are in `action.rs` and
//! `features/palette/`).
//!
//! Registration point (design/06-swarm-playbook.md): append one `&<path>::<ACTION>,` line per
//! action to `ACTIONS`, sorted by id (`<feature>.<verb>[-<object>]`), and one
//! `&<path>::<PROVIDER>,` line per palette provider to `PROVIDERS`, in provider order (actions,
//! tabs, targets, tables, queries: ties rank in this order). Action literals end with
//! `..Action::BASE`. A unit test enforces unique sorted ids, parseable shortcuts and no shared
//! chord.

use crate::action::Action;
use crate::features::palette::{self, PaletteProvider, providers};
use crate::shell::actions as shell;

#[rustfmt::skip]
pub static ACTIONS: &[&Action] = &[
    &crate::features::bridge::CONTEXT_FILE,
    &crate::features::bridge::SETTINGS,
    &crate::features::bridge::UNDO,
    &crate::features::cloud_auth::AUTH_STATUS,
    &crate::features::cloud_create::CREATE,
    &crate::features::cloud_create::OPEN_CREATED,
    &crate::features::cloud_services::OPEN_SERVICE,
    &crate::features::cloud_auth::SIGN_IN,
    &crate::features::cloud_auth::SIGN_OUT,
    &crate::features::cloud_auth::USE_API_KEY,
    &crate::features::commandlog::COPY_SCRIPT,
    &crate::features::completion::TRIGGER,
    &crate::features::env_tags::CLEAR,
    &crate::features::env_tags::SET,
    &crate::features::jobs::CANCEL_SELECTED,
    &crate::features::jobs::DEMO,
    &crate::features::jobs::SHOW,
    &crate::features::lineage::FIT,
    &crate::features::lineage::OPEN,
    &crate::features::lineage::REFRESH,
    &crate::features::local_servers::COPY_COMMAND,
    &crate::features::local_servers::COPY_HTTP_URL,
    &crate::features::local_lifecycle::DOTENV,
    &crate::features::local_lifecycle::REMOVE,
    &crate::features::local_servers::SHOW_DETAILS,
    &crate::features::local_lifecycle::START,
    &crate::features::local_lifecycle::START_WITH_OPTIONS,
    &crate::features::local_lifecycle::STOP,
    &crate::features::local_lifecycle::STOP_ALL,
    &crate::features::local_lifecycle::STOP_ALL_GLOBAL,
    &palette::OPEN,
    &crate::features::projects::CLOSE,
    &crate::features::projects::COPY_INIT_COMMAND,
    &crate::features::projects::INIT,
    &crate::features::projects::OPEN,
    &crate::features::projects::SWITCH,
    &crate::features::query::cancel::CANCEL,
    &crate::features::query::NEW_TAB,
    &crate::features::query::OPEN,
    &crate::features::query::RUN,
    &crate::features::query::RUN_ALL,
    &crate::features::query::SAVE,
    &crate::features::query::SAVE_AS,
    &crate::features::query::TOGGLE_COMMENT,
    &crate::features::results::COPY,
    &crate::features::results::COPY_WITH_HEADER,
    &crate::features::results::EXPAND,
    &crate::features::results::NEXT_ENTRY,
    &crate::features::results::PREV_ENTRY,
    &crate::features::schema::INSERT_NAME,
    &crate::features::schema::REFRESH,
    &crate::features::schema::TOGGLE,
    &shell::CLOSE_TAB,
    &shell::NEXT_TAB,
    &shell::PREV_TAB,
    &shell::TAB_1,
    &shell::TAB_2,
    &shell::TAB_3,
    &shell::TAB_4,
    &shell::TAB_5,
    &shell::TAB_6,
    &shell::TAB_7,
    &shell::TAB_8,
    &shell::TAB_9,
    &shell::TOGGLE_DOCK,
    &shell::TOGGLE_INSPECTOR,
    &shell::TOGGLE_SIDEBAR,
    &crate::features::terminal::CLEAR,
    &crate::features::terminal::CLEAR_SCROLLBACK,
    &crate::features::terminal::CLOSE,
    &crate::features::terminal::FIND,
    &crate::features::terminal::NEW,
    &crate::features::terminal::QUIT,
    &crate::features::versions::OPEN,
];

#[rustfmt::skip]
pub static PROVIDERS: &[&PaletteProvider] = &[
    &providers::ACTIONS,
    &providers::TABS,
    &providers::TARGETS,
];
