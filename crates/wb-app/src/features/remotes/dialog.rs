//! The Register / Edit dialog: name, group, host (a pasted `https://h:8443/` is split into host,
//! TLS and port), ports, TLS, CA certificate, user, password (keychain only), environment
//! (WB-022's picker) and default database; Test connection, Save, Cancel, and Delete when
//! editing.
//!
//! - Test connection probes the unsaved form ([`probe::start_test`]); a successful test is not
//!   needed to save. An edit with the password left blank tests with the saved one.
//! - Save validates, then writes the keychain entry (off the UI thread in a window), then the
//!   file; the new remote is probed at once.

use std::time::Duration;

use rune::{El, FileDialogOptions, FileDialogResult, TextEdit, Tx, col, row, text};
use rune_kit::{
    Button, ButtonVariant, Checkbox, Combobox, ComboboxOption, ControlSize, Dialog, Select,
    SelectAppearance, Spinner, Switch, TextInput,
};
use uuid::Uuid;
use wb_core::remotes::{DEFAULT_GROUP, RemoteTarget, SaveError, apply_password};
use wb_core::secrets::{Secret, SecretError};
use wb_core::{EnvTag, TargetId};
use wb_query::error::QueryError;

pub use super::form::{Form, TestState};
use super::probe::{self, ProbeOk, ProbeSpec};
use crate::feature::ViewCtx;
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::state::AppState;
use crate::widgets::modal::Modal as _;

pub const KEY: &str = "remotes/dialog";
const WIDTH: f32 = 600.0;
/// The group combobox's "use what I typed" option prefix.
const NEW_GROUP: &str = "new:";

/// Opens the dialog to register a remote, in `group` when given.
pub fn open_new(s: &mut AppState, group: Option<&str>) {
    s.remotes.dialog = Some(Form::blank(group));
    s.remotes.changed();
}

/// Opens the dialog on the registered remote `id`.
pub fn open_edit(s: &mut AppState, id: Uuid) {
    if let Some(r) = s.remotes.registry.by_id(id) {
        s.remotes.dialog = Some(Form::of(r));
        s.remotes.changed();
    }
}

/// Cancel: a new remote's env tag (set from the picker before saving) goes too.
pub fn close(s: &mut AppState) {
    if let Some(f) = s.remotes.dialog.take()
        && f.editing.is_none()
    {
        let tid = TargetId::Remote { id: f.id };
        if s.env_tags.tags.get(&tid).is_some() && s.env_tags.error.is_none() {
            s.env_tags.tags.clear(&tid);
            s.env_tags.tags.save_to(s.store.store().as_ref());
        }
    }
    s.remotes.changed();
}

fn form(s: &mut AppState) -> Option<&mut Form> {
    s.remotes.dialog.as_mut()
}

fn edit(s: &mut AppState, f: impl FnOnce(&mut Form)) {
    if let Some(d) = form(s) {
        f(d);
    }
    s.remotes.changed();
}

/// A field of the form, or the scratch field when the dialog has gone.
fn field_of(s: &mut AppState, f: fn(&mut Form) -> &mut TextEdit) -> &mut TextEdit {
    let st = &mut s.remotes;
    match st.dialog.as_mut() {
        Some(d) => f(d),
        None => &mut st.scratch,
    }
}

/// Splits a pasted URL as soon as it lands in the host field.
pub fn poll(s: &mut AppState) -> bool {
    match form(s) {
        Some(f) => f.split_host(false),
        None => false,
    }
}

/// Test connection on the form as it stands.
pub fn test(s: &mut AppState) {
    let Some(f) = form(s) else { return };
    f.split_host(true);
    let r = match f.remote() {
        Ok(r) => r,
        Err(e) => {
            f.test = TestState::Done { ok: false, line: e };
            s.remotes.changed();
            return;
        }
    };
    if r.host.is_empty() {
        f.test = TestState::Done {
            ok: false,
            line: "Enter a host first.".into(),
        };
        s.remotes.changed();
        return;
    }
    let mut spec = ProbeSpec::of(&r);
    let saved = if f.no_password {
        None
    } else if !f.password.text.is_empty() {
        spec.password = Some(Secret::new(f.password.text.clone()));
        None
    } else {
        f.had_password().then_some(r.id)
    };
    f.run_id += 1;
    f.test = TestState::Running;
    let run_id = f.run_id;
    if !probe::start_test(s, run_id, spec, saved) {
        edit(s, |f| {
            f.test = TestState::Done {
                ok: false,
                line: "Workbench isn't ready to connect yet.".into(),
            }
        });
        return;
    }
    s.remotes.changed();
}

/// A Test connection finished.
pub fn land_test(s: &mut AppState, run_id: u64, result: Result<ProbeOk, QueryError>) {
    if let Some(f) = form(s)
        && f.run_id == run_id
    {
        f.test = TestState::Done {
            ok: result.is_ok(),
            line: probe::result_line(&result),
        };
    }
}

/// Save: validate, keychain, then the file.
pub fn save(s: &mut AppState) {
    let Some(f) = form(s) else { return };
    if f.saving {
        return;
    }
    f.split_host(true);
    let r = match f.remote() {
        Ok(r) => r,
        Err(e) => {
            f.error = Some(e);
            s.remotes.changed();
            return;
        }
    };
    let change = f.password_change();
    if let Err(e) = s.remotes.registry.validate(&r) {
        edit(s, |f| f.error = Some(e.to_string()));
        return;
    }
    let secrets = super::secrets(s);
    let mut r = r;
    match super::probe_exec(s) {
        Some(h) => {
            let (tx, wake) = (s.remotes.tx.clone(), crate::services::wake(&s.services));
            edit(s, |f| {
                f.saving = true;
                f.error = None;
            });
            h.spawn_blocking(move || {
                let result = apply_password(secrets.as_ref(), &mut r, change);
                let _ = tx.send(super::Msg::Saved {
                    remote: Box::new(r),
                    result,
                });
                wake();
            });
        }
        None => {
            let result = apply_password(secrets.as_ref(), &mut r, change);
            land_saved(s, r, result);
        }
    }
}

/// The keychain half of a save finished: write the file, close, probe it now.
pub fn land_saved(s: &mut AppState, r: RemoteTarget, result: Result<(), SecretError>) {
    let fail = |s: &mut AppState, e: SaveError| {
        edit(s, |f| {
            f.saving = false;
            f.error = Some(e.to_string());
        })
    };
    if let Err(e) = result {
        return fail(s, SaveError::Secret(e));
    }
    let Some(store) = s.remotes.store().cloned() else {
        return fail(
            s,
            SaveError::Blocked(wb_core::remotes::ParseError {
                message: "no store".into(),
                line: None,
                col: None,
            }),
        );
    };
    let new = s.remotes.registry.by_id(r.id).is_none();
    let (id, name) = (r.id, r.name.clone());
    if let Err(e) = s.remotes.registry.commit(r, store.as_ref()) {
        return fail(s, e);
    }
    s.remotes.dialog = None;
    s.remotes.probes.watch(id);
    s.remotes.probes.retry(id);
    s.remotes.changed();
    s.shell.selection = crate::feature::Selection::Item {
        feature: super::FEATURE_ID,
        id: TargetId::Remote { id }.key(),
    };
    s.toasts.push(ToastSpec {
        key: "remotes-saved".into(),
        title: if new {
            format!("Registered {name}")
        } else {
            format!("Saved {name}")
        },
        body: None,
        kind: ToastKind::Success,
        action: None,
    });
}

/// "Choose…": the Open dialog filtered to PEM certificates.
fn choose_ca(_: &mut AppState, tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "Choose a CA certificate".into(),
        ..Default::default()
    }
    .filter("Certificates", &["pem", "crt"]);
    tx.open_file(
        options,
        |s: &mut AppState, result: FileDialogResult, _tx| {
            if let Ok(Some(path)) = result {
                edit(s, |f| f.ca.replace_text(path.display().to_string()));
            }
        },
    );
}

fn label(vcx: &ViewCtx<'_>, t: &str) -> El {
    let k = vcx.th.kit;
    text(t.to_owned())
        .font(k.ty.small_medium)
        .color(k.c.text_base)
}

/// A labelled control, keyed `remotes/dialog/<key>`.
fn field(vcx: &ViewCtx<'_>, key: &str, title: &str, control: El) -> El {
    col()
        .key(format!("{KEY}/{key}"))
        .grow(1.0)
        .shrink()
        .gap(6.0)
        .child(label(vcx, title))
        .child(control)
}

/// [`field`] at a fixed width (ports).
fn narrow(vcx: &ViewCtx<'_>, key: &str, title: &str, control: El) -> El {
    col()
        .key(format!("{KEY}/{key}"))
        .w(120.0)
        .gap(6.0)
        .child(label(vcx, title))
        .child(control)
}

fn input(
    vcx: &ViewCtx<'_>,
    edit: &TextEdit,
    key: &str,
    placeholder: &str,
    access: fn(&mut Form) -> &mut TextEdit,
) -> El {
    TextInput::new(edit)
        .placeholder(placeholder)
        .label(placeholder)
        .on_edit(move |s: &mut AppState| field_of(s, access))
        .build(vcx.th.kit)
        .w_full()
        .key(format!("{KEY}/{key}/input"))
}

fn group_combo(s: &AppState, f: &Form, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let mut groups = s.remotes.registry.groups();
    if !groups.iter().any(|g| g == DEFAULT_GROUP) {
        groups.push(DEFAULT_GROUP.to_owned());
    }
    if !groups.contains(&f.group) {
        groups.push(f.group.clone());
    }
    groups.sort();
    let mut options: Vec<ComboboxOption> = groups
        .iter()
        .map(|g| ComboboxOption::new(g.clone(), g.clone()))
        .collect();
    let typed = f.group_combo.search.text.trim().to_owned();
    if !typed.is_empty() && !groups.contains(&typed) {
        options.push(ComboboxOption::new(
            format!("{NEW_GROUP}{typed}"),
            format!("New group “{typed}”"),
        ));
    }
    let trigger = row()
        .w_full()
        .h(28.0)
        .px(10.0)
        .gap(6.0)
        .center_y()
        .radius(6.0)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(
            text(f.group.clone())
                .font(k.ty.ui)
                .color(k.c.text_base)
                .grow(1.0)
                .shrink()
                .truncate(),
        )
        .child(
            rune::icon(k.glyph.chevron_down, 16.0)
                .color(k.c.icon_muted)
                .a11y_hidden(),
        );
    Combobox::new(
        format!("{KEY}/group-combo"),
        &f.group_combo,
        &options,
        |s: &mut AppState| match s.remotes.dialog.as_mut() {
            Some(f) => &mut f.group_combo,
            None => &mut s.remotes.scratch_combo,
        },
    )
    .label("Group")
    .current(Some(&f.group))
    .search_placeholder("Search or type a new group")
    .empty_message("Type a group name")
    .width(240.0)
    .trigger(trigger)
    .on_choose(|s: &mut AppState, id: &str, _: &mut Tx| {
        let g = id.strip_prefix(NEW_GROUP).unwrap_or(id).to_owned();
        edit(s, |f| {
            f.group = g;
            f.group_combo.close();
            f.group_combo.search = TextEdit::new("");
        });
    })
    .build(k, vcx.layer)
}

/// WB-022's environment choices as a field-style select, its chevron at the right edge like
/// Group's (FU-12 11). Choosing tags the remote straight away, as `env_tags::picker` does.
fn env_field(s: &AppState, vcx: &mut ViewCtx<'_>, id: &TargetId) -> El {
    const NONE: &str = "None";
    let current = s.env_tags.tags.get(id);
    let mut options: Vec<String> = std::iter::once(NONE.to_owned())
        .chain(EnvTag::BUILT_IN.iter().map(|t| t.label().to_owned()))
        .collect();
    if let Some(EnvTag::Custom(l)) = current {
        options.push(l.clone());
    }
    let current_label = current.map_or(NONE, EnvTag::label).to_owned();
    let open = s.env_tags.picker.as_ref() == Some(id);
    let (toggle_id, choose_id) = (id.clone(), id.clone());
    Select::new("env_tags/picker", &options)
        .label("Environment")
        .appearance(SelectAppearance::Field)
        .current(Some(&current_label))
        .open(open)
        .on_toggle(move |s: &mut AppState| {
            s.env_tags.picker = if s.env_tags.picker.as_ref() == Some(&toggle_id) {
                None
            } else {
                Some(toggle_id.clone())
            };
        })
        .on_close(|s: &mut AppState| s.env_tags.picker = None)
        .on_choose(move |s: &mut AppState, v: &str, _: &mut Tx| {
            s.env_tags.picker = None;
            let tag = (v != NONE).then(|| EnvTag::custom(v).ok()).flatten();
            crate::features::env_tags::set(s, &choose_id, tag);
        })
        .build(vcx.th.kit, vcx.layer)
        .w_full()
}

fn test_line(f: &Form, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let c = &k.c;
    let key = format!("{KEY}/test-result");
    let (line, color, busy) = match &f.test {
        TestState::Idle => (
            "Not tested yet. Saving doesn't need a successful test.".to_owned(),
            c.text_faint,
            false,
        ),
        TestState::Running => ("Testing…".to_owned(), c.text_muted, true),
        TestState::Done { ok: true, line } => (line.clone(), c.success.fg, false),
        TestState::Done { ok: false, line } => (line.clone(), c.danger.fg, false),
    };
    let mut r = row()
        .key(key)
        .role("status")
        .label(line.clone())
        .w_full()
        .gap(8.0)
        .center_y();
    if busy {
        r = r.child(Spinner::new().size(14.0).build(k));
    }
    r.child(
        text(line)
            .font(k.ty.ui)
            .color(color)
            .wrap()
            .grow(1.0)
            .shrink()
            .a11y_hidden(),
    )
}

/// The dialog, while open.
pub fn overlay(s: &AppState, vcx: &mut ViewCtx<'_>) {
    let Some(f) = &s.remotes.dialog else { return };
    let k = vcx.th.kit;
    let c = &k.c;
    let mut popups: Vec<El> = Vec::new();
    let (group, env) = {
        let mut inner = ViewCtx {
            th: vcx.th,
            layer: &mut popups,
        };
        let tid = TargetId::Remote { id: f.id };
        (
            group_combo(s, f, &mut inner),
            env_field(s, &mut inner, &tid),
        )
    };
    let pair = |a: El, b: El| row().w_full().gap(12.0).child(a).child(b);
    let name = field(
        vcx,
        "name",
        "Name",
        input(vcx, &f.name, "name", "ch-shard-a", |f| &mut f.name),
    );
    let host = field(
        vcx,
        "host",
        "Host",
        input(
            vcx,
            &f.host,
            "host",
            "ch-a.db.internal or https://…:8443",
            |f| &mut f.host,
        ),
    );
    let port = narrow(
        vcx,
        "http-port",
        if f.tls { "HTTPS port" } else { "HTTP port" },
        input(vcx, &f.http_port, "http-port", "8443", |f| &mut f.http_port),
    );
    let native = narrow(
        vcx,
        "native-port",
        "Native port",
        input(vcx, &f.native_port, "native-port", "9440", |f| {
            &mut f.native_port
        }),
    );
    let tls = col().gap(6.0).child(label(vcx, "TLS")).child(
        Switch::new(f.tls)
            .label("TLS")
            .hide_label()
            .description("Always verified: system roots plus the CA, if any.")
            .on_toggle(|s: &mut AppState| edit(s, |f| f.set_tls(!f.tls)))
            .build(k)
            .key(format!("{KEY}/tls")),
    );
    let choose = Button::new("Choose…")
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small)
        .on_press_tx(choose_ca)
        .build(k)
        .key(format!("{KEY}/ca-choose"));
    let ca = col()
        .key(format!("{KEY}/ca"))
        .grow(1.0)
        .shrink()
        .gap(6.0)
        .child(label(vcx, "CA certificate (optional)"))
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .child(input(vcx, &f.ca, "ca", "PEM bundle", |f| &mut f.ca)),
                )
                .child(choose),
        );
    let user = field(
        vcx,
        "user",
        "User",
        input(vcx, &f.user, "user", "default", |f| &mut f.user),
    );
    let pw_placeholder = if f.had_password() {
        "Leave blank to keep the saved one"
    } else {
        "Password"
    };
    let password = col()
        .key(format!("{KEY}/password"))
        .grow(1.0)
        .shrink()
        .gap(6.0)
        .child(label(vcx, "Password (saved in the keychain)"))
        .child(
            TextInput::new(&f.password)
                .placeholder(pw_placeholder)
                .label("Password")
                .disabled(f.no_password)
                .on_edit(|s: &mut AppState| field_of(s, |f| &mut f.password))
                .build(k)
                .w_full()
                .key(format!("{KEY}/password/input")),
        );
    let no_password = Checkbox::new(f.no_password)
        .label(if f.had_password() {
            "No password (deletes the saved one)"
        } else {
            "No password"
        })
        .on_toggle(|s: &mut AppState| edit(s, |f| f.no_password = !f.no_password))
        .build(k)
        .key(format!("{KEY}/no-password"));
    let database = field(
        vcx,
        "database",
        "Default database (optional)",
        input(vcx, &f.database, "database", "default", |f| &mut f.database),
    );
    let mut body = col()
        .key(KEY)
        .w_full()
        .px(16.0)
        .pb(16.0)
        .gap(12.0)
        .child(pair(
            name,
            col()
                .key(format!("{KEY}/group"))
                .grow(1.0)
                .shrink()
                .gap(6.0)
                .child(label(vcx, "Group"))
                .child(group),
        ))
        .child(
            row()
                .w_full()
                .gap(12.0)
                .child(host)
                .child(port)
                .child(native),
        )
        .child(tls)
        .child(ca)
        .child(pair(user, password))
        .child(no_password)
        .child(pair(
            col()
                .key(format!("{KEY}/env"))
                .grow(1.0)
                .shrink()
                .gap(6.0)
                .child(label(vcx, "Environment"))
                .child(env),
            database,
        ))
        .child(test_line(f, vcx));
    if let Some(e) = &f.error {
        body = body.child(
            col()
                .key(format!("{KEY}/error"))
                .role("alert")
                .label(e.clone())
                .w_full()
                .padding(10.0)
                .radius(6.0)
                .fill(c.danger.bg)
                .border(1.0, c.danger.border)
                .child(
                    text(e.clone())
                        .font(k.ty.ui)
                        .color(c.danger.fg)
                        .wrap()
                        .a11y_hidden(),
                ),
        );
    }
    let testing = f.test == TestState::Running;
    let mut buttons = row().w_full().gap(8.0).center_y().child(
        Button::new("Test connection")
            .variant(ButtonVariant::Outline)
            .disabled(testing)
            .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                test(s);
                tx.wake_after(Duration::ZERO);
            })
            .build(k)
            .key(format!("{KEY}/test")),
    );
    if let Some(r) = &f.editing {
        let id = r.id;
        buttons = buttons.child(
            Button::new("Delete…")
                .variant(ButtonVariant::Danger)
                .on_press(move |s: &mut AppState| {
                    s.remotes.confirm_delete = Some(id);
                    s.remotes.changed();
                })
                .build(k)
                .key(format!("{KEY}/delete")),
        );
    }
    buttons = buttons
        .child(rune::spacer())
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Outline)
                .on_press(close)
                .build(k)
                .key(format!("{KEY}/cancel")),
        )
        .child(
            Button::new(if f.saving { "Saving…" } else { "Save" })
                .variant(ButtonVariant::Submit)
                .disabled(f.saving)
                .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                    save(s);
                    tx.wake_after(Duration::ZERO);
                })
                .build(k)
                .key(format!("{KEY}/save")),
        );
    body = body.child(buttons);
    let title = match &f.editing {
        Some(r) => format!("Edit {}", r.name),
        None => "Register a self-hosted server".to_owned(),
    };
    Dialog::new("remotes/dialog-box", title)
        .open(true)
        .fit()
        .width(WIDTH)
        .click_outside(false)
        .on_close(close)
        .child(body)
        .mount(k, vcx.layer);
    vcx.layer.extend(popups);
}

/// "Delete <name>?": removes it from Workbench and its saved password; the server is untouched.
pub fn delete_overlay(s: &AppState, vcx: &mut ViewCtx<'_>) {
    let Some(id) = s.remotes.confirm_delete else {
        return;
    };
    let Some(r) = s.remotes.registry.by_id(id) else {
        return;
    };
    let k = vcx.th.kit;
    let body = col()
        .key("remotes/delete-confirm")
        .w_full()
        .px(16.0)
        .pb(16.0)
        .gap(14.0)
        .child(
            text("Removes it from Workbench and its saved password. The server is not touched.")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap(),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(rune::spacer())
                .child(
                    Button::new("Cancel")
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut AppState| {
                            s.remotes.confirm_delete = None;
                            s.remotes.changed();
                        })
                        .build(k)
                        .key("remotes/delete-confirm/cancel"),
                )
                .child(
                    Button::new("Delete")
                        .variant(ButtonVariant::Danger)
                        .on_press(move |s: &mut AppState| super::delete(s, id))
                        .build(k)
                        .key("remotes/delete-confirm/ok"),
                ),
        );
    Dialog::new("remotes/delete-box", format!("Delete {}?", r.name))
        .open(true)
        .fit()
        .width(420.0)
        .click_outside(false)
        .on_close(|s: &mut AppState| {
            s.remotes.confirm_delete = None;
            s.remotes.changed();
        })
        .child(body)
        .mount(k, vcx.layer);
}

/// The env tag the form's remote has (WB-022's picker sets it straight away).
#[allow(dead_code, reason = "read by tests")]
pub fn env_of(s: &AppState) -> Option<EnvTag> {
    let f = s.remotes.dialog.as_ref()?;
    s.env_tags.tags.get(&TargetId::Remote { id: f.id }).cloned()
}
