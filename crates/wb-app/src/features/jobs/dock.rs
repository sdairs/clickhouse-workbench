//! The dock's **Jobs** tab: one row per job, newest first — status, title, target, where it
//! stands, elapsed, and its actions (Cancel while it runs, Re-check when its outcome is unknown,
//! Show commands). There is no Retry anywhere (contract rule 3).

use rune::{Cx, El, ScrollSpec, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant};
use wb_core::{Job, JobId};

use super::{DOCK_ID, elapsed, select, status_icon, status_line, target_name};
use crate::feature::{DockItem, ViewCtx};
use crate::state::AppState;

/// The one dock item: "Jobs", badged with the running count.
pub fn items(s: &AppState) -> Vec<DockItem> {
    let n = s.jobs.runner.running();
    vec![DockItem {
        id: DOCK_ID.to_owned(),
        title: "Jobs".to_owned(),
        badge: (n > 0).then(|| n.to_string()),
    }]
}

/// Whether the Jobs tab is on screen (the dock open on it).
pub fn showing(s: &AppState) -> bool {
    let dock = &s.shell.dock;
    dock.open && dock.active.as_deref() == Some(DOCK_ID)
}

pub fn view(s: &AppState, _: &str, _: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let now = s.jobs.now;
    let mut jobs: Vec<&Job> = s.jobs.runner.jobs().collect();
    if jobs.is_empty() {
        return col()
            .key("jobs/empty")
            .w_full()
            .h_full()
            .center()
            .gap(4.0)
            .child(
                text("No jobs yet")
                    .font(k.ty.ui_medium)
                    .color(k.c.text_muted),
            )
            .child(
                text("Starting, stopping and installing show here while they run.")
                    .font(k.ty.small)
                    .color(k.c.text_faint),
            );
    }
    jobs.reverse();
    let selected = super::selected(s);
    let rows = jobs
        .into_iter()
        .map(|j| job_row(s, j, selected == Some(j.id), now, vcx));
    col()
        .key("jobs/table")
        .role("list")
        .label("Jobs")
        .w_full()
        .h_full()
        .min_h(0.0)
        .padding(4.0)
        .gap(2.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .children(rows)
}

fn job_row(s: &AppState, j: &Job, selected: bool, now: f64, vcx: &ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    let id = j.id;
    let target = j
        .spec
        .target
        .as_deref()
        .map(|t| target_name(s, t))
        .unwrap_or_default();
    let line = status_line(j);
    let mut actions = row().gap(4.0).center_y().w(150.0).justify_end();
    if !j.state.is_finished() {
        actions = actions.child(
            IconButton::new(k.glyph.close)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label("Cancel")
                .help("Cancel: stops watching; a change already sent may still apply")
                .on_press(move |s: &mut AppState| s.jobs.runner.cancel(id))
                .build(k)
                .key(format!("jobs/row/{}/cancel", id.0)),
        );
    }
    if j.state.can_recheck() {
        actions = actions.child(
            Button::new("Re-check")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .help("Read the state once; nothing is changed")
                .on_press(move |s: &mut AppState| s.jobs.runner.recheck(id))
                .build(k)
                .key(format!("jobs/row/{}/recheck", id.0)),
        );
    }
    actions = actions.child(
        IconButton::new(k.glyph.copy)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .label("Show commands")
            .help("Show commands")
            .on_press(move |s: &mut AppState| {
                select(s, id);
                s.shell.inspector.set_open(true);
                s.shell.sync();
            })
            .build(k)
            .key(format!("jobs/row/{}/commands", id.0)),
    );
    let cell = |t: String, w: f32, c| text(t).font(k.ty.ui).color(c).truncate().w(w).a11y_hidden();
    let r = row()
        .key(format!("jobs/row/{}", id.0))
        .role("row")
        .label(format!("{}: {}", j.spec.title, j.state.key()))
        .description(line.clone())
        .focus_selected(selected)
        .w_full()
        .h(32.0)
        .px(8.0)
        .gap(10.0)
        .center_y()
        .radius(k.radius.md)
        .on_press(move |s: &mut AppState| select(s, id))
        .child(status_icon(th, &j.state))
        .child(
            text(j.spec.title.clone())
                .font(k.ty.ui_medium)
                .color(k.c.text_strong)
                .truncate()
                .w(180.0)
                .a11y_hidden(),
        )
        .child(cell(target, 140.0, k.c.text_muted))
        .child(
            text(line)
                .font(k.ty.ui)
                .color(k.c.text_base)
                .truncate()
                .grow(1.0)
                .shrink()
                .a11y_hidden(),
        )
        .child(
            el().w(64.0).child(
                text(elapsed(j.elapsed(now)))
                    .font(k.ty.mono)
                    .color(k.c.text_faint)
                    .a11y_hidden(),
            ),
        )
        .child(actions);
    if selected {
        r.fill(k.c.layer_02)
    } else {
        k.interactive(r)
    }
}

/// Selects `id` and opens its row's dock tab: the toasts' Show action.
pub fn reveal(s: &mut AppState, id: JobId) {
    select(s, id);
    super::open_dock(s);
}
