//! One sidebar section per group, "Remote · <group>", rows by name: status dot, name, env badge
//! (or WB-022's suggestion), detail per WB-021's table (`24.12`, `unreachable · 3m`, `never
//! reached`, `auth failed`; a faint "retrying" after one failure). No remotes at all: a "Remote"
//! section with one row, "Register a self-hosted server…" (`remotes/empty`). Right-click on a row
//! selects it and opens `remotes/menu`: Edit, Retry and Delete, disabled ones with their reason.

use rune::{El, Icon, PointerPress, Tx, el, row, text};
use rune_kit::shell::RowStatus;
use rune_kit::{ControlSize, IconButton, IconButtonVariant, MenuItem, SidebarRow, SidebarSection};
use uuid::Uuid;
use wb_core::remotes::{HealthState, RemoteTarget, row_detail, status_for};
use wb_core::{Status, TargetId};

use crate::feature::{Selection, ViewCtx};
use crate::features::env_tags::{badge, suggest_ui};
use crate::shell;
use crate::state::AppState;
use crate::theme::{self, StatusHue};

use crate::action::Action;

use super::FEATURE_ID;

/// The row context menu's key.
pub const MENU: &str = "remotes/menu";

/// + (rune-kit has no plus glyph).
static PLUS: Icon = Icon {
    name: "wb-remotes-plus",
    view: 16.0,
    body: r#"<path d="M8 3.5V12.5M3.5 8H12.5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" fill="none"/>"#,
};

/// A group as an element-key part: `%` and `/` percent-encoded, like `TargetId::key()`.
pub fn group_key(group: &str) -> String {
    group.replace('%', "%25").replace('/', "%2F")
}

pub fn section_key(group: &str) -> String {
    format!("remotes/section/{}", group_key(group))
}

/// A row's key: `remotes/row/<target key>`.
pub fn row_key(id: Uuid) -> String {
    format!("remotes/row/{}", TargetId::Remote { id }.key())
}

/// The status dot's hue (02-ux vocabulary; never amber: a remote has no transitions).
pub fn status_hue(h: &HealthState) -> StatusHue {
    match status_for(h) {
        Status::Running => StatusHue::Running,
        Status::Unknown => StatusHue::Unknown,
        Status::Stopped => StatusHue::Stopped,
        _ => StatusHue::Failed,
    }
}

fn selected(s: &AppState, id: Uuid) -> bool {
    matches!(&s.shell.selection, Selection::Item { feature, id: i }
        if *feature == FEATURE_ID && *i == TargetId::Remote { id }.key())
}

pub fn select(s: &mut AppState, id: Uuid) {
    s.shell.selection = Selection::Item {
        feature: FEATURE_ID,
        id: TargetId::Remote { id }.key(),
    };
}

pub fn sections(s: &AppState, vcx: &mut ViewCtx<'_>) -> Vec<SidebarSection> {
    let groups = s.remotes.registry.groups();
    if groups.is_empty() {
        return vec![empty_section(s, vcx)];
    }
    groups.iter().map(|g| section(s, g, vcx)).collect()
}

fn add_button(vcx: &ViewCtx<'_>, group: Option<&str>, key: String) -> El {
    let group = group.map(str::to_owned);
    IconButton::new(&PLUS)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("Register a self-hosted server")
        .help("Register a self-hosted server")
        .on_press(move |s: &mut AppState| super::dialog::open_new(s, group.as_deref()))
        .build(vcx.th.kit)
        .key(key)
}

fn empty_section(s: &AppState, vcx: &ViewCtx<'_>) -> SidebarSection {
    let th = vcx.th;
    let r = SidebarRow::new("Register a self-hosted server…")
        .on_select(|s: &mut AppState, _: &mut Tx| super::dialog::open_new(s, None))
        .build(th.kit);
    SidebarSection::new("Remote")
        .key("remotes/section")
        .collapsed(!s.remotes.empty_expanded)
        .on_toggle(|s: &mut AppState, _: &mut Tx| {
            s.remotes.empty_expanded ^= true;
            s.remotes.changed();
        })
        .action(add_button(vcx, None, "remotes/section/add".into()))
        .row(shell::sidebar_row(th, r, false).key("remotes/empty"))
}

fn section(s: &AppState, group: &str, vcx: &mut ViewCtx<'_>) -> SidebarSection {
    let list = s.remotes.registry.in_group(group);
    let collapsed = s.remotes.collapsed.contains(group);
    let toggle = group.to_owned();
    let mut sec = SidebarSection::new(format!("Remote · {group}"))
        .key(section_key(group))
        .count(list.len())
        .collapsed(collapsed)
        .action(add_button(
            vcx,
            Some(group),
            format!("{}/add", section_key(group)),
        ))
        .on_toggle(move |s: &mut AppState, _: &mut Tx| {
            let c = &mut s.remotes.collapsed;
            if !c.remove(&toggle) {
                c.insert(toggle.clone());
            }
            s.remotes.changed();
        });
    for r in list {
        sec = sec.row(remote_row(s, r, vcx));
    }
    sec
}

fn remote_row(s: &AppState, r: &RemoteTarget, vcx: &mut ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let key = row_key(r.id);
    let h = s.remotes.probes.health(r.id);
    let is_sel = selected(s, r.id);
    let detail = row_detail(h, super::now(s));
    let mut b = SidebarRow::new(r.name.clone())
        .avatar(theme::status_dot(th.t, status_hue(h), false))
        .detail(detail)
        .selected(is_sel);
    let mut trailing = row().gap(4.0).center_y();
    let mut any = false;
    if h.retrying() {
        trailing = trailing.child(
            text("retrying")
                .key(format!("{key}/retrying"))
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
        any = true;
    }
    let target = s.inventory.store.get(&r.target_id());
    let env = target.and_then(|t| t.env.as_ref());
    if let Some(b) = badge::row_badge(&key, env, th) {
        trailing = trailing.child(b);
        any = true;
    } else if let Some(t) = target
        && let Some(sg) = suggest_ui::row_suggestion(s, vcx, &key, t)
    {
        trailing = trailing.child(sg);
        any = true;
    }
    if any {
        b = b.trailing(trailing);
    }
    if s.remotes.probes.is_in_flight(r.id) && matches!(h, HealthState::Unknown) {
        b = b.status(RowStatus::Busy);
    }
    let (on_sel, on_dbl) = (r.id, r.id);
    b = b
        .on_select(move |s: &mut AppState, _: &mut Tx| select(s, on_sel))
        .on_double_click(move |s: &mut AppState, _: &mut Tx| {
            select(s, on_dbl);
            super::dialog::open_edit(s, on_dbl);
        });
    let on_menu = r.id;
    shell::sidebar_row(th, b.build(k), is_sel)
        .key(key)
        .description(format!("{} {}", r.name, status_word(h)))
        .on_secondary_press(move |s: &mut AppState, press: PointerPress, tx: &mut Tx| {
            select(s, on_menu);
            s.remotes.menu = Some((on_menu, press));
            s.remotes.changed();
            tx.wake_after(std::time::Duration::ZERO);
        })
}

/// The row menu's actions, in order.
fn menu_actions() -> [&'static Action; 3] {
    [&super::EDIT, &super::RETRY, &super::DELETE]
}

fn close_menu(s: &mut AppState) {
    s.remotes.menu = None;
    s.remotes.changed();
}

/// The open row menu, at the pointer.
pub fn menu_overlay(s: &AppState, vcx: &mut ViewCtx<'_>) {
    let Some((id, point)) = s.remotes.menu else {
        return;
    };
    if s.remotes.registry.by_id(id).is_none() {
        return;
    }
    let mut menu = rune_kit::context_menu(
        MENU,
        el().key(MENU)
            .role("menu")
            .label("Remote actions")
            .size(0.0, 0.0),
        Some(point),
    )
    .on_close(close_menu);
    for a in menu_actions() {
        let mut item = MenuItem::new(a.title);
        match (a.enabled)(s) {
            Ok(()) => {
                let run = a.run;
                item = item.on_select_tx(move |s: &mut AppState, tx: &mut Tx| {
                    close_menu(s);
                    if (a.enabled)(s).is_ok() {
                        run(s, tx);
                    }
                });
            }
            Err(why) => item = item.disabled(true).description(why),
        }
        menu = menu.item(item);
    }
    let trigger = menu.build(vcx.th.kit, vcx.layer);
    vcx.layer.push(trigger);
}

/// What the row's status reads as for screen readers and `--tree`.
fn status_word(h: &HealthState) -> &'static str {
    match status_for(h) {
        Status::Running => "running",
        Status::Unknown => "not probed yet",
        Status::Failed => "authentication failed",
        _ => "unreachable",
    }
}
