//! The root `on_key` (02-ux "Navigation and keys", WB-009): an open modal first (the close
//! confirmation, the palette), then the enabled action whose shortcut it is (the shell's are in
//! `shell/actions.rs`), then each feature's `on_key` in `FEATURES` order, and finally Escape to
//! dismiss the UX v2 right-edge detail overlay when nothing else owns it.

use rune::{Key, KeyEvent, Tx};

use crate::action::dispatch_shortcut;
use crate::feature::Feature;
use crate::features::{FEATURES, palette, terminal};
use crate::state::AppState;

pub fn on_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    on_key_with(s, ev, tx, FEATURES)
}

pub fn on_key_with(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx, fs: &[&'static Feature]) -> bool {
    // The close confirmation is modal: its own keys (Escape, Return) are the dialog's. ⌘W is
    // still consumed (the dialog stays) so Rune's standard Close cannot drop the dirty tab.
    if s.shell.confirm.is_some() {
        return ev.is_command('w') && !ev.mods.shift && !ev.mods.alt;
    }
    if s.palette.open {
        return palette::on_key_open(s, ev, tx);
    }
    let mut taken = dispatch_shortcut(s, ev, tx);
    if !taken {
        taken = fs.iter().filter_map(|f| f.on_key).any(|key| key(s, ev, tx));
    }
    if !taken
        && ev.key == Key::Escape
        && !ev.mods.cmd
        && !ev.mods.ctrl
        && !ev.mods.alt
        && !ev.mods.shift
        && s.shell.inspector.is_open()
        && !terminal_or_modal_open(s)
    {
        s.shell.inspector.set_open(false);
        taken = true;
    }
    if taken {
        s.shell.sync();
    }
    taken
}

/// True when a focused terminal or an element-level modal/menu owns Escape.
fn terminal_or_modal_open(s: &AppState) -> bool {
    let term_busy = terminal::showing(s)
        && (s.terminal.view().is_some_and(|v| v.focused)
            || s.terminal.find.open
            || s.terminal.confirm.is_some()
            || s.terminal.rename.is_some()
            || s.terminal.menu_open);
    term_busy
        || s.cloud_auth.key.open
        || s.cloud_auth.oauth.is_some()
        || s.cloud_auth.popover_open
        || s.cloud_create.wizard.is_some()
        || s.cloud_create.reveal.is_some()
        || s.cloud_lifecycle.scale.is_some()
        || s.cloud_lifecycle.update.is_some()
        || s.cloud_lifecycle.reveal.is_some()
        || s.cloud_lifecycle.menu.is_some()
        || s.cloud_postgres.create.is_some()
        || s.cloud_postgres.reveal.is_some()
        || s.completion.open
        || s.connections.pin.is_some()
        || s.env_tags.confirm.is_open()
        || s.env_tags.menu.is_some()
        || s.env_tags.picker.is_some()
        || s.export.menu.is_some()
        || s.export.warning.is_some()
        || s.history.menu.is_some()
        || s.history.saved.dialog.is_some()
        || s.local_lifecycle.start.is_some()
        || s.local_lifecycle.dotenv.is_some()
        || s.local_postgres.start.is_some()
        || s.local_postgres.dotenv.is_some()
        || s.local_postgres.reveal.is_some()
        || s.local_postgres.menu.is_some()
        || s.local_servers.menu.is_some()
        || s.shell
            .tabs
            .active()
            .is_some_and(|id| s.prodsafety.warning(id).is_some())
        || s.sidebar_v2.new_project.open
        || s.sidebar_v2.project_menu.is_some()
        || s.remotes.dialog.is_some()
        || s.remotes.menu.is_some()
        || s.versions.remove.is_some()
}
