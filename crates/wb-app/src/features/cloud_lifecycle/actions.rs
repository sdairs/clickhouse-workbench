//! The seven actions (section [`SECTION`]), the Cloud row's context menu, and the inspector's
//! additions: every applicable action the WB-017 row doesn't already show (disabled ones with
//! their reason), "Use API key…" when the credentials are read-only, and the job on the service
//! ("in progress", Stop watching, Re-check).
//!
//! Each `enabled` reads the selected Cloud service: write access first (so a read-only session
//! says so on every action), then a job already running on it, then its raw state.

use std::time::Duration;

use rune::{Cx, El, KeyEvent, PointerPress, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, MenuItem};
use wb_core::{JobState, Target};

use super::jobs::Lifecycle;
use super::{busy_job, delete, job_of, launch, reset_password, service_of, state_of};
use crate::action::{Action, Chord};
use crate::feature::{Inspector, Selection, ViewCtx};
use crate::features::cloud_auth::WriteAbility;
use crate::features::cloud_services::{self, selected_service};
use crate::features::local_servers::MenuOpen;
use crate::state::AppState;

/// The palette section; also what the context menu lists.
pub const SECTION: &str = "Cloud service";
/// The menu's key.
pub const MENU: &str = "cloud_lifecycle/menu";
pub const NO_SERVICE: &str = "Select a Cloud service first";
pub const BUSY: &str = "A job is running on it";
/// A change of unknown outcome is pending: Re-check before sending another.
pub const RECHECK_FIRST: &str = "Re-check first";
pub use crate::features::cloud_services::sidebar::NEEDS_KEY;

/// The selected Cloud service, if `op` can run on it now.
pub fn check(s: &AppState, op: Lifecycle) -> Result<Target, &'static str> {
    let id = selected_service(s).ok_or(NO_SERVICE)?;
    let t = s.inventory.store.get(&id).ok_or(NO_SERVICE)?;
    if matches!(
        s.cloud_auth.write_ability(),
        WriteAbility::NeedsApiKey | WriteAbility::SignedOut
    ) {
        return Err(NEEDS_KEY);
    }
    if busy_job(s, &id.key()).is_some() {
        return Err(BUSY);
    }
    let unsettled = job_of(s, &id)
        .and_then(|j| s.jobs.runner.job(j))
        .is_some_and(|j| {
            s.cloud_lifecycle.tracked.contains_key(&j.id)
                && matches!(j.state, JobState::Unknown { .. })
        });
    if unsettled {
        return Err(RECHECK_FIRST);
    }
    if !op.applies(state_of(t)) {
        return Err(op.wrong_state());
    }
    Ok(t.clone())
}

/// Runs `op` on the selected service (after its confirmation).
pub fn run(s: &mut AppState, op: Lifecycle) {
    let Ok(t) = check(s, op) else {
        return;
    };
    s.cloud_lifecycle.menu = None;
    match op {
        Lifecycle::Start | Lifecycle::Wake => {
            let svc = service_of(&t);
            let t2 = t.clone();
            let title = format!(
                "{} {}?",
                if op == Lifecycle::Start {
                    "Start"
                } else {
                    "Wake"
                },
                t.display_name
            );
            super::ask(
                s,
                op,
                &t,
                wb_core::Confirmation::None,
                (title, Vec::new(), Vec::new(), "Go"),
                move |s| {
                    launch(s, op, &t2, &svc, Vec::new());
                },
            );
        }
        Lifecycle::Stop => {
            let svc = service_of(&t);
            let Some((org, id)) = super::ids(&t.id) else {
                return;
            };
            let cmd = super::display(&super::jobs::args("stop", org, id, &[]));
            let t2 = t.clone();
            super::ask(
                s,
                op,
                &t,
                wb_core::Confirmation::Simple,
                (
                    format!("Stop {}?", t.display_name),
                    vec!["Compute stops and its data stays; Start brings it back.".to_owned()],
                    vec![cmd],
                    "Stop",
                ),
                move |s| {
                    launch(s, Lifecycle::Stop, &t2, &svc, Vec::new());
                },
            );
        }
        Lifecycle::Scale => super::open_scale(s, &t),
        Lifecycle::Update => super::open_update(s, &t),
        Lifecycle::ResetPassword => reset_password::request(s, &t),
        Lifecycle::Delete => delete::request(s, &t),
    }
    s.cloud_lifecycle.changed();
}

fn preview(s: &AppState, verb: &str) -> Option<String> {
    let id = selected_service(s)?;
    let (org, svc) = super::ids(&id)?;
    let flags: Vec<String> = match verb {
        "scale" | "update" => vec!["…".to_owned()],
        _ => Vec::new(),
    };
    Some(super::display(&super::jobs::args(verb, org, svc, &flags)))
}

pub static START: Action = Action {
    id: "cloud.start",
    title: "Start",
    section: SECTION,
    keywords: &["cloud", "service", "start", "resume"],
    command_preview: Some(|s| preview(s, "start")),
    enabled: |s| check(s, Lifecycle::Start).map(|_| ()),
    run: |s, tx| {
        run(s, Lifecycle::Start);
        tx.wake_after(Duration::ZERO);
    },
    ..Action::BASE
};

pub static STOP: Action = Action {
    id: "cloud.stop",
    // Always a confirm first (typed on prod, FU-18 2): "…" like every action opening a dialog.
    title: "Stop…",
    section: SECTION,
    keywords: &["cloud", "service", "stop", "idle", "pause"],
    command_preview: Some(|s| preview(s, "stop")),
    enabled: |s| check(s, Lifecycle::Stop).map(|_| ()),
    destructive: true,
    run: |s, tx| {
        run(s, Lifecycle::Stop);
        tx.wake_after(Duration::ZERO);
    },
    ..Action::BASE
};

pub static WAKE: Action = Action {
    id: "cloud.wake",
    title: "Wake",
    section: SECTION,
    keywords: &["cloud", "service", "wake", "idle", "awake"],
    command_preview: Some(|s| preview(s, "wake")),
    enabled: |s| check(s, Lifecycle::Wake).map(|_| ()),
    run: |s, tx| {
        run(s, Lifecycle::Wake);
        tx.wake_after(Duration::ZERO);
    },
    ..Action::BASE
};

pub static SCALE: Action = Action {
    id: "cloud.scale",
    title: "Scale…",
    section: SECTION,
    keywords: &["cloud", "service", "scale", "replicas", "memory", "resize"],
    command_preview: Some(|s| preview(s, "scale")),
    enabled: |s| check(s, Lifecycle::Scale).map(|_| ()),
    run: |s, tx| {
        run(s, Lifecycle::Scale);
        tx.wake_after(Duration::ZERO);
    },
    ..Action::BASE
};

pub static UPDATE: Action = Action {
    id: "cloud.update",
    title: "Update…",
    section: SECTION,
    keywords: &[
        "cloud", "service", "rename", "ip", "allow", "tags", "channel", "mysql",
    ],
    command_preview: Some(|s| preview(s, "update")),
    enabled: |s| check(s, Lifecycle::Update).map(|_| ()),
    run: |s, tx| {
        run(s, Lifecycle::Update);
        tx.wake_after(Duration::ZERO);
    },
    ..Action::BASE
};

pub static RESET_PASSWORD: Action = Action {
    id: "cloud.reset-password",
    title: "Reset password…",
    section: SECTION,
    keywords: &["cloud", "service", "password", "reset", "credentials"],
    command_preview: Some(|s| preview(s, "reset-password")),
    enabled: |s| check(s, Lifecycle::ResetPassword).map(|_| ()),
    destructive: true,
    run: |s, tx| {
        run(s, Lifecycle::ResetPassword);
        tx.wake_after(Duration::ZERO);
    },
    ..Action::BASE
};

pub static DELETE: Action = Action {
    id: "cloud.delete",
    title: "Delete…",
    section: SECTION,
    keywords: &["cloud", "service", "delete", "remove", "drop"],
    command_preview: Some(|s| preview(s, "delete")),
    enabled: |s| check(s, Lifecycle::Delete).map(|_| ()),
    destructive: true,
    run: |s, tx| {
        run(s, Lifecycle::Delete);
        tx.wake_after(Duration::ZERO);
    },
    ..Action::BASE
};

/// The actions that apply to a service in `state`, in the order the menu and the inspector both
/// list them (FU-12 11): [`ORDER`]'s non-destructive ones, then its destructive ones. An unknown
/// state (not refreshed yet) hides nothing.
pub fn applicable(state: &str) -> Vec<(&'static Action, Lifecycle)> {
    let (plain, destructive): (Vec<_>, Vec<_>) = ORDER
        .iter()
        .copied()
        .filter(|(_, op)| state.is_empty() || op.applies(state))
        .partition(|(a, _)| !a.destructive);
    plain.into_iter().chain(destructive).collect()
}

/// The actions in menu order.
pub static ORDER: [(&Action, Lifecycle); 7] = [
    (&START, Lifecycle::Start),
    (&WAKE, Lifecycle::Wake),
    (&STOP, Lifecycle::Stop),
    (&SCALE, Lifecycle::Scale),
    (&UPDATE, Lifecycle::Update),
    (&RESET_PASSWORD, Lifecycle::ResetPassword),
    (&DELETE, Lifecycle::Delete),
];

// ── inspector ────────────────────────────────────────────────────────────────

/// WB-017's inspector grid for a selected service, then this feature's job, then one wrapping
/// row of actions — Open, the ones that apply to its state, destructive last — and, when the
/// session is read-only, why (once) with "Use API key…".
pub fn inspect(s: &AppState, sel: &Selection, vcx: &mut ViewCtx<'_>) -> Option<Inspector> {
    let Selection::Item { feature, id } = sel else {
        return None;
    };
    if *feature != cloud_services::FEATURE_ID || id.starts_with("stale:") {
        return cloud_services::inspector::inspect(s, sel, vcx);
    }
    let tid = wb_core::TargetId::from_key(id)?;
    let wb_core::TargetId::CloudService { org, id: svc } = &tid else {
        return None;
    };
    let t = s.inventory.store.get(&tid)?.clone();
    let k = vcx.th.kit;
    let mut extra = col().key("cloud_lifecycle/inspector").w_full().gap(12.0);
    if let Some(job) = job_panel(s, &t, vcx) {
        extra = extra.child(job);
    }
    let read_only = matches!(
        s.cloud_auth.write_ability(),
        WriteAbility::NeedsApiKey | WriteAbility::SignedOut
    );
    let mut built: Vec<El> = vec![cloud_services::inspector::open_button(vcx, &tid)];
    for (a, op) in applicable(state_of(&t)) {
        let enabled = (a.enabled)(s);
        let run = a.run;
        let mut b = Button::new(a.title)
            .variant(if a.destructive {
                ButtonVariant::Outline
            } else {
                ButtonVariant::Neutral
            })
            .control_size(ControlSize::Small)
            .disabled(enabled.is_err())
            .on_press_tx(move |s: &mut AppState, tx| run(s, tx));
        if let Err(why) = enabled {
            b = b.help(why);
        }
        built.push(
            b.build(k)
                .key(format!("cloud_lifecycle/inspector/{}", op.verb())),
        );
    }
    extra = extra.child(cloud_services::inspector::action_row(
        "cloud_lifecycle/inspector/actions",
        built,
    ));
    if read_only {
        extra = extra.child(use_key_note(vcx, "cloud_lifecycle/inspector/use-key"));
    }
    Some(Inspector {
        title: t.display_name.clone(),
        body: col()
            .w_full()
            .gap(12.0)
            .child(cloud_services::inspector::grid(&t, vcx))
            .child(extra),
        // One card: the read behind it (FU-12 4).
        commands: vec![cloud_services::page::get_command(org, svc)],
    })
}

/// "Needs an API key — OAuth is read-only" and "Use API key…": what a read-only session says,
/// once, under the actions it disables (Cloud services, Cloud Postgres, saved queries).
pub fn use_key_note(vcx: &ViewCtx<'_>, key: &str) -> El {
    let k = vcx.th.kit;
    let use_key = crate::features::cloud_auth::USE_API_KEY.run;
    row()
        .w_full()
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(
            // "read-only" never breaks at its hyphen (FU-12 11).
            text(crate::shell::no_break(NEEDS_KEY))
                .font(k.ty.small)
                .color(k.c.text_muted)
                .wrap()
                .shrink(),
        )
        .child(
            Button::new("Use API key…")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press_tx(move |s: &mut AppState, tx: &mut Tx| use_key(s, tx))
                .build(k)
                .key(key.to_owned()),
        )
}

/// The service's job: "in progress" with the amber glyph and Stop watching while it runs;
/// "Unknown — re-check" with Re-check when we can't tell how it ended; the scale warning.
pub fn job_panel(s: &AppState, t: &Target, vcx: &ViewCtx<'_>) -> Option<El> {
    let jid = job_of(s, &t.id)?;
    let j = s.jobs.runner.job(jid)?;
    let k = vcx.th.kit;
    let key = format!("cloud_lifecycle/job/{}", t.id.key());
    let (word, detail) = match &j.state {
        JobState::Queued | JobState::Running { .. } => (
            "In progress".to_owned(),
            format!(
                "{} · {}",
                j.spec.title,
                crate::features::jobs::status_line(j)
            ),
        ),
        JobState::Unknown { reason } => ("Unknown — re-check".to_owned(), reason.clone()),
        JobState::Succeeded => (format!("{} · done", j.spec.title), String::new()),
        JobState::Failed { error, .. } => {
            (format!("{} · failed", j.spec.title), error.message.clone())
        }
        JobState::Cancelled => (
            format!("{} · stopped watching", j.spec.title),
            j.note.clone().unwrap_or_default(),
        ),
    };
    // A finished job stays only while it needs attention (or has a warning).
    let warning = s.cloud_lifecycle.warnings.get(&jid);
    let attention = !j.state.is_finished() || j.state.can_recheck() || warning.is_some();
    if !attention {
        return None;
    }
    let mut head = row()
        .gap(6.0)
        .center_y()
        .child(crate::features::jobs::status_icon(vcx.th, &j.state))
        .child(
            text(word.clone())
                .key(format!("{key}/status"))
                .font(k.ty.ui_medium)
                .color(k.c.text_strong)
                .shrink()
                .truncate(),
        );
    let mut c = col()
        .key(key.clone())
        .role("group")
        .label(word)
        .w_full()
        .padding(10.0)
        .gap(6.0)
        .radius(6.0)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted);
    if !j.state.is_finished() {
        head = head.child(rune::spacer()).child(
            Button::new("Stop watching")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .help("Ends the polling only: the Cloud operation goes on")
                .on_press(move |s: &mut AppState| {
                    s.jobs.runner.cancel(jid);
                    s.cloud_lifecycle.changed();
                })
                .build(k)
                .key(format!("{key}/cancel")),
        );
    } else if j.state.can_recheck() {
        head = head.child(rune::spacer()).child(
            Button::new("Re-check")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .help("Runs one get; never sends the change again")
                .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                    s.jobs.runner.recheck(jid);
                    s.cloud_lifecycle.changed();
                    tx.wake_after(Duration::ZERO);
                })
                .build(k)
                .key(format!("{key}/recheck")),
        );
    }
    c = c.child(head);
    if !detail.is_empty() {
        c = c.child(text(detail).font(k.ty.small).color(k.c.text_muted).wrap());
    }
    if let Some(w) = warning {
        c = c.child(
            text(w.clone())
                .key(format!("{key}/warning"))
                .role("alert")
                .font(k.ty.small)
                .color(k.c.text_base)
                .wrap(),
        );
    }
    Some(c)
}

// ── context menu ─────────────────────────────────────────────────────────────

/// The Cloud row's right-click: selects the row and opens the menu at the pointer.
pub fn open_menu(
    target: wb_core::TargetId,
) -> impl Fn(&mut AppState, PointerPress, &mut Tx) + 'static {
    move |s: &mut AppState, press: PointerPress, tx: &mut Tx| {
        s.shell.selection = Selection::Item {
            feature: cloud_services::FEATURE_ID,
            id: target.key(),
        };
        s.cloud_lifecycle.menu = Some(MenuOpen {
            target: target.clone(),
            at: Some(press),
        });
        s.cloud_lifecycle.changed();
        tx.wake_after(Duration::ZERO);
    }
}

pub fn close_menu(s: &mut AppState) {
    s.cloud_lifecycle.menu = None;
    s.cloud_lifecycle.changed();
}

/// ⇧F10 on a selected Cloud service opens its menu under its row.
pub fn on_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Ok(chord) = Chord::parse("shift+f10") else {
        return false;
    };
    if !chord.matches(ev, tx) {
        return false;
    }
    let Some(id) = selected_service(s) else {
        return false;
    };
    s.cloud_lifecycle.menu = Some(MenuOpen {
        target: id,
        at: None,
    });
    s.cloud_lifecycle.changed();
    true
}

/// What the context menu lists for `target`: Open, then the lifecycle actions that apply to its
/// state (a running service offers no Start or Wake), each with whether it can run now. A
/// read-only session says why once, as `header`, instead of on every item.
pub struct MenuModel {
    pub header: Option<&'static str>,
    pub items: Vec<(&'static Action, Result<(), &'static str>)>,
}

pub fn menu_items(s: &AppState, target: &wb_core::TargetId) -> MenuModel {
    let state = s.inventory.store.get(target).map(state_of).unwrap_or("");
    let open: &'static Action = &cloud_services::OPEN_SERVICE;
    let mut items = vec![(open, (open.enabled)(s))];
    for (a, _) in applicable(state) {
        items.push((a, (a.enabled)(s)));
    }
    let read_only = matches!(
        s.cloud_auth.write_ability(),
        WriteAbility::NeedsApiKey | WriteAbility::SignedOut
    );
    MenuModel {
        header: read_only.then_some(NEEDS_KEY),
        items,
    }
}

/// The open menu: Open, then the lifecycle actions that apply ([`menu_items`]).
pub fn menu_overlay(s: &AppState, cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    let Some(m) = &s.cloud_lifecycle.menu else {
        return;
    };
    let k = vcx.th.kit;
    let point = m.at.or_else(|| {
        [
            crate::features::sidebar_v2::projects_section::cloud_row_key(&m.target),
            cloud_services::rows::row_key(&m.target),
        ]
        .iter()
        .find_map(|key| cx.window_layout(key))
        .map(|r| PointerPress {
            x: r[0] + 12.0,
            y: r[1] + r[3],
        })
    });
    let Some(point) = point else {
        return;
    };
    let mut menu = rune_kit::context_menu(
        MENU,
        el().key(MENU)
            .role("menu")
            .label("Cloud service actions")
            .size(0.0, 0.0),
        Some(point),
    )
    .on_close(close_menu);
    let model = menu_items(s, &m.target);
    if let Some(h) = model.header {
        menu = menu.group_label(h);
    }
    let mut seen_destructive = false;
    for (a, enabled) in model.items {
        // A separator before Stop… / Reset password… / Delete… (FU-18 29).
        if a.destructive && !seen_destructive {
            seen_destructive = true;
            menu = menu.separator();
        }
        let mut item = MenuItem::new(a.title);
        match enabled {
            Ok(()) => {
                let run = a.run;
                item = item.on_select_tx(move |s: &mut AppState, tx: &mut Tx| {
                    close_menu(s);
                    if (a.enabled)(s).is_ok() {
                        run(s, tx);
                    }
                });
            }
            // The header gives the shared reason once; each item says only its own.
            Err(why) if model.header == Some(why) => item = item.disabled(true),
            Err(why) => item = item.disabled(true).description(why),
        }
        menu = menu.item(item);
    }
    // Read-only: the fix the reason names, as the inspector offers it (FU-18 29).
    if model.header.is_some() {
        let use_key = crate::features::cloud_auth::USE_API_KEY.run;
        menu = menu
            .separator()
            .item(MenuItem::new("Use API key…").on_select_tx(
                move |s: &mut AppState, tx: &mut Tx| {
                    close_menu(s);
                    use_key(s, tx);
                },
            ));
    }
    let trigger = menu.build(k, vcx.layer);
    vcx.layer.push(trigger);
}
