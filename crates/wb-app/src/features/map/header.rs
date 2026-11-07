//! The Map tab's header (WB-036, FU-21): lane toggles, the env filter, "Org: <name> · change in
//! the sidebar", the cap note and "Load 20 more", the reading spinner, the ClickPipes sign-in
//! warning, Refresh, Copy as Mermaid and fit.

use rune::{El, Tx, el, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Select, Spinner,
};
use wb_lineage::infra::Lane;

use super::view::{FIT_ICON, fit};
use crate::feature::ViewCtx;
use crate::features::fleet::filters::EnvFilter;
use crate::state::AppState;
use crate::theme::{StatusHue, Theme};

fn lane_toggle(s: &AppState, lane: Lane, th: &Theme) -> El {
    let k = th.kit;
    let on = !s.map.hidden.contains(&lane);
    let label = if on {
        format!("{} ✓", lane.title())
    } else {
        lane.title().to_owned()
    };
    let mut c = row()
        .key(format!("map/filter/lane/{}", lane.key()))
        .role("checkbox")
        .label(lane.title())
        .checked(on)
        .h(24.0)
        .px(9.0)
        .radius(k.radius.sm)
        .center()
        .child(
            text(label)
                .font(k.ty.small_medium)
                .color(if on { k.c.text_strong } else { k.c.text_muted })
                .a11y_hidden(),
        )
        .on_press(move |s: &mut AppState| super::toggle_lane(s, lane));
    c = if on {
        c.fill(k.c.layer_03).border(1.0, k.c.border_strong)
    } else {
        c.border(1.0, k.c.border_muted)
    };
    c
}

pub fn header(s: &AppState, vcx: &mut ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let labels: Vec<&str> = EnvFilter::ALL[..6].iter().map(|e| e.label()).collect();
    let env = Select::new("map/filter/env", &labels)
        .label("Environment")
        .width(120.0)
        .current(Some(s.map.env.label()))
        .open(s.map.env_open)
        .on_toggle(|s: &mut AppState| s.map.env_open = !s.map.env_open)
        .on_close(|s: &mut AppState| s.map.env_open = false)
        .on_choose(|s: &mut AppState, v: &str, _: &mut Tx| {
            if let Some(e) = EnvFilter::ALL.into_iter().find(|e| e.label() == v) {
                super::set_env(s, e);
            }
        })
        .build(k, vcx.layer);
    let mut bar = row()
        .key("map/header")
        .w_full()
        .min_h(40.0)
        .px(12.0)
        .py(6.0)
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(
            text("Map")
                .font(k.ty.ui_medium)
                .color(k.c.text_strong)
                .pr(8.0),
        );
    for lane in Lane::ALL {
        bar = bar.child(lane_toggle(s, lane, th));
    }
    bar = bar.child(env);
    let org = s.inventory.active_org_name();
    if !org.is_empty() {
        bar = bar.child(
            text(format!("Org: {org} · change in the sidebar"))
                .key("map/org")
                .font(k.ty.small)
                .color(k.c.text_muted),
        );
    }
    bar = bar.child(el().grow(1.0));
    let running = super::facts::running_cloud(s).len();
    if running > s.map.limit {
        let more = (running - s.map.limit).min(super::facts::PAGE);
        bar = bar
            .child(
                text(format!(
                    "Facts for {} of {running} running services",
                    s.map.limit
                ))
                .key("map/capped")
                .font(k.ty.small)
                .color(k.c.text_muted),
            )
            .child(
                Button::new(format!("Load {more} more"))
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Small)
                    .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                        super::facts::load_more(s);
                        tx.wake_after(std::time::Duration::ZERO);
                    })
                    .build(k)
                    .key("map/load-more"),
            );
    }
    let inflight = s.map.facts.inflight();
    if inflight > 0 {
        bar = bar.child(
            row()
                .key("map/loading")
                .role("status")
                .label("Reading facts")
                .gap(6.0)
                .center_y()
                .child(
                    Spinner::new()
                        .size(12.0)
                        .color(th.t.status(StatusHue::Transition))
                        .build(k)
                        .a11y_hidden(),
                )
                .child(
                    text(if inflight == 1 {
                        "Reading 1 target…".to_owned()
                    } else {
                        format!("Reading {inflight} targets…")
                    })
                    .font(k.ty.small)
                    .color(k.c.text_muted),
                ),
        );
    }
    if s.map.facts.entries.values().any(|e| e.pipes_need_sign_in) {
        bar = bar.child(
            row()
                .key("map/warning/pipes-auth")
                .role("button")
                .label("Sign in to see ClickPipes")
                .h(24.0)
                .px(8.0)
                .radius(k.radius.sm)
                .center()
                .fill(k.c.layer_02)
                .border(1.0, k.c.border_strong)
                .child(
                    text("Sign in to see ClickPipes")
                        .font(k.ty.small_medium)
                        .color(k.c.text_base)
                        .a11y_hidden(),
                )
                .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                    if let Some(a) = crate::action::find("cloud.sign-in")
                        && (a.enabled)(s).is_ok()
                    {
                        (a.run)(s, tx);
                    }
                }),
        );
    }
    bar.child(
        Button::new("Refresh")
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                super::facts::refresh(s);
                tx.wake_after(std::time::Duration::ZERO);
            })
            .build(k)
            .key("map/refresh"),
    )
    .child(
        Button::new("⧉ Copy as Mermaid")
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press_tx(|s: &mut AppState, tx: &mut Tx| tx.copy(super::mermaid(s)))
            .build(k)
            .key("map/copy-mermaid"),
    )
    .child(
        IconButton::new(&FIT_ICON)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .label("Fit map")
            .help("Fit map")
            .shortcut("⌘0")
            .on_press(|s: &mut AppState| {
                fit(s);
            })
            .build(k)
            .key("map/fit"),
    )
}
