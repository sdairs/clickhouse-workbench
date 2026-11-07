//! One sidebar section per organization, "Cloud · <name>", ordered by name: a row per service
//! (status dot, name, env badge or suggestion, detail), warehouse members indented under their
//! primary, "No services" for an empty org, and a "Couldn't refresh" footer (rows dimmed) while
//! the org's list is stale.

use std::time::Duration;

use rune::{El, Tx, row};
use rune_kit::{
    Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, SidebarRow, SidebarSection,
};
use wb_core::{RefreshKind, Scope, ScopeHealth};

use crate::feature::{Selection, ViewCtx};
use crate::features::cloud_auth::WriteAbility;
use crate::features::env_tags::{badge, suggest_ui};
use crate::shell;
use crate::state::AppState;
use crate::theme;

use super::{FEATURE_ID, orgs, page, rows};

/// The write ability tooltip (WB-016).
pub const NEEDS_KEY: &str = "Needs an API key — OAuth is read-only";
/// The create wizard's action (WB-018), used when it is registered.
pub const CREATE_ACTION: &str = "cloud.create";

/// More rows for an org's section, after its ClickHouse services: how many targets, and their
/// rows. Registration point (append-only, one line each): WB-020's Postgres rows.
pub type OrgRows = fn(&AppState, &str, &mut ViewCtx<'_>) -> (usize, Vec<El>);
pub static ORG_ROWS: &[OrgRows] = &[crate::features::cloud_postgres::rows::org_rows];

pub fn section_key(org: &str) -> String {
    format!("cloud_services/section/{}", rows::org_key(org))
}

/// The selection id of an org's stale footer.
pub fn stale_id(org: &str) -> String {
    format!("stale:{org}")
}

pub fn sections(s: &AppState, vcx: &mut ViewCtx<'_>) -> Vec<SidebarSection> {
    let inv = &s.inventory;
    if checking_orgs(s) {
        return vec![checking_section(vcx)];
    }
    orgs::sorted(inv)
        .into_iter()
        .map(|o| section(s, &o.id, &o.name, vcx))
        .collect()
}

/// Cloud before the first org list lands (or while the credentials are checked), with no org
/// yet: the sidebar's "Cloud · Checking…" and the Fleet's loading card (FU-11).
pub fn checking_orgs(s: &AppState) -> bool {
    let auth = &s.cloud_auth;
    let inv = &s.inventory;
    if auth.needs_sign_in() || auth.failure().is_some() || !inv.orgs.is_empty() {
        return false;
    }
    let landed = inv.scheduler.completed_once(&wb_core::Lane {
        kind: RefreshKind::CloudOrgs,
        engine: None,
    });
    let checking = matches!(
        auth.check,
        crate::features::cloud_auth::state::Check::Unchecked
    ) || (auth.state().is_some() && !landed);
    checking && inv.scheduler.is_watched(&RefreshKind::CloudOrgs)
}

/// The "Cloud" section while [`checking_orgs`]: one faint ? row, "Checking…".
fn checking_section(vcx: &ViewCtx<'_>) -> SidebarSection {
    let th = vcx.th;
    let r = SidebarRow::new("Checking…")
        .avatar(theme::status_dot(th.t, theme::StatusHue::Unknown, false))
        .build(th.kit);
    SidebarSection::new("Cloud")
        .key("cloud_services/section/checking")
        .row(
            shell::sidebar_row(th, r, false)
                .key("cloud_services/checking")
                .opacity(0.8),
        )
}

fn selected(s: &AppState, id: &str) -> bool {
    matches!(&s.shell.selection, Selection::Item { feature, id: i } if *feature == FEATURE_ID && i == id)
}

fn select(s: &mut AppState, id: String) {
    s.shell.selection = Selection::Item {
        feature: FEATURE_ID,
        id,
    };
}

fn section(s: &AppState, org: &str, name: &str, vcx: &mut ViewCtx<'_>) -> SidebarSection {
    let th = vcx.th;
    let k = th.kit;
    let inv = &s.inventory;
    let health = inv.store.health(&Scope::CloudOrg(org.to_owned()));
    let stale = matches!(health, ScopeHealth::Stale { .. });
    let list = rows::ordered(inv.store.iter(), org);
    let (more, more_rows) = ORG_ROWS.iter().fold((0, Vec::new()), |(n, mut v), f| {
        let (m, r) = f(s, org, vcx);
        v.extend(r);
        (n + m, v)
    });
    let collapsed = s.cloud_services.collapsed.contains(org);
    let title = if name.is_empty() {
        "Cloud".to_owned()
    } else {
        format!("Cloud · {name}")
    };
    let toggle_org = org.to_owned();
    let mut sec = SidebarSection::new(title)
        .key(section_key(org))
        .count(list.len() + more)
        .collapsed(collapsed)
        .on_toggle(move |s: &mut AppState, _: &mut Tx| {
            super::toggle_collapsed(s, &toggle_org);
        });
    for (depth, t) in &list {
        let key = rows::row_key(&t.id);
        let sel_id = t.id.key();
        let is_sel = selected(s, &sel_id);
        let (hue, pulse) = rows::status_hue(t);
        let detail = rows::row_detail_at(t, *depth);
        let fit = rows::fit_detail(
            k,
            s.shell.sidebar.width(),
            *depth,
            &t.display_name,
            &detail,
            row_extras(s, t, k),
        );
        let mut r = SidebarRow::new(t.display_name.clone())
            .avatar(theme::status_dot(th.t, hue, pulse))
            .depth(*depth)
            .selected(is_sel);
        let mut trailing = row().gap(4.0).center_y();
        let mut any = false;
        match fit {
            rows::DetailFit::Full => r = r.detail(detail.clone()),
            rows::DetailFit::Lead(n) => {
                trailing = trailing.child(rows::lead_detail(k, &rows::lead(&detail, n)));
                any = true;
            }
            rows::DetailFit::Drop => {}
        }
        if let Some(b) = badge::row_badge(&key, t.env.as_ref(), th) {
            trailing = trailing.child(b);
            any = true;
        } else if let Some(sg) = suggest_ui::row_suggestion(s, vcx, &key, t) {
            trailing = trailing.child(sg);
            any = true;
        }
        if any {
            r = r.trailing(trailing);
        }
        let (on_sel, on_dbl) = (t.id.clone(), t.id.clone());
        r = r
            .on_select(move |s: &mut AppState, tx: &mut Tx| {
                // Pressing (or Return on) the selected row opens its page.
                if selected(s, &on_sel.key()) {
                    page::open(s, &on_sel);
                    tx.wake_after(Duration::ZERO);
                } else {
                    select(s, on_sel.key());
                }
            })
            .on_double_click(move |s: &mut AppState, tx: &mut Tx| {
                select(s, on_dbl.key());
                page::open(s, &on_dbl);
                tx.wake_after(Duration::ZERO);
            });
        let mut built = r.build(k);
        if fit != rows::DetailFit::Full && !detail.is_empty() {
            // The row still says its whole detail to screen readers and `--tree`.
            built = built.description(detail.clone());
        }
        let mut el = shell::sidebar_row(th, built, is_sel)
            .key(key)
            .on_secondary_press(crate::features::cloud_lifecycle::actions::open_menu(
                t.id.clone(),
            ));
        if stale {
            el = el.opacity(0.55);
        }
        sec = sec.row(el);
    }
    sec = sec.rows(more_rows);
    if list.is_empty() && more == 0 && !matches!(health, ScopeHealth::AuthRequired) {
        sec = sec.row(empty_row(s, org, vcx));
    }
    if let ScopeHealth::Stale { since, code } = &health {
        sec = sec.row(stale_row(s, org, *since, code, vcx));
    }
    sec
}

/// The width of what follows a row's detail: its env chip (or suggestion) and busy mark.
fn row_extras(s: &AppState, t: &wb_core::Target, k: &rune_kit::Kit) -> f32 {
    let chip = match (
        &t.env,
        crate::features::env_tags::suggest_ui::suggestion(s, t),
    ) {
        (Some(e), _) => rows::chip_w(k, e.label()),
        (None, Some(sg)) => rows::chip_w(k, &format!("{}?", sg.tag.label())),
        (None, None) => 0.0,
    };
    // A transitional row has no trailing spinner: its status dot is the shared, pulsing
    // transition glyph (FU-11 item 15).
    chip
}

fn empty_row(s: &AppState, org: &str, vcx: &ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let key = format!("cloud_services/empty/{}", rows::org_key(org));
    let Some(create) = crate::action::find(CREATE_ACTION) else {
        return shell::sidebar_row(th, SidebarRow::new("No services").build(k), false).key(key);
    };
    let read_only = s.cloud_auth.write_ability() == WriteAbility::NeedsApiKey;
    let run = create.run;
    let mut r = SidebarRow::new("No services — Create one");
    if !read_only {
        r = r.on_select(move |s: &mut AppState, tx: &mut Tx| run(s, tx));
    }
    let mut el = shell::sidebar_row(th, r.build(k), false).key(key);
    if read_only {
        el = el.opacity(0.55).help(NEEDS_KEY).disabled(true);
    }
    el
}

fn stale_row(s: &AppState, org: &str, since: f64, code: &str, vcx: &ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let id = stale_id(org);
    let is_sel = selected(s, &id);
    let age = super::overview::age(s.cloud_services.now - since);
    let retry_org = org.to_owned();
    let retry = Button::new("Retry")
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
            s.inventory
                .scheduler
                .refresh_now(&RefreshKind::CloudServices {
                    org: retry_org.clone(),
                });
            tx.wake_after(Duration::ZERO);
        })
        .build(k)
        .key(format!("cloud_services/stale/{}/retry", rows::org_key(org)));
    let command = super::inspector::list_command(org);
    let copy = IconButton::new(k.glyph.copy)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("Copy command")
        .help("Copy command")
        .on_press_tx(move |_: &mut AppState, tx: &mut Tx| tx.copy(command.clone()))
        .build(k)
        .key(format!("cloud_services/stale/{}/copy", rows::org_key(org)));
    let label = format!("Couldn't refresh · {age}");
    // The local servers' row: Retry and Copy command (FU-05).
    let r = shell::refresh_failed_row(th, &age)
        .trailing(row().gap(2.0).center_y().child(retry).child(copy))
        .selected(is_sel)
        .on_select(move |s: &mut AppState, _: &mut Tx| select(s, id.clone()))
        .build(k);
    shell::sidebar_row(th, r, is_sel)
        .key(format!("cloud_services/stale/{}", rows::org_key(org)))
        .role("listitem")
        .label(label.clone())
        .description(format!("{label} ({code})"))
}
