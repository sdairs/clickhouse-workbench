//! The root `on_key` (02-ux "Navigation and keys", WB-009): an open modal first (the close
//! confirmation, the palette), then the enabled action whose shortcut it is (the shell's are in
//! `shell/actions.rs`), then each feature's `on_key` in `FEATURES` order.

use rune::{KeyEvent, Tx};

use crate::action::dispatch_shortcut;
use crate::feature::Feature;
use crate::features::{FEATURES, palette};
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
    if taken {
        s.shell.sync();
    }
    taken
}
