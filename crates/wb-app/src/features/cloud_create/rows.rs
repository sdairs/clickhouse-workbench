//! The Network step (access, address rows, the "Anywhere" acknowledgement) and the Options step
//! (release channel, tag rows, MySQL endpoint): the wizard's repeatable rows.

use rune::{El, Tx, col, row};
use rune_kit::{
    Button, ButtonVariant, Checkbox, ControlSize, IconButton, IconButtonVariant, RadioItem, Select,
    SelectAppearance, Switch,
};

use super::Wizard;
use super::args::{ANYWHERE, FieldError, FieldId};
use super::form::{Access, Channel, IpRow, TagRow};
use super::steps::{edit_form, error_of, error_text, field, input, keyed, label, select_toggle};
use crate::feature::ViewCtx;
use crate::state::AppState;

pub(super) fn network(w: &Wizard, errs: &[FieldError], vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let c = &k.c;
    let f = &w.form;
    let only = RadioItem::new("Only these addresses", f.access == Access::Only)
        .description("Connections from the listed IPv4 or IPv6 addresses and CIDR ranges.")
        .on_select(|s: &mut AppState| edit_form(s, |w| w.form.access = Access::Only))
        .build(k)
        .key("cloud_create/ip-only");
    let anywhere = RadioItem::new("Anywhere", f.access == Access::Anywhere)
        .description(format!(
            "Any IP ({ANYWHERE}): what clickhousectl does without --ip-allow."
        ))
        .on_select(|s: &mut AppState| edit_form(s, |w| w.form.access = Access::Anywhere))
        .build(k)
        .key("cloud_create/ip-anywhere");
    let mut out = col().w_full().gap(14.0).child(
        col()
            .role("radiogroup")
            .label("Access")
            .focus_group()
            .gap(10.0)
            .child(label(vcx, "Access"))
            .child(only)
            .child(anywhere),
    );
    match f.access {
        Access::Only => {
            let mut rows = col().key("cloud_create/ip").w_full().gap(8.0);
            for (i, r) in f.ip_rows.iter().enumerate() {
                let e = error_of(errs, FieldId::Ip(i));
                let line = row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(col().w(220.0).child(input(
                        vcx,
                        &r.cidr,
                        format!("cloud_create/ip/{i}"),
                        "203.0.113.0/24",
                        e.is_some(),
                        move |w| w.form.ip_rows.get_mut(i).map(|r| &mut r.cidr),
                    )))
                    .child(col().grow(1.0).shrink().child(input(
                        vcx,
                        &r.description,
                        format!("cloud_create/ip/{i}/description"),
                        "Description (optional)",
                        false,
                        move |w| w.form.ip_rows.get_mut(i).map(|r| &mut r.description),
                    )))
                    .child(
                        IconButton::new(k.glyph.close)
                            .variant(IconButtonVariant::GhostMuted)
                            .control_size(ControlSize::Small)
                            .label("Remove address")
                            .help("Remove address")
                            .on_press(move |s: &mut AppState| {
                                edit_form(s, |w| {
                                    if i < w.form.ip_rows.len() {
                                        w.form.ip_rows.remove(i);
                                    }
                                })
                            })
                            .build(k)
                            .key(format!("cloud_create/ip/{i}/remove")),
                    );
                rows = rows.child(line);
                if let Some(m) = e {
                    rows = rows.child(error_text(vcx, FieldId::Ip(i), m));
                }
            }
            rows = rows.child(
                row().child(
                    Button::new("Add address")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut AppState| {
                            edit_form(s, |w| w.form.ip_rows.push(IpRow::default()))
                        })
                        .build(k)
                        .key("cloud_create/ip/add"),
                ),
            );
            if let Some(m) = error_of(errs, FieldId::IpList) {
                rows = rows.child(error_text(vcx, FieldId::IpList, m));
            }
            out = out.child(rows);
        }
        Access::Anywhere => {
            let e = error_of(errs, FieldId::AnywhereAck);
            let mut ack = col()
                .w_full()
                .padding(12.0)
                .gap(8.0)
                .radius(6.0)
                .fill(c.layer_01)
                .border(1.0, if e.is_some() { c.danger.border } else { c.border_muted })
                .child(
                    Checkbox::new(f.anywhere_ack)
                        .label(format!(
                            "I understand this service will accept connections from any IP ({ANYWHERE})"
                        ))
                        .on_toggle(|s: &mut AppState| {
                            edit_form(s, |w| w.form.anywhere_ack = !w.form.anywhere_ack)
                        })
                        .build(k)
                        .key("cloud_create/ip-anywhere-ack"),
                );
            if let Some(m) = e {
                ack = ack.child(error_text(vcx, FieldId::AnywhereAck, m));
            }
            out = out.child(ack);
        }
    }
    out
}

pub(super) fn options(w: &Wizard, errs: &[FieldError], vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let f = &w.form;
    let mut labels = vec!["Not set"];
    labels.extend(Channel::ALL.iter().map(|c| c.as_str()));
    let channel = Select::new("cloud_create/channel-select", &labels)
        .appearance(SelectAppearance::Field)
        .label("Release channel")
        .width(200.0)
        .current(Some(f.channel.map_or("Not set", Channel::as_str)))
        .open(w.open_select == Some("channel"))
        .on_toggle(|s: &mut AppState| select_toggle(s, "channel"))
        .on_close(|s: &mut AppState| edit_form(s, |w| w.open_select = None))
        .on_choose(|s: &mut AppState, v: &str, _: &mut Tx| {
            let c = Channel::ALL.into_iter().find(|c| c.as_str() == v);
            edit_form(s, |w| {
                w.form.channel = c;
                w.open_select = None;
            });
        })
        .build(k, vcx.layer);
    let mut tags = col()
        .key("cloud_create/tags")
        .w_full()
        .gap(8.0)
        .child(label(vcx, "Tags"));
    for (i, t) in f.tags.iter().enumerate() {
        let e = error_of(errs, FieldId::Tag(i));
        tags = tags.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(col().w(200.0).child(input(
                    vcx,
                    &t.key,
                    format!("cloud_create/tag/{i}"),
                    "Key",
                    e.is_some(),
                    move |w| w.form.tags.get_mut(i).map(|t| &mut t.key),
                )))
                .child(col().grow(1.0).shrink().child(input(
                    vcx,
                    &t.value,
                    format!("cloud_create/tag/{i}/value"),
                    "Value (optional)",
                    false,
                    move |w| w.form.tags.get_mut(i).map(|t| &mut t.value),
                )))
                .child(
                    IconButton::new(k.glyph.close)
                        .variant(IconButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .label("Remove tag")
                        .help("Remove tag")
                        .on_press(move |s: &mut AppState| {
                            edit_form(s, |w| {
                                if i < w.form.tags.len() {
                                    w.form.tags.remove(i);
                                }
                            })
                        })
                        .build(k)
                        .key(format!("cloud_create/tag/{i}/remove")),
                ),
        );
        if let Some(m) = e {
            tags = tags.child(error_text(vcx, FieldId::Tag(i), m));
        }
    }
    tags = tags.child(
        row().child(
            Button::new("Add tag")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut AppState| edit_form(s, |w| w.form.tags.push(TagRow::default())))
                .build(k)
                .key("cloud_create/tag/add"),
        ),
    );
    let mysql = Switch::new(f.mysql)
        .label("MySQL endpoint")
        .description("Also accept MySQL-protocol clients (--enable-endpoint mysql).")
        .on_toggle(|s: &mut AppState| edit_form(s, |w| w.form.mysql = !w.form.mysql))
        .build(k)
        .key("cloud_create/mysql");
    col()
        .w_full()
        .gap(14.0)
        .child(field(
            vcx,
            "Release channel",
            keyed("cloud_create/channel", channel),
            None,
            Some("slow, default or fast: production services only."),
        ))
        .child(tags)
        .child(mysql)
}
