//! The Start dialog's view: Name, Version (a combobox over WB-014's reads, plus typed text),
//! HTTP and TCP port, Config, Advanced (extra server args), the live command preview, and the
//! running job's status line. Popovers are built before the modal (rune-kit's portal rule).

use std::time::Duration;

use rune::{El, TextEdit, Tx, col, row, text};
use rune_kit::{
    Button, ButtonVariant, Combobox, ComboboxOption, ComboboxState, ControlSize,
    Dialog as KitDialog, IconButton, IconButtonVariant, Select, SelectAppearance, Spinner,
    TextInput,
};
use wb_core::jobs::InvocationSpec;
use wb_core::projects::abbreviate_home;

use super::errors::{FieldError, FieldKey, SafeRead};
use super::start::{Dialog, KEY, NO_CONFIG, close, start_args, submit};
use crate::feature::ViewCtx;
use crate::features::versions;
use crate::state::AppState;
use crate::widgets::modal::Modal as _;

// ── the dialog ───────────────────────────────────────────────────────────────

fn key(part: &str) -> String {
    format!("{KEY}/{part}")
}

/// The version combobox's options: Default, the channels, installed builds, downloadable
/// minors, the current choice, and what is typed in its search.
fn version_options(s: &AppState, d: &Dialog) -> Vec<ComboboxOption> {
    let mut out = Vec::new();
    let mut def = ComboboxOption::new("default", "Default");
    match (&s.versions.which.data, &s.versions.which.error) {
        (Some(w), _) => {
            def.label = format!(
                "Default ({})",
                wb_chctl::models::local_versions::short_version(&w.version)
            );
            def.detail = w.version.clone();
        }
        (None, Some(e)) if versions::no_default(e) => {
            def.label = "Default (installs latest)".to_owned();
        }
        _ => {}
    }
    out.push(def);
    for (c, detail) in [
        ("latest", "rolling master build"),
        ("stable", "channel"),
        ("lts", "channel"),
    ] {
        let mut o = ComboboxOption::new(c, c);
        o.detail = detail.to_owned();
        out.push(o);
    }
    if let Some(l) = &s.versions.installed.data {
        for v in &l.versions {
            let mut o = ComboboxOption::new(v.version.clone(), v.version.clone());
            o.detail = "installed".to_owned();
            out.push(o);
        }
    }
    if let Some(a) = &s.versions.available.data {
        for v in &a.versions {
            let mut o = ComboboxOption::new(v.version.clone(), v.version.clone());
            o.detail = if v.installed {
                "installed".to_owned()
            } else {
                "downloads".to_owned()
            };
            out.push(o);
        }
    }
    let has = |out: &[ComboboxOption], id: &str| out.iter().any(|o| o.id == id);
    if let Some(v) = d.version.as_deref()
        && !has(&out, v)
    {
        let mut o = ComboboxOption::new(v, v);
        o.detail = "typed".to_owned();
        out.push(o);
    }
    let typed = d.version_combo.search.text.trim().to_owned();
    if !typed.is_empty() && !has(&out, &typed) {
        let mut o = ComboboxOption::new(format!("typed:{typed}"), format!("Use {typed}"));
        o.detail = "typed".to_owned();
        out.push(o);
    }
    out
}

fn choose_version(s: &mut AppState, id: &str) {
    let Some(d) = s.local_lifecycle.start.as_mut() else {
        return;
    };
    d.version = match id {
        "default" => None,
        other => Some(other.strip_prefix("typed:").unwrap_or(other).to_owned()),
    };
    d.version_combo.close();
    d.version_combo.search = TextEdit::new("");
}

fn combo(s: &mut AppState) -> &mut ComboboxState {
    // The dialog is open whenever its combobox is drawn; a stray edit lands in a scratch state.
    match s.local_lifecycle.start.as_mut() {
        Some(d) => &mut d.version_combo,
        None => &mut s.local_lifecycle.scratch_combo,
    }
}

macro_rules! edit {
    ($field:ident) => {
        |s: &mut AppState| -> &mut TextEdit {
            match s.local_lifecycle.start.as_mut() {
                Some(d) => &mut d.$field,
                None => &mut s.local_lifecycle.scratch,
            }
        }
    };
}

/// A labelled field with its error and help under it.
fn field(
    vcx: &ViewCtx<'_>,
    part: &str,
    label: &str,
    control: El,
    error: Option<String>,
    extra: Option<El>,
    help: Option<String>,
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
    if let Some(x) = extra {
        f = f.child(x);
    }
    if let Some(h) = help {
        f = f.child(
            text(h)
                .key(key(&format!("{part}/help")))
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate(),
        );
    }
    f
}

fn input(
    vcx: &ViewCtx<'_>,
    edit: &TextEdit,
    part: &str,
    label: &str,
    placeholder: &str,
    invalid: bool,
    access: fn(&mut AppState) -> &mut TextEdit,
) -> El {
    TextInput::new(edit)
        .label(label.to_owned())
        .placeholder(placeholder.to_owned())
        .invalid(invalid)
        .on_edit(access)
        .on_submit(|s: &mut AppState, tx: &mut Tx| {
            submit(s);
            tx.wake_after(Duration::ZERO);
        })
        .build(vcx.th.kit)
        .w_full()
        .key(key(&format!("{part}/input")))
}

/// The one-line command card (the inspector's): `$ clickhousectl …`, cut with "…", the whole
/// command in its tooltip and the copy button.
pub fn command_card(vcx: &ViewCtx<'_>, key: String, cmd: String) -> El {
    let k = vcx.th.kit;
    let copy = cmd.clone();
    row()
        .key(key.clone())
        .role("group")
        .label(cmd.clone())
        .w_full()
        .gap(6.0)
        .center_y()
        .padding(8.0)
        .radius(6.0)
        .fill(k.c.layer_02)
        .border(1.0, k.c.border_muted)
        .child(
            text(format!("$ {cmd}"))
                .key(format!("{key}/text"))
                .font(k.ty.mono)
                .color(k.c.text_base)
                .selectable(true)
                .selection_color(k.selection())
                .truncate()
                .help_when_truncated(cmd)
                .grow(1.0)
                .shrink(),
        )
        .child(
            IconButton::new(k.glyph.copy)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label("Copy command")
                .help("Copy command")
                .on_press_tx(move |_: &mut AppState, tx: &mut Tx| tx.copy(copy.clone()))
                .build(k)
                .key(format!("{key}/copy")),
        )
}

/// A recovery command from an envelope: a button when it is a safe read (WB-013's allowlist),
/// else copyable text.
pub fn recovery(vcx: &ViewCtx<'_>, key: String, cmd: &str) -> El {
    let Some(read) = super::errors::safe_read(cmd) else {
        return command_card(vcx, key, cmd.to_owned());
    };
    let project = |s: &AppState| s.local_lifecycle.start.as_ref().map(|d| d.project.clone());
    Button::new(format!("Run: {}", cmd.trim_start_matches("clickhousectl ")))
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .on_press(move |s: &mut AppState| match read {
            SafeRead::ServerList { global } => {
                let sched = &mut s.inventory.scheduler;
                if global {
                    sched.refresh_now(&wb_core::RefreshKind::LocalGlobal);
                } else if let Some(p) = project(s) {
                    s.inventory
                        .scheduler
                        .refresh_now(&wb_core::RefreshKind::LocalProject(p));
                }
            }
            SafeRead::Configs => {
                s.local_lifecycle.configs.read = None;
                super::read_configs(s);
            }
            SafeRead::Versions => {
                versions::open_page(s);
            }
        })
        .build(vcx.th.kit)
        .key(key)
}

fn auto_port(vcx: &ViewCtx<'_>, f: FieldKey) -> El {
    let part = f.part();
    // A visible control (a ghost button read as plain text under the error).
    let b = Button::new("Use automatic port")
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small)
        .on_press(move |s: &mut AppState| {
            if let Some(d) = s.local_lifecycle.start.as_mut() {
                match f {
                    FieldKey::HttpPort => d.http = TextEdit::new(""),
                    _ => d.tcp = TextEdit::new(""),
                }
                d.server.retain(|(e, _)| e.field != f);
            }
        })
        .build(vcx.th.kit)
        .key(key(&format!("{part}/auto")));
    row().w_full().child(b)
}

/// The dialog, while open.
pub fn overlay(s: &AppState, vcx: &mut ViewCtx<'_>) {
    let Some(d) = &s.local_lifecycle.start else {
        return;
    };
    let k = vcx.th.kit;
    let form = d.form();
    let built = start_args(&form);
    let inline: &[FieldError] = match &built {
        Ok(_) => &[],
        Err(e) => e,
    };
    let err = |f: FieldKey| d.error_for(f, inline);
    let mut pops: Vec<El> = Vec::new();

    let name_err = err(FieldKey::Name);
    let name = field(
        vcx,
        "name",
        "Name",
        input(
            vcx,
            &d.name,
            "name",
            "Server name",
            "default",
            name_err.is_some(),
            edit!(name),
        ),
        name_err,
        None,
        Some("Blank: default, or a generated name if default is running".to_owned()),
    );

    let options = version_options(s, d);
    let current = d.version.clone().unwrap_or_else(|| "default".to_owned());
    let version_err = err(FieldKey::Version);
    let combo_el = Combobox::new(key("version/combo"), &d.version_combo, &options, combo)
        .label("Version")
        .current(Some(&current))
        .placeholder("Default")
        .search_placeholder("Search or type a version")
        .width(320.0)
        .on_choose(|s: &mut AppState, id: &str, _: &mut Tx| choose_version(s, id))
        .build(k, &mut pops)
        .w_full();
    let version_extra = d
        .version_command
        .as_ref()
        .filter(|_| version_err.is_some())
        .map(|c| recovery(vcx, key("version/command"), c));
    let version = field(
        vcx,
        "version",
        "Version",
        combo_el,
        version_err,
        version_extra,
        None,
    );

    let port_field = |part: &str,
                      label: &str,
                      edit: &TextEdit,
                      f: FieldKey,
                      placeholder: &str,
                      access: fn(&mut AppState) -> &mut TextEdit| {
        let e = err(f);
        let extra = (d.auto_port && d.error_for(f, &[]).is_some()).then(|| auto_port(vcx, f));
        field(
            vcx,
            part,
            label,
            input(vcx, edit, part, label, placeholder, e.is_some(), access),
            e,
            extra,
            None,
        )
        .grow(1.0)
        .w(0.0)
    };
    let ports = row()
        .w_full()
        .gap(12.0)
        .items_start()
        .child(port_field(
            "http-port",
            "HTTP port",
            &d.http,
            FieldKey::HttpPort,
            "8123 if free, else auto",
            edit!(http),
        ))
        .child(port_field(
            "tcp-port",
            "TCP port",
            &d.tcp,
            FieldKey::TcpPort,
            "9000 if free, else auto",
            edit!(tcp),
        ));

    let configs = &s.local_lifecycle.configs;
    let mut config_options: Vec<String> = vec![NO_CONFIG.to_owned()];
    if let Some(c) = &configs.data {
        config_options.extend(c.configs.iter().cloned());
    }
    let config_current = d.config.clone().unwrap_or_else(|| NO_CONFIG.to_owned());
    let select = Select::new(key("config/select"), &config_options)
        .label("Config")
        .appearance(SelectAppearance::Field)
        .current(Some(&config_current))
        .open(d.config_open)
        .on_toggle(|s: &mut AppState| {
            if let Some(d) = s.local_lifecycle.start.as_mut() {
                d.config_open = !d.config_open;
            }
        })
        .on_close(|s: &mut AppState| {
            if let Some(d) = s.local_lifecycle.start.as_mut() {
                d.config_open = false;
            }
        })
        .on_choose(|s: &mut AppState, v: &str, _: &mut Tx| {
            if let Some(d) = s.local_lifecycle.start.as_mut() {
                d.config_open = false;
                d.config = (v != NO_CONFIG).then(|| v.to_owned());
            }
        })
        .build(k, &mut pops)
        .w_full();
    let config_help = match (&configs.data, &configs.error) {
        (Some(c), _) => Some(format!("From {}", c.dir)),
        (None, Some(e)) => Some(format!("Couldn't list configs: {e}")),
        (None, None) => Some("Listing configs…".to_owned()),
    };
    let config = field(
        vcx,
        "config",
        "Config",
        select,
        err(FieldKey::Config),
        None,
        config_help,
    );

    let args_err = err(FieldKey::Args);
    let args_field = field(
        vcx,
        "args",
        "Extra server args",
        input(
            vcx,
            &d.args,
            "args",
            "Extra server args",
            "--listen_host=0.0.0.0",
            args_err.is_some(),
            edit!(args),
        ),
        args_err.clone(),
        None,
        Some("Passed to clickhouse-server after --, split like a shell".to_owned()),
    );
    // A visible ▸/▾ disclosure (the kit's Collapsible shows its arrow only on hover, so it read
    // as a heading), like `connections-error`'s "Details ▾".
    let open = d.advanced || args_err.is_some();
    let trigger = row()
        .key(key("advanced/toggle"))
        .role("button")
        .label("Advanced")
        .expanded(open)
        .focusable(true)
        .h(28.0)
        .gap(6.0)
        .center_y()
        .on_press(|s: &mut AppState| {
            if let Some(d) = s.local_lifecycle.start.as_mut() {
                d.advanced = !d.advanced;
            }
        })
        .child(
            rune::icon(
                if open {
                    k.glyph.triangle_down
                } else {
                    k.glyph.triangle_right
                },
                12.0,
            )
            .color(k.c.text_muted)
            .a11y_hidden(),
        )
        .child(
            text("Advanced")
                .font(k.ty.text_small_medium)
                .color(k.c.text_base)
                .a11y_hidden(),
        );
    let mut advanced = col().key(key("advanced")).w_full().child(trigger);
    if open {
        advanced = advanced.child(col().w_full().pt(4.0).child(args_field));
    }

    let preview = match &built {
        Ok(argv) => command_card(
            vcx,
            key("preview"),
            InvocationSpec::mutating(argv.clone()).display(),
        ),
        Err(_) => text("Fix the fields above to see the command")
            .key(key("preview"))
            .font(k.ty.small)
            .color(k.c.text_muted),
    };

    let busy = d.busy();
    let job = d.job.and_then(|id| s.jobs.runner.job(id));
    let mut buttons = row().w_full().gap(8.0).center_y();
    if let Some(j) = job {
        // The dialog already names the server: the step and "in progress" (02-ux's job word),
        // short enough to stay whole beside the buttons.
        let step = j.step_label().unwrap_or("Start");
        let line = format!("{step} · in progress");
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
    let cancel = Button::new(if busy { "Close" } else { "Cancel" })
        .variant(ButtonVariant::Outline)
        .on_press(close)
        .build(k)
        .key(key("cancel"));
    let blocked = d.blocked();
    let mut start = Button::new(if busy { "Starting…" } else { "Start" })
        .variant(ButtonVariant::Submit)
        .disabled(busy || built.is_err() || blocked)
        .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
            submit(s);
            tx.wake_after(Duration::ZERO);
        });
    if blocked {
        start = start.help("Change the field marked above first");
    }
    let start = start.build(k).key(key("submit"));
    buttons = buttons.child(rune::spacer()).child(cancel).child(start);

    let body = col()
        .key(KEY)
        .w_full()
        .px(16.0)
        .pb(16.0)
        .gap(12.0)
        .child(name)
        .child(version)
        .child(ports)
        .child(config)
        .child(advanced)
        .child(preview)
        .child(buttons);
    vcx.layer.extend(pops);
    KitDialog::new(KEY, "Start a ClickHouse server")
        .description(format!("In {}", abbreviate_home(&d.project)))
        .open(true)
        .fit()
        .width(520.0)
        .click_outside(!busy)
        .on_close(close)
        .child(body)
        .mount(k, vcx.layer);
}
