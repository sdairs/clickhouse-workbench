//! The Review step (the summary and the exact command Create runs) and the dialog's footer
//! (Cancel, Back, Next, or Create / Refresh list / Open service).

use std::time::Duration;

use rune::{El, TextEdit, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, Spinner};
use wb_chctl::Invocation;

use super::args::{ANYWHERE, create_args};
use super::form::{Access, Mode, Step};
use super::steps::{goto, hint, label};
use super::{Wizard, job};
use crate::feature::ViewCtx;
use crate::state::AppState;

/// "Name", "Organization", … with their values, for Review.
pub fn summary(s: &AppState, w: &Wizard) -> Vec<(&'static str, String)> {
    let f = &w.form;
    let org = f
        .org
        .as_ref()
        .map(|id| {
            s.inventory
                .orgs
                .iter()
                .find(|o| &o.id == id)
                .map_or_else(|| id.clone(), |o| o.name.clone())
        })
        .unwrap_or_default();
    let or_empty = |v: &str| {
        if v.is_empty() {
            "default".to_owned()
        } else {
            v.to_owned()
        }
    };
    let or_default = |t: &TextEdit| {
        let v = t.text.trim();
        if v.is_empty() {
            "default".to_owned()
        } else {
            v.to_owned()
        }
    };
    let mem = |lo: &TextEdit, hi: &TextEdit| match (lo.text.trim(), hi.text.trim()) {
        ("", "") => "memory: Cloud default".to_owned(),
        (a, b) if a == b => format!("{a} GiB each"),
        (a, b) => format!("{}–{} GiB each", or_empty(a), or_empty(b)),
    };
    let size = match f.mode {
        Mode::Vertical => format!(
            "Vertical · {} · {}",
            match f.replicas.text.trim() {
                "" => "replicas: Cloud default".to_owned(),
                n => format!("{n} replicas"),
            },
            mem(&f.min_mem, &f.max_mem)
        ),
        Mode::Horizontal => format!(
            "Horizontal · {}–{} replicas · {}",
            or_default(&f.min_replicas),
            or_default(&f.max_replicas),
            mem(&f.h_mem, &f.h_mem)
        ),
    };
    let idle = if f.idle_scaling {
        match f.idle_timeout.text.trim() {
            "" => "Scales to zero when idle (server default timeout)".to_owned(),
            t => format!("Scales to zero after {t} min idle"),
        }
    } else {
        "Never idles".to_owned()
    };
    let access = match f.access {
        Access::Anywhere => format!("Anywhere ({ANYWHERE})"),
        Access::Only => {
            let list: Vec<&str> = f
                .ip_rows
                .iter()
                .filter(|r| !r.is_blank())
                .map(|r| r.cidr.text.trim())
                .collect();
            list.join(", ")
        }
    };
    let tags: Vec<String> = f
        .tags
        .iter()
        .filter(|t| !t.is_blank())
        .map(|t| match t.value.text.trim() {
            "" => t.key.text.trim().to_owned(),
            v => format!("{}={v}", t.key.text.trim()),
        })
        .collect();
    let mut out = vec![
        ("Name", f.name().to_owned()),
        ("Organization", org),
        (
            "Location",
            format!("{} · {}", f.provider.as_str(), f.region.trim()),
        ),
        ("Size", size),
    ];
    if let Some(p) = &f.profile {
        out.push(("Profile", p.clone()));
    }
    out.push(("Idle", idle));
    out.push(("Access", access));
    if let Some(c) = f.channel {
        out.push(("Release channel", c.as_str().to_owned()));
    }
    if !tags.is_empty() {
        out.push(("Tags", tags.join(", ")));
    }
    if f.mysql {
        out.push(("MySQL endpoint", "on".to_owned()));
    }
    out
}

/// The command Review shows: exactly what Create runs.
pub fn preview(w: &Wizard) -> Option<String> {
    create_args(&w.form)
        .ok()
        .map(|a| Invocation::new(a).display())
}

pub(super) fn review(s: &AppState, w: &Wizard, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let c = &k.c;
    let mut grid = col().key("cloud_create/summary").w_full().gap(6.0);
    for (name, value) in summary(s, w) {
        grid = grid.child(
            row()
                .w_full()
                .gap(12.0)
                .child(text(name).font(k.ty.ui).color(c.text_muted).w(120.0))
                .child(
                    text(value)
                        .font(k.ty.ui)
                        .color(c.text_base)
                        .grow(1.0)
                        .shrink()
                        .wrap(),
                ),
        );
    }
    let mut out = col().w_full().gap(14.0).child(grid);
    if w.form.access == Access::Anywhere {
        out = out.child(hint(
            vcx,
            "Anyone on the internet can try to connect: the password is the only lock.",
        ));
    }
    let Some(cmd) = preview(w) else {
        return out.child(hint(vcx, "Fix the steps marked above to see the command."));
    };
    // Review is where the user checks what will run, so the command wraps here instead of the
    // shell's one-line card (FU-18 27); flags never break inside themselves.
    out.child(label(vcx, "Command")).child(
        col()
            .key("cloud_create/preview")
            .role("group")
            .label(cmd.clone())
            .w_full()
            .child(wrapped_command(k, &cmd, "cloud_create/preview/copy")),
    )
}

/// A command card whose text wraps, with its copy button top-right.
pub(super) fn wrapped_command(k: &rune_kit::Kit, cmd: &str, copy_key: &str) -> El {
    let copy = cmd.to_owned();
    row()
        .w_full()
        .gap(6.0)
        .items_start()
        .padding(8.0)
        .radius(6.0)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(
            text(format!("$ {}", crate::shell::no_break(cmd)))
                .key("cloud_create/preview/text")
                .font(k.ty.mono)
                .color(k.c.text_base)
                .selectable(true)
                .selection_color(k.selection())
                .wrap()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .child(
            rune_kit::IconButton::new(k.glyph.copy)
                .variant(rune_kit::IconButtonVariant::GhostMuted)
                .control_size(rune_kit::ControlSize::Small)
                .label("Copy command")
                .help("Copy command")
                .on_press_tx(move |_: &mut AppState, tx: &mut Tx| tx.copy(copy.clone()))
                .build(k)
                .key(copy_key.to_owned()),
        )
}

pub(super) fn footer(s: &AppState, w: &Wizard, busy: bool, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let mut f = row()
        .key("cloud_create/footer")
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Outline)
                .disabled(busy)
                .on_press(super::close)
                .build(k)
                .key("cloud_create/cancel"),
        )
        .child(spacer());
    if busy {
        f = f.child(Spinner::new().size(14.0).build(k));
    }
    if !w.compact_form {
        if w.step != Step::Basics {
            f = f.child(
                Button::new("Back")
                    .variant(ButtonVariant::Outline)
                    .disabled(busy)
                    .on_press(|s: &mut AppState| {
                        let to = s.cloud_create.wizard.as_ref().map(|w| w.step.prev());
                        if let Some(to) = to {
                            goto(s, to);
                        }
                    })
                    .build(k)
                    .key("cloud_create/back"),
            );
        }
        if w.step != Step::Review {
            let blocked = super::form::ack_blocks(w, w.step.next());
            let mut next = Button::new("Next")
                .variant(ButtonVariant::Submit)
                .disabled(blocked);
            if blocked {
                next = next.help(super::form::TICK_FIRST);
            }
            return f.child(
                next.on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                    let to = s.cloud_create.wizard.as_ref().map(|w| w.step.next());
                    if let Some(to) = to {
                        goto(s, to);
                    }
                    tx.wake_after(Duration::ZERO);
                })
                .build(k)
                .key("cloud_create/next"),
            );
        }
    }
    if w.uncertain {
        return f.child(
            Button::new(if w.refresh.is_some() {
                "Refreshing…"
            } else {
                "Refresh list"
            })
            .variant(ButtonVariant::Submit)
            .disabled(w.refresh.is_some())
            .on_press_tx(job::refresh_list)
            .build(k)
            .key("cloud_create/refresh"),
        );
    }
    if w.found.is_some() {
        return f.child(
            Button::new("Open service")
                .variant(ButtonVariant::Submit)
                .on_press_tx(job::open_found)
                .build(k)
                .key("cloud_create/found/open"),
        );
    }
    let blocked = super::can_write(s).err();
    let disable_create = busy || blocked.is_some() || (!w.compact_form && preview(w).is_none());
    let mut create = Button::new(if busy { "Creating…" } else { "Create" })
        .variant(ButtonVariant::Submit)
        .disabled(disable_create)
        .on_press_tx(job::create);
    if let Some(why) = blocked {
        create = create.help(why);
    }
    f.child(create.build(k).key("cloud_create/create"))
}
