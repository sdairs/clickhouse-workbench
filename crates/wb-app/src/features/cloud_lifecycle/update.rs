//! Update…: rename (`--new-name`), add an IP allow entry (`--add-ip-allow CIDR[=DESC]`), remove
//! existing ones (a checkbox per `ipAccessList` entry, `--remove-ip-allow SOURCE`), the release
//! channel (`--release-channel`), add tags (`--add-tag K[=V]`, comma-separated) or remove tags (a
//! checkbox per tag, `--remove-tag`) — not both in one update, which chctl rejects — and the
//! MySQL endpoint (`--enable-endpoint mysql` / `--disable-endpoint mysql`). Only changed fields
//! become flags ([`update_flags`]). Removing every allow entry warns that an empty list is not
//! "closed": check the result's `ipAccessList`.

use rune::{El, TextEdit, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Checkbox, Dialog, SegmentedControl, Switch, TextInput};
use wb_chctl::models::cloud_services::Service;

use super::ui::{self, FieldError};
use crate::feature::ViewCtx;
use crate::features::cloud_create::args::valid_cidr;
use crate::state::AppState;
use crate::widgets::modal::Modal as _;

pub const KEY: &str = "cloud_lifecycle/update-dialog";
/// The release channels `--release-channel` takes.
pub const CHANNELS: [&str; 3] = ["slow", "default", "fast"];
pub const TAGS_BOTH: &str = "Add and remove tags in separate updates";
pub const EMPTY_ALLOW: &str = "Removing every entry leaves an empty allow list, which is not \
     \"closed\": check the result's ipAccessList.";

/// What the dialog edits.
#[derive(Clone, Debug, Default)]
pub struct UpdateForm {
    pub name: TextEdit,
    pub ip_add: TextEdit,
    pub ip_add_description: TextEdit,
    /// One per `ipAccessList` entry: remove it.
    pub ip_remove: Vec<bool>,
    pub channel: Option<String>,
    /// `KEY[=VALUE]`, comma-separated.
    pub tag_add: TextEdit,
    /// One per tag: remove it.
    pub tag_remove: Vec<bool>,
    pub mysql: bool,
}

/// Whether the service has a MySQL endpoint.
pub fn has_mysql(svc: &Service) -> bool {
    svc.endpoints.iter().any(|e| e.protocol == "mysql")
}

impl UpdateForm {
    pub fn from_service(svc: &Service) -> Self {
        Self {
            name: TextEdit::new(svc.name.clone()),
            ip_remove: vec![false; svc.ip_access_list.len()],
            channel: svc.release_channel.clone(),
            tag_remove: vec![false; svc.tags.len()],
            mysql: has_mysql(svc),
            ..Self::default()
        }
    }
}

fn pair(out: &mut Vec<String>, flag: &str, v: impl Into<String>) {
    out.push(flag.to_owned());
    out.push(v.into());
}

/// The flags for what `form` changes against `current`, or its field errors.
pub fn update_flags(current: &Service, form: &UpdateForm) -> Result<Vec<String>, Vec<FieldError>> {
    let mut errs = Vec::new();
    let mut out = Vec::new();
    let name = form.name.text.trim();
    if name.is_empty() {
        errs.push(FieldError::new("name", "A service needs a name"));
    } else if name != current.name {
        pair(&mut out, "--new-name", name);
    }
    let cidr = form.ip_add.text.trim();
    if !cidr.is_empty() {
        if valid_cidr(cidr) {
            let desc = form.ip_add_description.text.trim();
            let v = if desc.is_empty() {
                cidr.to_owned()
            } else {
                format!("{cidr}={desc}")
            };
            pair(&mut out, "--add-ip-allow", v);
        } else {
            errs.push(FieldError::new(
                "ip-add",
                "Not an IPv4 or IPv6 address or CIDR",
            ));
        }
    }
    for (e, _) in current
        .ip_access_list
        .iter()
        .zip(&form.ip_remove)
        .filter(|(_, on)| **on)
    {
        pair(&mut out, "--remove-ip-allow", e.source.clone());
    }
    if let Some(c) = &form.channel
        && Some(c) != current.release_channel.as_ref()
    {
        pair(&mut out, "--release-channel", c.clone());
    }
    let adds: Vec<&str> = form
        .tag_add
        .text
        .split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect();
    let removes: Vec<String> = current
        .tags
        .iter()
        .zip(&form.tag_remove)
        .filter(|(_, on)| **on)
        .map(|(t, _)| {
            if t.value.is_empty() {
                t.key.clone()
            } else {
                format!("{}={}", t.key, t.value)
            }
        })
        .collect();
    if !adds.is_empty() && !removes.is_empty() {
        errs.push(FieldError::new("tag-add", TAGS_BOTH));
    } else if adds.iter().any(|t| t.starts_with('=')) {
        errs.push(FieldError::new("tag-add", "A tag needs a key"));
    } else {
        for t in adds {
            pair(&mut out, "--add-tag", t);
        }
        for t in removes {
            pair(&mut out, "--remove-tag", t);
        }
    }
    if form.mysql != has_mysql(current) {
        let flag = if form.mysql {
            "--enable-endpoint"
        } else {
            "--disable-endpoint"
        };
        pair(&mut out, flag, "mysql");
    }
    if errs.is_empty() { Ok(out) } else { Err(errs) }
}

/// `cloud service update <id> <changed flags> --org-id <org> --json`.
pub fn update_args(
    org: &str,
    current: &Service,
    form: &UpdateForm,
) -> Result<Vec<String>, Vec<FieldError>> {
    let flags = update_flags(current, form)?;
    Ok(super::jobs::args("update", org, &current.id, &flags))
}

/// Every allow entry ticked for removal and none added.
pub fn empties_allow_list(current: &Service, form: &UpdateForm) -> bool {
    !current.ip_access_list.is_empty()
        && form.ip_remove.iter().all(|on| *on)
        && form.ip_add.text.trim().is_empty()
}

/// The confirm dialog's lines: one per flag.
pub fn changes(flags: &[String]) -> Vec<String> {
    flags
        .chunks(2)
        .filter_map(|p| match p {
            [f, v] => Some(match f.as_str() {
                "--new-name" => format!("Rename to {v}"),
                "--add-ip-allow" => format!("Allow {v}"),
                "--remove-ip-allow" => format!("Stop allowing {v}"),
                "--release-channel" => format!("Release channel: {v}"),
                "--add-tag" => format!("Add tag {v}"),
                "--remove-tag" => format!("Remove tag {v}"),
                "--enable-endpoint" => format!("Enable the {v} endpoint"),
                "--disable-endpoint" => format!("Disable the {v} endpoint"),
                other => format!("{other} {v}"),
            }),
            _ => None,
        })
        .collect()
}

// ── the dialog ───────────────────────────────────────────────────────────────

fn edit(s: &mut AppState, f: impl FnOnce(&mut UpdateForm)) {
    if let Some(x) = s
        .cloud_lifecycle
        .update
        .as_mut()
        .and_then(|d| d.form.as_mut())
    {
        f(x);
    }
    s.cloud_lifecycle.changed();
}

fn ed(s: &mut AppState, f: fn(&mut UpdateForm) -> &mut TextEdit) -> &mut TextEdit {
    let st = &mut s.cloud_lifecycle;
    match st.update.as_mut().and_then(|d| d.form.as_mut()) {
        Some(x) => f(x),
        None => &mut st.scratch,
    }
}

fn input(
    vcx: &ViewCtx<'_>,
    edit: &TextEdit,
    key: &str,
    ph: &str,
    invalid: bool,
    access: fn(&mut UpdateForm) -> &mut TextEdit,
) -> El {
    TextInput::new(edit)
        .placeholder(ph)
        .label(ph)
        .invalid(invalid)
        .on_edit(move |s: &mut AppState| ed(s, access))
        .build(vcx.th.kit)
        .w_full()
        .key(format!("{KEY}/{key}"))
}

fn check(
    label: String,
    on: bool,
    key: String,
    toggle: impl Fn(&mut UpdateForm) + 'static,
    vcx: &ViewCtx<'_>,
) -> El {
    Checkbox::new(on)
        .label(label)
        .on_toggle(move |s: &mut AppState| edit(s, &toggle))
        .build(vcx.th.kit)
        .key(key)
}

/// The dialog, while open.
pub fn overlay(s: &AppState, vcx: &mut ViewCtx<'_>) {
    let Some(d) = &s.cloud_lifecycle.update else {
        return;
    };
    let k = vcx.th.kit;
    let mut body = col().key(KEY).w_full().px(16.0).pb(16.0).gap(14.0);
    let (Some(f), Some(cur)) = (&d.form, &d.current) else {
        body = body
            .child(ui::loading_or_error(vcx, KEY, d.error.as_deref()))
            .child(ui::footer(vcx, KEY, None, close));
        return build(vcx, &d.name, body);
    };
    let res = update_flags(cur, f);
    let errs: Vec<FieldError> = res.as_ref().err().cloned().unwrap_or_default();
    let err =
        |field: &'static str| ui::error_of(&errs, field).map(|m| (format!("{KEY}/{field}"), m));
    body = body.child(ui::field(
        vcx,
        "Name",
        input(
            vcx,
            &f.name,
            "name",
            "Service name",
            err("name").is_some(),
            |f| &mut f.name,
        ),
        err("name"),
        None,
    ));
    // IP access: the current entries (tick to remove), then one to add.
    let mut ips = col().key(format!("{KEY}/ip-remove")).w_full().gap(4.0);
    for (i, e) in cur.ip_access_list.iter().enumerate() {
        let label = match e.description.as_deref().filter(|d| !d.is_empty()) {
            Some(d) => format!("Remove {} ({d})", e.source),
            None => format!("Remove {}", e.source),
        };
        let on = f.ip_remove.get(i).copied().unwrap_or(false);
        ips = ips.child(check(
            label,
            on,
            format!("{KEY}/ip-remove/{i}"),
            move |f| {
                if let Some(x) = f.ip_remove.get_mut(i) {
                    *x = !*x;
                }
            },
            vcx,
        ));
    }
    if cur.ip_access_list.is_empty() {
        ips = ips.child(
            text("No allow entries: chctl treats the list as open.")
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
    }
    let add = row()
        .w_full()
        .gap(8.0)
        .child(col().w(0.0).grow(1.0).child(input(
            vcx,
            &f.ip_add,
            "ip-add",
            "Add a CIDR, e.g. 198.51.100.0/24",
            err("ip-add").is_some(),
            |f| &mut f.ip_add,
        )))
        .child(col().w(160.0).child(input(
            vcx,
            &f.ip_add_description,
            "ip-add/description",
            "Description",
            false,
            |f| &mut f.ip_add_description,
        )));
    let warn = empties_allow_list(cur, f).then_some(EMPTY_ALLOW);
    let mut ip_col = col().w_full().gap(6.0).child(ips).child(add);
    if let Some(w) = warn {
        ip_col = ip_col.child(
            text(w)
                .key(format!("{KEY}/ip-empty"))
                .role("alert")
                .font(k.ty.small)
                .color(k.c.danger.fg)
                .wrap(),
        );
    }
    body = body.child(ui::field(
        vcx,
        "IP access list",
        ip_col,
        err("ip-add"),
        None,
    ));
    let pick = f
        .channel
        .as_deref()
        .and_then(|c| CHANNELS.iter().position(|x| *x == c));
    let channel = SegmentedControl::new(&CHANNELS, pick)
        .label("Release channel")
        .fit()
        .on_pick(|s: &mut AppState, i: usize, _: &mut Tx| {
            edit(s, |f| f.channel = CHANNELS.get(i).map(|c| (*c).to_owned()));
        })
        .build(k)
        .key(format!("{KEY}/channel"));
    body = body.child(ui::field(
        vcx,
        "Release channel",
        channel,
        None,
        Some("fast: production services only."),
    ));
    let mut tags = col().key(format!("{KEY}/tag-remove")).w_full().gap(4.0);
    for (i, t) in cur.tags.iter().enumerate() {
        let shown = if t.value.is_empty() {
            t.key.clone()
        } else {
            format!("{}={}", t.key, t.value)
        };
        let on = f.tag_remove.get(i).copied().unwrap_or(false);
        tags = tags.child(check(
            format!("Remove {shown}"),
            on,
            format!("{KEY}/tag-remove/{i}"),
            move |f| {
                if let Some(x) = f.tag_remove.get_mut(i) {
                    *x = !*x;
                }
            },
            vcx,
        ));
    }
    let tag_col = col().w_full().gap(6.0).child(tags).child(input(
        vcx,
        &f.tag_add,
        "tag-add",
        "Add tags: key=value, key2",
        err("tag-add").is_some(),
        |f| &mut f.tag_add,
    ));
    body = body.child(ui::field(
        vcx,
        "Tags",
        tag_col,
        err("tag-add"),
        Some(TAGS_BOTH),
    ));
    body = body.child(
        Switch::new(f.mysql)
            .label("MySQL endpoint")
            .on_toggle(|s: &mut AppState| edit(s, |f| f.mysql = !f.mysql))
            .build(k)
            .key(format!("{KEY}/mysql")),
    );
    let apply = match &res {
        Ok(flags) if !flags.is_empty() => update_args(&d.org, cur, f).ok(),
        _ => None,
    };
    if let Some(a) = &apply {
        body = body.child(ui::command(
            vcx,
            &wb_core::jobs::InvocationSpec::read(a.clone()).display(),
            format!("{KEY}/command"),
        ));
    }
    let apply_btn = Button::new("Apply…")
        .variant(ButtonVariant::Submit)
        .disabled(apply.is_none())
        .on_press(|s: &mut AppState| super::confirm_update(s))
        .build(k)
        .key(format!("{KEY}/apply"));
    body = body.child(ui::footer(vcx, KEY, Some(apply_btn), close));
    build(vcx, &d.name, body);
}

fn build(vcx: &mut ViewCtx<'_>, name: &str, body: El) {
    Dialog::new(KEY, format!("Update {name}"))
        .open(true)
        .fit()
        .width(560.0)
        .click_outside(false)
        .on_close(close)
        .child(body)
        .mount(vcx.th.kit, vcx.layer);
}

pub fn close(s: &mut AppState) {
    s.cloud_lifecycle.update = None;
    s.cloud_lifecycle.changed();
}
