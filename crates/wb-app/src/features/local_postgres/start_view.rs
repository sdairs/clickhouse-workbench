//! The Start dialog's view: Name, Version (18 / 17 and an optional image tag), Port, User,
//! Database, extra env rows, Wait timeout, the live command preview and the running job's line.
//! When the chosen (name, major) is listed, a note says chctl resumes it and the fields it
//! ignores are disabled.

use std::time::Duration;

use rune::{El, TextEdit, Tx, col, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Dialog as KitDialog, IconButton, IconButtonVariant,
    SegmentedControl, Spinner, TextInput,
};
use wb_core::jobs::InvocationSpec;
use wb_core::projects::abbreviate_home;

use super::start::{
    Dialog, Field, FieldError, KEY, MAJORS, close, current_form, start_args, submit,
};
use crate::feature::ViewCtx;
use crate::state::AppState;
use crate::widgets::modal::Modal as _;

fn key(part: &str) -> String {
    format!("{KEY}/{part}")
}

/// The open dialog's text field, or a scratch edit when it has just closed.
fn edit_of(
    s: &mut AppState,
    f: impl FnOnce(&mut Dialog) -> Option<&mut TextEdit>,
) -> &mut TextEdit {
    let st = &mut s.local_postgres;
    match st.start.as_mut().and_then(f) {
        Some(e) => e,
        None => &mut st.scratch,
    }
}

/// A labelled field with its error and help under it.
fn field(
    vcx: &ViewCtx<'_>,
    part: &str,
    label: &str,
    control: El,
    error: Option<String>,
    help: Option<&str>,
) -> El {
    let k = vcx.th.kit;
    let mut f = col()
        .key(key(part))
        .role("group")
        .label(label.to_owned())
        .w_full()
        .gap(6.0)
        .child(
            text(label.to_owned())
                .font(k.ty.small_medium)
                .color(k.c.text_base)
                .a11y_hidden(),
        )
        .child(control);
    if let Some(e) = error {
        f = f.description(e.clone()).child(
            text(e)
                .key(key(&format!("{part}/error")))
                .role("alert")
                .font(k.ty.small)
                .color(k.c.danger.fg)
                .wrap(),
        );
    }
    if let Some(h) = help {
        f = f.child(
            text(h.to_owned())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .wrap(),
        );
    }
    f
}

#[allow(clippy::too_many_arguments)]
fn input(
    vcx: &ViewCtx<'_>,
    edit: &TextEdit,
    part: &str,
    label: &str,
    placeholder: &str,
    invalid: bool,
    disabled: bool,
    access: impl for<'a> Fn(&'a mut AppState) -> &'a mut TextEdit + 'static,
) -> El {
    TextInput::new(edit)
        .label(label.to_owned())
        .placeholder(placeholder.to_owned())
        .invalid(invalid)
        .disabled(disabled)
        .on_edit(access)
        .on_submit(|s: &mut AppState, tx: &mut Tx| {
            submit(s);
            tx.wake_after(Duration::ZERO);
        })
        .build(vcx.th.kit)
        .w_full()
        .key(key(&format!("{part}/input")))
}

/// The dialog, while open.
pub fn overlay(s: &AppState, vcx: &mut ViewCtx<'_>) {
    let (Some(d), Some(form)) = (&s.local_postgres.start, current_form(s)) else {
        return;
    };
    let k = vcx.th.kit;
    let built = start_args(&form);
    let inline: &[FieldError] = match &built {
        Ok(_) => &[],
        Err(e) => e,
    };
    let err = |f: Field| d.error_for(f, inline);
    let resume = form.resume;
    let busy = d.busy();

    let name_err = err(Field::Name);
    let name = field(
        vcx,
        "name",
        "Name",
        input(
            vcx,
            &d.name,
            "name",
            "Name",
            "default",
            name_err.is_some(),
            busy,
            |s| edit_of(s, |d| Some(&mut d.name)),
        ),
        name_err,
        Some("Blank: default, or a generated name if default is running"),
    );

    let majors = SegmentedControl::new(&MAJORS, Some(d.major))
        .label("Postgres version")
        .fit()
        .on_pick(|s: &mut AppState, i: usize, _: &mut Tx| {
            if let Some(d) = s.local_postgres.start.as_mut() {
                d.major = i.min(MAJORS.len() - 1);
            }
        })
        .build(k)
        .key(key("version/major"));
    let tag_err = err(Field::Tag);
    let tag = input(
        vcx,
        &d.tag,
        "tag",
        "Image tag",
        "Image tag (optional): 17-alpine, 18.1",
        tag_err.is_some(),
        busy,
        |s| edit_of(s, |d| Some(&mut d.tag)),
    );
    let version = col()
        .key(key("version"))
        .role("group")
        .label("Version")
        .w_full()
        .gap(6.0)
        .child(
            text("Version")
                .font(k.ty.small_medium)
                .color(k.c.text_base)
                .a11y_hidden(),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(majors)
                .child(tag.grow(1.0).w(0.0)),
        );
    let version = match tag_err {
        Some(e) => version.child(
            text(e)
                .key(key("tag/error"))
                .role("alert")
                .font(k.ty.small)
                .color(k.c.danger.fg)
                .wrap(),
        ),
        None => version,
    };

    let ignored = busy || resume;
    let half = |el: El| el.grow(1.0).w(0.0);
    let port_err = err(Field::Port);
    let port = half(field(
        vcx,
        "port",
        "Port",
        input(
            vcx,
            &d.port,
            "port",
            "Port",
            "5432 if free, else auto",
            port_err.is_some(),
            ignored,
            |s| edit_of(s, |d| Some(&mut d.port)),
        ),
        port_err,
        None,
    ));
    let wait_err = err(Field::Wait);
    let wait = half(field(
        vcx,
        "wait",
        "Wait timeout (s)",
        input(
            vcx,
            &d.wait,
            "wait",
            "Wait timeout",
            // An explicit default, not a bare number that reads as typed (FU-12 10).
            &format!("{} (default)", super::start::DEFAULT_WAIT),
            wait_err.is_some(),
            busy,
            |s| edit_of(s, |d| Some(&mut d.wait)),
        ),
        wait_err,
        None,
    ));
    let user_err = err(Field::User);
    let user = half(field(
        vcx,
        "user",
        "User",
        input(
            vcx,
            &d.user,
            "user",
            "User",
            "postgres",
            user_err.is_some(),
            ignored,
            |s| edit_of(s, |d| Some(&mut d.user)),
        ),
        user_err,
        None,
    ));
    let db_err = err(Field::Database);
    let database = half(field(
        vcx,
        "database",
        "Database",
        input(
            vcx,
            &d.database,
            "database",
            "Database",
            "postgres",
            db_err.is_some(),
            ignored,
            |s| edit_of(s, |d| Some(&mut d.database)),
        ),
        db_err,
        None,
    ));

    let mut env = col()
        .key(key("env"))
        .role("group")
        .label("Extra environment")
        .w_full()
        .gap(6.0)
        .child(
            text("Extra environment")
                .font(k.ty.small_medium)
                .color(k.c.text_base)
                .a11y_hidden(),
        );
    for (i, e) in d.env.iter().enumerate() {
        let part = Field::Env(i).part();
        let e_err = err(Field::Env(i));
        let remove = IconButton::new(k.glyph.close)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .label("Remove row")
            .help("Remove row")
            .disabled(ignored)
            .on_press(move |s: &mut AppState| {
                if let Some(d) = s.local_postgres.start.as_mut()
                    && i < d.env.len()
                {
                    d.env.remove(i);
                }
            })
            .build(k)
            .key(key(&format!("{part}/remove")));
        let line = row()
            .key(key(&part))
            .w_full()
            .gap(6.0)
            .center_y()
            .child(
                input(
                    vcx,
                    e,
                    &part,
                    "KEY=VALUE",
                    "KEY=VALUE",
                    e_err.is_some(),
                    ignored,
                    move |s| edit_of(s, |d| d.env.get_mut(i)),
                )
                .grow(1.0)
                .w(0.0),
            )
            .child(remove);
        env = env.child(line);
        if let Some(m) = e_err {
            env = env.child(
                text(m)
                    .key(key(&format!("{part}/error")))
                    .role("alert")
                    .font(k.ty.small)
                    .color(k.c.danger.fg)
                    .wrap(),
            );
        }
    }
    env = env
        .child(
            row().w_full().child(
                Button::new("Add variable")
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Small)
                    .disabled(ignored)
                    .on_press(|s: &mut AppState| {
                        if let Some(d) = s.local_postgres.start.as_mut() {
                            d.env.push(TextEdit::new(""));
                        }
                    })
                    .build(k)
                    .key(key("env/add")),
            ),
        )
        .child(
            text("POSTGRES_PASSWORD isn't accepted here: clickhousectl generates the password and shows it once.")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .wrap(),
        );

    let mut body = col()
        .key(KEY)
        .w_full()
        .px(16.0)
        .pb(16.0)
        .gap(12.0)
        .child(name)
        .child(version);
    if resume {
        body = body.child(
            text(format!(
                "{} on pg{} exists: clickhousectl resumes it with its stored port, user, database and environment.",
                form.label(),
                form.chosen_major()
            ))
            .key(key("resume"))
            .role("status")
            .font(k.ty.small)
            .color(k.c.text_muted)
            .wrap(),
        );
    }
    body = body
        .child(
            row()
                .w_full()
                .gap(12.0)
                .items_start()
                .child(port)
                .child(wait),
        )
        .child(
            row()
                .w_full()
                .gap(12.0)
                .items_start()
                .child(user)
                .child(database),
        )
        .child(env);
    if let Some(e) = &d.error {
        body = body.child(
            text(e.clone())
                .key(key("error"))
                .role("alert")
                .font(k.ty.ui)
                .color(k.c.danger.fg)
                .wrap(),
        );
    }
    body = body.child(match &built {
        Ok(argv) => crate::shell::command_card(
            k,
            &InvocationSpec::mutating(argv.clone()).display(),
            key("preview/copy"),
        )
        .key(key("preview"))
        .role("group")
        .label(InvocationSpec::mutating(argv.clone()).display()),
        Err(_) => text("Fix the fields above to see the command")
            .key(key("preview"))
            .font(k.ty.small)
            .color(k.c.text_muted),
    });

    let mut buttons = row().w_full().gap(8.0).center_y();
    if let Some(j) = d.job.and_then(|id| s.jobs.runner.job(id)) {
        let line = format!(
            "{} · {}…",
            j.spec.title,
            j.step_label().unwrap_or("Starting")
        );
        buttons = buttons.child(
            row()
                .key(key("running"))
                .role("status")
                .label(line.clone())
                .gap(8.0)
                .center_y()
                .shrink()
                .child(Spinner::new().size(14.0).build(k).a11y_hidden())
                .child(
                    text(line)
                        .font(k.ty.ui)
                        .color(k.c.text_muted)
                        .truncate()
                        .a11y_hidden(),
                ),
        );
    }
    buttons = buttons
        .child(rune::spacer())
        .child(
            Button::new(if busy { "Close" } else { "Cancel" })
                .variant(ButtonVariant::Outline)
                .on_press(close)
                .build(k)
                .key(key("cancel")),
        )
        .child(
            Button::new(if busy { "Starting…" } else { "Start" })
                .variant(ButtonVariant::Submit)
                .disabled(busy || built.is_err())
                .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                    submit(s);
                    tx.wake_after(Duration::ZERO);
                })
                .build(k)
                .key(key("submit")),
        );
    body = body.child(buttons);
    KitDialog::new(KEY, "Start a Postgres server")
        .description(format!(
            "In {} · runs in Docker",
            abbreviate_home(&d.project)
        ))
        .open(true)
        .fit()
        .width(540.0)
        .click_outside(!busy)
        .on_close(close)
        .child(body)
        .mount(k, vcx.layer);
}
