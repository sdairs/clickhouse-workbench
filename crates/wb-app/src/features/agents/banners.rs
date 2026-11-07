//! What WB-045 draws inside the terminal dock through WB-042's hooks: the banners above a
//! session (the skills offer, "Workbench context unavailable") and, for a harness that isn't
//! installed, the install hint with "Choose binary…" in place of the grid.

use std::path::Path;

use rune::{El, FileDialogOptions, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit};

use super::detect::Detection;
use super::{ensure_registered, skills};
use crate::feature::ViewCtx;
use crate::features::terminal::{self, SessionId};
use crate::shell::{empty_detail, empty_state};
use crate::state::AppState;

pub fn banner_row(k: &Kit, key: &str, label: &str) -> El {
    row()
        .key(key.to_owned())
        .role("status")
        .label(label.to_owned())
        .w_full()
        .min_h(36.0)
        .px(12.0)
        .py(6.0)
        .gap(10.0)
        .center_y()
        .fill(k.c.layer_02)
        .child(
            rune::el()
                .pin(Some(0.0), None, Some(0.0), Some(0.0))
                .h(1.0)
                .fill(k.c.border_muted)
                .a11y_hidden(),
        )
}

/// WB-042's banner hook: what sits above session `id`'s terminal.
pub fn banners(s: &AppState, id: SessionId, vcx: &ViewCtx<'_>) -> Vec<El> {
    let k = vcx.th.kit;
    let mut out = Vec::new();
    if let Some(b) = skills::banner(s, id, vcx) {
        out.push(b);
    }
    if let Some(w) = s.agents.wiring.get(&id)
        && (!w.bridge_ok || w.error.is_some())
        && !s.agents.dismissed.contains(&id)
    {
        let why = match &w.error {
            Some(e) => format!("Workbench context unavailable: {e}"),
            None => "Workbench context unavailable: the agent bridge isn't running".to_owned(),
        };
        out.push(
            banner_row(k, "agents/bridge-unavailable", &why)
                .child(
                    text(why.clone())
                        .font(k.ty.small)
                        .color(k.c.warning.fg)
                        .truncate()
                        .grow(1.0)
                        .shrink()
                        .a11y_hidden(),
                )
                .child(
                    IconButton::new(k.glyph.close)
                        .variant(IconButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .label("Dismiss")
                        .on_press(move |s: &mut AppState| {
                            s.agents.dismissed.insert(id);
                            s.agents.generation += 1;
                        })
                        .build(k)
                        .key("agents/bridge-unavailable/dismiss"),
                ),
        );
    }
    out
}

/// WB-042's body hook: a session whose harness isn't installed shows how to get it.
pub fn session_body(s: &AppState, id: SessionId, vcx: &ViewCtx<'_>) -> Option<El> {
    let pid = s.agents.missing.get(&id)?;
    let p = s.agents.profile(pid)?;
    let k = vcx.th.kit;
    let key = format!("agents/missing/{}", p.id);
    let prof = p.id.clone();
    // Where the choice is kept is a detail: the button's tooltip, not the message (FU-10).
    let kept = format!("Kept in settings.toml as [terminal.agents.{}] binary", p.id);
    let mut buttons = row().gap(8.0).flex_wrap().center().child(
        Button::new("Choose binary…")
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Small)
            .help(kept)
            .on_press_tx(move |s: &mut AppState, tx: &mut Tx| choose_binary(s, id, &prof, tx))
            .build(k)
            .key(format!("{key}/choose")),
    );
    if let Some(url) = p.install_url {
        buttons = buttons.child(
            Button::new("How to install")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press_tx(move |_: &mut AppState, tx: &mut Tx| {
                    if let Err(e) = tx.open_url(url) {
                        log::warn!("agents: can't open the install page: {e:?}");
                    }
                })
                .build(k)
                .key(format!("{key}/install-help")),
        );
    }
    buttons = buttons.child(
        Button::new("Close")
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press(move |s: &mut AppState| terminal::close::close_now(s, id))
            .build(k)
            .key(format!("{key}/close")),
    );
    let line = format!(
        "No \u{201c}{}\u{201d} on your login shell's PATH. Install it, or choose the binary.",
        p.binary
    );
    let detail = col()
        .center()
        .gap(12.0)
        .child(empty_detail(k, &line))
        .child(buttons);
    Some(empty_state(
        k,
        &key,
        &format!("{} isn't installed", p.name),
        detail,
    ))
}

/// "Choose binary…": a file dialog; the pick is kept in `settings.toml` and the session starts.
fn choose_binary(s: &mut AppState, id: SessionId, profile: &str, tx: &mut Tx) {
    let name = s
        .agents
        .profile(profile)
        .map_or_else(|| profile.to_owned(), |p| p.name.clone());
    let prof = profile.to_owned();
    let opts = FileDialogOptions {
        title: format!("Choose the {name} binary"),
        ..Default::default()
    };
    tx.open_file(opts, move |s: &mut AppState, r, _tx| {
        if let Ok(Some(path)) = r {
            set_binary(s, &prof, &path);
            terminal::dock::restart(s, id);
        }
    });
}

/// Keeps `path` as `profile`'s binary (`[terminal.agents.<id>] binary`), re-registered.
pub fn set_binary(s: &mut AppState, profile: &str, path: &Path) {
    let extra = &mut s.store.settings.extra;
    let entry = extra
        .entry("terminal")
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    if let Some(t) = entry.as_table_mut() {
        let agents = t
            .entry("agents")
            .or_insert_with(|| toml::Value::Table(toml::Table::new()));
        if let Some(a) = agents.as_table_mut() {
            let me = a
                .entry(profile.to_owned())
                .or_insert_with(|| toml::Value::Table(toml::Table::new()));
            if let Some(m) = me.as_table_mut() {
                m.insert(
                    "binary".to_owned(),
                    toml::Value::String(path.to_string_lossy().into_owned()),
                );
            }
        }
    }
    s.store.save_settings();
    s.agents.registered = false;
    ensure_registered(s);
    s.agents.detections.insert(
        profile.to_owned(),
        Detection::Installed {
            path: path.to_owned(),
            version: None,
        },
    );
    s.agents.missing.retain(|_, p| p != profile);
    s.agents.generation += 1;
}
