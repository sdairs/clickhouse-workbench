//! The root `on_key`: the shell's keys first, then each feature's `on_key` in `FEATURES`
//! order (02-ux "Navigation and keys"). WB-009 re-expresses the shell's as palette actions.
//!
//! ⇧⌘B sidebar, ⌥⌘I inspector, ⌃\` dock, ⌘1…⌘8 tab by index, ⌘9 last tab, ⌃Tab / ⌃⇧Tab next /
//! previous, ⌘W close the active tab (consumed so the window stays, also while the close confirmation is
//! open; not consumed with no tabs).

use rune::{Key, KeyEvent, Tx};
use rune_kit::shell::is_sidebar_toggle;

use super::tabs::request_close;
use crate::feature::Feature;
use crate::features::FEATURES;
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
    let mut taken = shell_key(s, ev);
    if !taken {
        taken = fs.iter().filter_map(|f| f.on_key).any(|key| key(s, ev, tx));
    }
    if taken {
        s.shell.sync();
    }
    taken
}

/// ⌃\`: `Text("`")` with Control on macOS; elsewhere Control is also `cmd`.
fn is_dock_toggle(ev: &KeyEvent) -> bool {
    let m = ev.mods;
    let grave = match &ev.key {
        Key::Text(t) => t == "`",
        Key::Command(c) => *c == '`',
        _ => false,
    };
    grave && m.ctrl && !m.alt && !m.shift
}

fn shell_key(s: &mut AppState, ev: &KeyEvent) -> bool {
    let m = ev.mods;
    let sh = &mut s.shell;
    if is_sidebar_toggle(ev) {
        sh.sidebar.toggle();
        return true;
    }
    if ev.is_command('i') && m.alt && !m.shift {
        sh.inspector.toggle();
        return true;
    }
    if is_dock_toggle(ev) {
        sh.dock.open ^= true;
        return true;
    }
    if ev.key == Key::Tab && m.ctrl {
        let Some(id) = sh.tabs.step(if m.shift { -1 } else { 1 }) else {
            return false;
        };
        sh.tabs.activate(id);
        return true;
    }
    if let Key::Command(c @ '1'..='9') = ev.key
        && !m.shift
        && !m.alt
    {
        let i = c as usize - '1' as usize;
        let id = if c == '9' {
            sh.tabs.last()
        } else {
            sh.tabs.nth(i)
        };
        let Some(id) = id else { return false };
        sh.tabs.activate(id);
        return true;
    }
    if ev.is_command('w') && !m.shift && !m.alt {
        let Some(id) = sh.tabs.active() else {
            return false;
        };
        request_close(s, id);
        return true;
    }
    false
}
