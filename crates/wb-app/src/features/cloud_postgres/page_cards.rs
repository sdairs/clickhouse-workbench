//! The Postgres Overview's cards and their small helpers (split from [`super::page`] to keep
//! files under 800 lines).

use rune::{El, Tx, col, row, text};
use rune_kit::{Collapsible, ControlSize, IconButton, IconButtonVariant};
use wb_chctl::models::cloud_postgres::PostgresService;

use super::page::PgPage;
use crate::feature::ViewCtx;
use crate::features::cloud_services::overview::OPEN_TO_ALL;
use crate::shell::TabId;
use crate::state::AppState;

pub(super) fn card(vcx: &ViewCtx<'_>, key: &str, title: &str, body: Vec<El>) -> El {
    let k = vcx.th.kit;
    col()
        .key(key)
        .role("group")
        .label(title.to_owned())
        .padding(12.0)
        .gap(6.0)
        .radius(8.0)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_weak)
        .child(
            text(title.to_owned())
                .role("heading")
                .font(k.ty.ui_medium)
                .color(k.c.text_strong),
        )
        .children(body)
}

/// Two cards side by side, each as tall as its content (a short Location card stays short).
pub(super) fn pair(a: El, b: El) -> El {
    let half = |e: El| e.grow(1.0).shrink().min_w(0.0).w(10.0);
    row()
        .w_full()
        .gap(12.0)
        .items_start()
        .child(half(a))
        .child(half(b))
}

pub(super) fn line(vcx: &ViewCtx<'_>, s: impl Into<String>) -> El {
    let k = vcx.th.kit;
    text(s.into()).font(k.ty.ui).color(k.c.text_base).wrap()
}

pub(super) fn kv(vcx: &ViewCtx<'_>, key: &str, value: impl Into<String>) -> El {
    kv_with(vcx, key, value, None)
}

pub(super) fn kv_with(
    vcx: &ViewCtx<'_>,
    key: &str,
    value: impl Into<String>,
    copy: Option<El>,
) -> El {
    let k = vcx.th.kit;
    let value = value.into();
    let mut r = row()
        .label(format!("{key}: {value}"))
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            text(key.to_owned())
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .w(110.0)
                .a11y_hidden(),
        )
        .child(
            text(value.clone())
                .font(k.ty.ui)
                .color(k.c.text_base)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .truncate()
                .help_when_truncated(value)
                .a11y_hidden(),
        );
    if let Some(c) = copy {
        r = r.child(c);
    }
    r
}

pub(super) fn copy_button(vcx: &ViewCtx<'_>, key: String, what: &str, value: String) -> El {
    let k = vcx.th.kit;
    IconButton::new(k.glyph.copy)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label(format!("Copy {what}"))
        .help(format!("Copy {what}"))
        .on_press_tx(move |_: &mut AppState, tx: &mut Tx| tx.copy(value.clone()))
        .build(k)
        .key(key)
}

pub(super) fn mono(vcx: &ViewCtx<'_>, s: impl Into<String>) -> El {
    let k = vcx.th.kit;
    text(s.into())
        .font(k.ty.mono)
        .color(k.c.text_base)
        .selectable(true)
        .selection_color(k.selection())
}

pub(super) fn or_dash(v: Option<&str>) -> String {
    v.filter(|v| !v.is_empty()).unwrap_or("—").to_owned()
}

pub(super) fn access(svc: &PostgresService, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let head = |t: &str, w: Option<f32>| {
        let e = text(t.to_owned())
            .font(k.ty.small_medium)
            .color(k.c.text_muted);
        match w {
            Some(w) => e.w(w),
            None => row()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(e.shrink().truncate()),
        }
    };
    let mut lines = Vec::new();
    if svc.ip_access_list.iter().any(|r| r.source == OPEN_TO_ALL) {
        lines.push(
            text("Open to all IPv4 addresses")
                .key("cloud_postgres/page/open-to-all")
                .role("alert")
                .font(k.ty.ui_medium)
                .color(k.c.warning.fg),
        );
    }
    if svc.ip_access_list.is_empty() {
        lines.push(line(
            vcx,
            "No IPv4 rules reported (blocked, or IPv6 rules only: the API lists IPv4 only)",
        ));
    } else {
        lines.push(
            row()
                .w_full()
                .gap(8.0)
                .a11y_hidden()
                .child(head("Source", Some(180.0)))
                .child(head("Ports", Some(110.0)))
                .child(head("Description", None)),
        );
    }
    for (i, r) in svc.ip_access_list.iter().enumerate() {
        let ports = r.port_range.clone().unwrap_or_default();
        let desc = r.description.clone().unwrap_or_default();
        lines.push(
            row()
                .key(format!("cloud_postgres/page/rule/{i}"))
                .role("row")
                .label(format!("{} {} {}", r.source, ports, desc))
                .w_full()
                .gap(8.0)
                .child(mono(vcx, r.source.clone()).w(180.0).a11y_hidden())
                .child(mono(vcx, ports).w(110.0).a11y_hidden())
                .child(
                    row().grow(1.0).shrink().min_w(0.0).a11y_hidden().child(
                        text(desc)
                            .font(k.ty.ui)
                            .color(k.c.text_muted)
                            .shrink()
                            .truncate()
                            .a11y_hidden(),
                    ),
                ),
        );
    }
    card(vcx, "cloud_postgres/page/access", "Access rules", lines).w_full()
}

pub(super) fn tags(svc: &PostgresService, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let body = if svc.tags.is_empty() {
        vec![line(vcx, "No tags")]
    } else {
        let mut r = row().w_full().gap(6.0).flex_wrap();
        for t in &svc.tags {
            let label = if t.value.is_empty() {
                t.key.clone()
            } else {
                format!("{}={}", t.key, t.value)
            };
            r = r.child(
                row()
                    .label(label.clone())
                    .h(20.0)
                    .px(6.0)
                    .center()
                    .radius(4.0)
                    .fill(k.c.layer_03)
                    .child(
                        text(label)
                            .font(k.ty.small_medium)
                            .color(k.c.text_muted)
                            .a11y_hidden(),
                    ),
            );
        }
        vec![r]
    };
    card(vcx, "cloud_postgres/page/tags", "Tags", body)
}

pub(super) fn raw(p: &PgPage, tab: TabId, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let mut c = Collapsible::new("All fields", p.raw_open).on_toggle(move |s: &mut AppState| {
        if let Some(p) = s.cloud_postgres.pages.get_mut(&tab) {
            p.raw_open ^= true;
            s.cloud_postgres.changed();
        }
    });
    if p.raw_open {
        let json = p
            .raw
            .as_ref()
            .and_then(|v| serde_json::to_string_pretty(v).ok())
            .unwrap_or_default();
        c = c.child(
            col()
                .w_full()
                .padding(10.0)
                .radius(6.0)
                .fill(k.c.layer_01)
                .child(mono(vcx, json).wrap()),
        );
    }
    c.build(k).key("cloud_postgres/page/raw")
}
