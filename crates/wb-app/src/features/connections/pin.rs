//! Pin as consumer (WB-037 "Pin as consumer"): a group's "Pin…" asks for a name (default: the
//! product) and saves a matcher (target, user, class, product, address) in wb-core's
//! `ConsumerStore`, written to `consumers.toml` at once. Pinned groups list first with a pin;
//! the inspector shows a group's raw variants and unpins. WB-036 reads the same store.

use rune::{TextEdit, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Dialog, TextInput};
use wb_core::TargetId;
use wb_core::consumers::ConsumerPin;

use super::KIND;
use super::classify::interface_name;
use super::rows::Group;
use crate::feature::{Inspector, Selection, ViewCtx};
use crate::features::query::status::fmt_bytes;
use crate::state::AppState;
use crate::widgets::modal::Modal as _;

/// The open "Pin as consumer" dialog.
pub struct PinDialog {
    pub target: TargetId,
    pub group: String,
    pub name: TextEdit,
}

fn group<'a>(s: &'a AppState, key: &str) -> Option<&'a Group> {
    s.connections.groups.iter().find(|g| g.key == key)
}

/// Opens the dialog for group `key` of the shown target.
pub fn open(s: &mut AppState, key: &str) {
    let Some(target) = s.connections.shown.clone() else {
        return;
    };
    let Some(g) = group(s, key) else {
        return;
    };
    let mut name = TextEdit::new(g.class.product.clone());
    name.set_caret(name.text.len());
    name.focused = true;
    s.connections.pin = Some(PinDialog {
        target,
        group: key.to_owned(),
        name,
    });
}

pub fn cancel(s: &mut AppState) {
    s.connections.pin = None;
}

/// Saves the pin and writes `consumers.toml`.
pub fn save(s: &mut AppState) {
    let Some(d) = s.connections.pin.take() else {
        return;
    };
    let name = d.name.text.trim().to_owned();
    let Some(g) = group(s, &d.group) else {
        return;
    };
    let pin = ConsumerPin::for_group(
        d.target,
        if name.is_empty() {
            g.class.product.clone()
        } else {
            name
        },
        &g.client_group(),
    );
    s.connections.consumers.add(pin);
    s.connections.consumers.save_to(s.store.store().as_ref());
    s.connections.dirty = true;
}

/// Unpins group `key` of the shown target.
pub fn unpin(s: &mut AppState, key: &str) {
    let Some(target) = s.connections.shown.clone() else {
        return;
    };
    let Some(id) = group(s, key)
        .and_then(|g| s.connections.consumers.matching(&target, &g.client_group()))
        .map(|p| p.id)
    else {
        return;
    };
    s.connections.consumers.remove(id);
    s.connections.consumers.save_to(s.store.store().as_ref());
    s.connections.dirty = true;
}

/// The pin naming group `g` on the shown target.
pub fn pin_of<'a>(s: &'a AppState, g: &Group) -> Option<&'a ConsumerPin> {
    let t = s.connections.shown.as_ref()?;
    s.connections.consumers.matching(t, &g.client_group())
}

fn name_edit(s: &mut AppState) -> &mut TextEdit {
    match &mut s.connections.pin {
        Some(d) => &mut d.name,
        None => &mut s.connections.scratch,
    }
}

pub fn overlay(s: &AppState, vcx: &mut ViewCtx<'_>) {
    let Some(d) = &s.connections.pin else {
        return;
    };
    let k = vcx.th.kit;
    let what = group(s, &d.group).map_or_else(String::new, |g| {
        format!("{} · {} · {}", g.class.product, g.user, g.address)
    });
    let body = col()
        .key("connections/pin-dialog")
        .w_full()
        .px(16.0)
        .pb(16.0)
        .gap(12.0)
        .child(
            text(format!(
                "Saves this client group as a named consumer: {what}. It lists first here and \
                 shows on the infrastructure map."
            ))
            .font(k.ty.ui)
            .color(k.c.text_muted)
            .wrap(),
        )
        .child(
            col()
                .gap(6.0)
                .child(text("Name").font(k.ty.small_medium).color(k.c.text_base))
                .child(
                    TextInput::new(&d.name)
                        .label("Consumer name")
                        .placeholder("orders-api")
                        .on_edit(name_edit)
                        .on_submit(|s: &mut AppState, _: &mut Tx| save(s))
                        .build(k)
                        .key("connections/pin-dialog/name"),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .justify_end()
                .child(
                    Button::new("Cancel")
                        .variant(ButtonVariant::Outline)
                        .on_press(cancel)
                        .build(k)
                        .key("connections/pin-dialog/cancel"),
                )
                .child(
                    Button::new("Pin consumer")
                        .variant(ButtonVariant::Submit)
                        .on_press(save)
                        .build(k)
                        .key("connections/pin-dialog/save"),
                ),
        );
    Dialog::new("connections/pin", "Pin as consumer")
        .open(true)
        .fit()
        .width(440.0)
        .on_close(cancel)
        .child(body)
        .mount(k, vcx.layer);
}

/// The selected group: what it is, its raw variants, pin and unpin.
pub fn inspector(s: &AppState, sel: &Selection, vcx: &mut ViewCtx<'_>) -> Option<Inspector> {
    let Selection::Item { feature, id } = sel else {
        return None;
    };
    if *feature != KIND {
        return None;
    }
    if let Some(q) = id.strip_prefix(super::LIVE_SEL) {
        return super::view::live_inspector(s, q, vcx);
    }
    let g = group(s, id)?;
    let k = vcx.th.kit;
    use super::view::{grouped, unit};
    use crate::features::cloud_services::inspector as grid;
    let f = |key: &str| format!("inspector/connections/summary/{key}");
    let label = |t: &str| text(t.to_owned()).font(k.ty.ui).color(k.c.text_muted);
    let pin = pin_of(s, g);
    let ifaces: Vec<String> = g.interfaces.iter().map(|i| interface_name(*i)).collect();
    // The label/value grid every inspector uses (FU-12 7).
    let mut fields = col().key(f("grid")).w_full().gap(8.0);
    if let Some(p) = pin {
        fields = fields.child(grid::field(
            vcx,
            f("consumer"),
            "Consumer",
            grid::value(vcx, p.name.clone()),
        ));
    }
    fields = fields
        .child(grid::field(
            vcx,
            f("client"),
            "Client",
            grid::value(
                vcx,
                format!("{} ({})", g.client_label(), g.class.class.label()),
            ),
        ))
        .child(grid::field(
            vcx,
            f("user"),
            "User",
            grid::value(vcx, g.user.clone()),
        ))
        .child(grid::field(
            vcx,
            f("address"),
            "Address",
            grid::value(vcx, g.address.clone()),
        ))
        .child(grid::field(
            vcx,
            f("interface"),
            "Interface",
            grid::value(vcx, ifaces.join(", ")),
        ))
        .child(grid::field(
            vcx,
            f("queries"),
            "Queries",
            grid::value(
                vcx,
                format!(
                    "{} · {}",
                    grouped(g.queries),
                    unit(&format!("{} errors", grouped(g.errors)))
                ),
            ),
        ))
        .child(grid::field(
            vcx,
            f("read"),
            "Read",
            grid::value(vcx, unit(&fmt_bytes(g.read_bytes))),
        ))
        .child(grid::field(
            vcx,
            f("written"),
            "Written",
            grid::value(vcx, unit(&format!("{} rows", grouped(g.written_rows)))),
        ))
        .child(grid::field(
            vcx,
            f("seen"),
            "Last seen",
            grid::value(vcx, g.last_seen.clone()),
        ));
    let mut body = col()
        .key("inspector/connections/summary")
        .w_full()
        .gap(12.0)
        .child(fields);
    if !g.tables.is_empty() {
        body = body.child(
            col()
                .key(f("tables"))
                .w_full()
                .gap(4.0)
                .child(label("Tables"))
                .child(
                    text(g.tables.join(", "))
                        .font(k.ty.ui)
                        .color(k.c.text_base)
                        .wrap()
                        .w_full()
                        .selectable(true),
                ),
        );
    }
    let variants = col()
        .key("inspector/connections/variants")
        .w_full()
        .gap(6.0)
        .children(g.variants.iter().enumerate().map(|(i, v)| {
            let raw = match (v.client_name.is_empty(), v.http_user_agent.is_empty()) {
                (false, false) => format!("{} · {}", v.client_name, v.http_user_agent),
                (false, true) => v.client_name.clone(),
                (true, false) => v.http_user_agent.clone(),
                (true, true) => "(no client name or user agent)".to_owned(),
            };
            col()
                .key(format!("inspector/connections/variant/{i}"))
                .w_full()
                .gap(2.0)
                .child(
                    text(raw)
                        .font(k.ty.mono)
                        .color(k.c.text_base)
                        .wrap()
                        .selectable(true),
                )
                .child(
                    text(format!(
                        "{} · {} queries · last {}",
                        interface_name(v.interface),
                        v.queries,
                        v.last_seen
                    ))
                    .font(k.ty.small)
                    .color(k.c.text_muted),
                )
        }));
    body = body.child(
        col()
            .w_full()
            .gap(4.0)
            .child(label(&format!("Raw clients ({})", g.variants.len())))
            .child(variants),
    );
    let key = g.key.clone();
    let action = if pin.is_some() {
        Button::new("Unpin consumer")
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Small)
            .on_press(move |s: &mut AppState| unpin(s, &key))
            .build(k)
            .key("connections/unpin")
    } else {
        Button::new("Pin as consumer…")
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Small)
            .on_press(move |s: &mut AppState| open(s, &key))
            .build(k)
            .key("connections/inspector-pin")
    };
    body = body.child(grid::action_row(
        "inspector/connections/summary/actions",
        [action],
    ));
    let commands = s
        .connections
        .shown
        .as_ref()
        .map(|t| super::view::inspector_commands(s, t))
        .unwrap_or_default();
    Some(Inspector {
        title: pin.map_or_else(|| g.class.product.clone(), |p| p.name.clone()),
        body,
        commands,
    })
}
