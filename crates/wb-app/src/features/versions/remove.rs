//! The remove dialog: "Remove 26.8.1.1760?", then whatever chctl answers. The guards are
//! chctl's, not the app's: the first attempt never passes `--force`, and only the explicit
//! "Remove anyway" (`version_is_default`) or "Stop them and remove" (`server_running`) button,
//! which says what it will do, issues `local remove <v> --force --json`. The "In use by" list
//! shows before the first attempt so the answer is no surprise.

use rune::{El, col, row, text};
use rune_kit::{Button, ButtonVariant, Dialog as KitDialog, Spinner};

use super::{in_use_by, jobs, server_label};
use crate::feature::ViewCtx;
use crate::state::AppState;
use crate::widgets::modal::Modal as _;

/// The dialog's element key.
pub const KEY: &str = "versions/remove-dialog";

/// A refusal chctl answered with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Guard {
    /// `version_is_default`.
    IsDefault { message: String },
    /// `server_running`.
    InUse { message: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dialog {
    /// The exact installed version.
    pub version: String,
    pub guard: Option<Guard>,
    /// A removal job runs.
    pub running: bool,
    /// Any other failure, or an unknown outcome.
    pub error: Option<String>,
}

/// Opens the dialog for `version`.
pub fn open(s: &mut AppState, version: &str) {
    s.versions.use_popover = None;
    s.versions.remove = Some(Dialog {
        version: version.to_owned(),
        guard: None,
        running: jobs::running_on(s, version).is_some(),
        error: None,
    });
}

pub fn close(s: &mut AppState) {
    // A running removal goes on; its toast reports it.
    s.versions.remove = None;
}

/// The first attempt: no `--force`.
pub fn confirm(s: &mut AppState) {
    attempt(s, false);
}

/// The explicit force path.
pub fn force(s: &mut AppState) {
    attempt(s, true);
}

fn attempt(s: &mut AppState, force: bool) {
    let Some(version) = s.versions.remove.as_ref().map(|d| d.version.clone()) else {
        return;
    };
    if jobs::running_on(s, &version).is_some() {
        return;
    }
    jobs::remove(s, &version, force);
    if let Some(d) = s.versions.remove.as_mut() {
        d.running = true;
        d.error = None;
    }
}

/// "Choose another default": closes the dialog and selects the default's row in Installed,
/// where Use on another version is one click away.
pub fn choose_default(s: &mut AppState) {
    let target = s.versions.remove.take().map(|d| d.version);
    if let Some(v) = target {
        s.versions
            .installed_table
            .select(super::page::installed_row_id(&v));
    }
}

/// The servers "In use by" names for `version`.
fn servers(s: &AppState, version: &str) -> Vec<String> {
    in_use_by(version, &s.inventory.store)
        .iter()
        .map(|id| server_label(id, &s.inventory.store))
        .collect()
}

fn para(vcx: &ViewCtx<'_>, key: &str, t: impl Into<String>, strong: bool) -> El {
    let k = vcx.th.kit;
    text(t.into())
        .key(format!("{KEY}/{key}"))
        .font(if strong { k.ty.ui_medium } else { k.ty.ui })
        .color(if strong {
            k.c.text_base
        } else {
            k.c.text_muted
        })
        .wrap()
}

fn server_list(vcx: &ViewCtx<'_>, names: &[String]) -> El {
    let k = vcx.th.kit;
    col()
        .key(format!("{KEY}/in-use"))
        .role("list")
        .label("Servers running this version")
        .w_full()
        .gap(2.0)
        .padding(10.0)
        .radius(6.0)
        .fill(k.c.bg_deep)
        .border(1.0, k.c.border_muted)
        .children(names.iter().map(|n| {
            text(n.clone())
                .role("listitem")
                .font(k.ty.mono)
                .color(k.c.text_base)
        }))
}

/// The dialog, while one is open.
pub fn overlay(s: &AppState, vcx: &mut ViewCtx<'_>) {
    let Some(d) = &s.versions.remove else {
        return;
    };
    let k = vcx.th.kit;
    let names = servers(s, &d.version);
    let busy = d.running;
    // The subtitle sits in the body, 12 pt under the title, as in the env and Cloud dialogs.
    let mut body = col()
        .key(KEY)
        .w_full()
        .px(16.0)
        .pb(16.0)
        .gap(12.0)
        .child(para(
            vcx,
            "subtitle",
            "The exact build may not be re-downloadable.",
            false,
        ));
    let mut buttons: Vec<El> = vec![
        Button::new(if d.error.is_some() { "Close" } else { "Cancel" })
            .variant(ButtonVariant::Outline)
            .on_press(close)
            .build(k)
            .key(format!("{KEY}/cancel")),
    ];
    let danger = |label: &str, key: &str, f: fn(&mut AppState)| {
        let b = Button::new(label)
            .variant(ButtonVariant::Danger)
            .disabled(busy);
        let b = if busy { b } else { b.on_press(f) };
        b.build(k).key(format!("{KEY}/{key}"))
    };
    match &d.guard {
        None => {
            if !names.is_empty() {
                body = body
                    .child(para(vcx, "note", "Running on this version now:", false))
                    .child(server_list(vcx, &names));
            }
            if d.error.is_none() {
                buttons.push(danger("Remove", "confirm", confirm));
            }
        }
        Some(Guard::IsDefault { .. }) => {
            body = body.child(para(vcx, "reason", "This is the default version.", true));
            if names.is_empty() {
                body = body.child(para(
                    vcx,
                    "note",
                    format!(
                        "Remove anyway clears the default version and the {} symlink. New \
                         servers then need a version until you choose another default.",
                        crate::shell::no_break("~/.local/bin/clickhouse")
                    ),
                    false,
                ));
            } else {
                // Servers run it too (FU-18 20): the same block and action as the in-use case.
                body = body
                    .child(para(
                        vcx,
                        "in-use-reason",
                        "Servers are running this version:",
                        true,
                    ))
                    .child(server_list(vcx, &names))
                    .child(para(
                        vcx,
                        "note",
                        format!(
                            "Stop them and remove stops every server on this version first, \
                             including servers in other projects, then removes it and clears \
                             the default version and the {} symlink.",
                            crate::shell::no_break("~/.local/bin/clickhouse")
                        ),
                        false,
                    ));
            }
            buttons.push(
                Button::new("Choose another default")
                    .variant(ButtonVariant::Neutral)
                    .on_press(choose_default)
                    .build(k)
                    .key(format!("{KEY}/choose-default")),
            );
            buttons.push(if names.is_empty() {
                danger("Remove anyway", "force", force)
            } else {
                danger("Stop them and remove", "force", force)
            });
        }
        Some(Guard::InUse { message }) => {
            body = body.child(para(
                vcx,
                "reason",
                "Servers are running this version:",
                true,
            ));
            body = if names.is_empty() {
                body.child(para(vcx, "message", message.clone(), false))
            } else {
                body.child(server_list(vcx, &names))
            };
            body = body.child(para(
                vcx,
                "note",
                "Stop them and remove stops every server on this version first, including \
                 servers in other projects, then removes it.",
                false,
            ));
            buttons.push(danger("Stop them and remove", "force", force));
        }
    }
    if let Some(e) = &d.error {
        body = body.child(
            text(e.clone())
                .key(format!("{KEY}/error"))
                .font(k.ty.ui)
                .color(k.c.danger.fg)
                .wrap(),
        );
    }
    if busy {
        body = body.child(
            row()
                .key(format!("{KEY}/running"))
                .role("status")
                .label(format!("Removing {}", d.version))
                .gap(8.0)
                .center_y()
                .child(Spinner::new().size(14.0).build(k).a11y_hidden())
                .child(
                    text(format!("Removing {}…", d.version))
                        .font(k.ty.ui)
                        .color(k.c.text_muted)
                        .a11y_hidden(),
                ),
        );
    }
    body = body.child(
        row()
            .w_full()
            .gap(8.0)
            .justify_end()
            .flex_wrap()
            .children(buttons),
    );
    KitDialog::new(KEY, format!("Remove {}?", d.version))
        .open(true)
        .fit()
        .width(480.0)
        .click_outside(false)
        .on_close(close)
        .child(body)
        .mount(k, vcx.layer);
}
