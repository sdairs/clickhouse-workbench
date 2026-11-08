//! Toasts (`AppState::toasts`): one per finished job, and anything another feature raises with
//! [`Toasts::push`]. They stack bottom-right in a `rune_kit::ToastRegion` on the overlay layer.
//! Success and info dismiss themselves 6 s after they first show (a `wake_after` deadline);
//! failure and unknown stay until closed. At most three show; older ones fold into "+N more",
//! which opens Jobs. The stack sits at the main column's bottom right, above the dock and an empty
//! query tab's status bar and results hint, never over the inspector or a dock row (FU-19).
//!
//! Each toast is drawn here rather than with `rune_kit::Toast`, whose close button is keyed
//! `close` under its own row, so it could not carry the `toast/<key>/close` key.

use rune::{Cx, Edge, El, TextStyle, Transition, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, ToastRegion};
use wb_core::{JobEvent, JobId, JobState};

use super::{dock, elapsed, target_name};
use crate::feature::ViewCtx;
use crate::state::AppState;
use crate::theme::{StatusHue, Theme};

/// ⓘ for info toasts.
static INFO: rune::Icon = rune::Icon {
    name: "wb-toast-info",
    view: 12.0,
    body: r#"<circle cx="6" cy="6" r="4.6" stroke="currentColor" stroke-width="1.3" fill="none"/><path d="M6 5.4V8.6" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/><circle cx="6" cy="3.7" r="0.8"/>"#,
};

/// Seconds a success (or info) toast stays.
pub const AUTO_DISMISS: f64 = 6.0;
/// A toast's width: narrow enough to sit in the main column's corner beside a card's actions.
pub const TOAST_W: f32 = 280.0;
/// Toasts shown at once; the rest fold into "+N more".
pub const VISIBLE: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastKind {
    Success,
    Failure,
    Unknown,
    Info,
}

impl ToastKind {
    fn auto_dismisses(self) -> bool {
        matches!(self, Self::Success | Self::Info)
    }

    fn hue(self) -> StatusHue {
        match self {
            Self::Success => StatusHue::Running,
            Self::Failure => StatusHue::Failed,
            Self::Unknown => StatusHue::Unknown,
            Self::Info => StatusHue::Stopped,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToastSpec {
    /// Unique among toasts, never containing `/`: `toast/<key>`. Pushing the same key replaces.
    pub key: String,
    pub title: String,
    pub body: Option<String>,
    pub kind: ToastKind,
    /// A button: (label, action id). On a `job-<id>` key, `jobs.show` and `jobs.recheck` act on
    /// that job (`jobs.recheck` as the registered action does, on it rather than the selection);
    /// any other id runs that registered action.
    pub action: Option<(&'static str, &'static str)>,
}

#[derive(Clone, Debug)]
struct Item {
    spec: ToastSpec,
    /// When it goes, set at the first poll after it was pushed.
    deadline: Option<f64>,
}

#[derive(Default)]
pub struct Toasts {
    items: Vec<Item>,
    generation: u64,
}

impl Toasts {
    pub fn push(&mut self, t: ToastSpec) {
        self.items.retain(|i| i.spec.key != t.key);
        self.items.push(Item {
            spec: t,
            deadline: None,
        });
        self.generation += 1;
    }

    pub fn close(&mut self, key: &str) {
        let n = self.items.len();
        self.items.retain(|i| i.spec.key != key);
        if self.items.len() != n {
            self.generation += 1;
        }
    }

    /// Starts auto-dismiss clocks and removes expired toasts.
    pub fn poll(&mut self, now: f64) {
        for i in &mut self.items {
            if i.deadline.is_none() && i.spec.kind.auto_dismisses() {
                i.deadline = Some(now + AUTO_DISMISS);
            }
        }
        let n = self.items.len();
        self.items.retain(|i| i.deadline.is_none_or(|d| now < d));
        if self.items.len() != n {
            self.generation += 1;
        }
    }

    pub fn next_deadline(&self) -> Option<f64> {
        self.items
            .iter()
            .filter_map(|i| i.deadline)
            .reduce(f64::min)
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn len(&self) -> usize {
        self.items.len()
    }
}

/// The toast key for a job.
pub fn job_key(id: JobId) -> String {
    format!("job-{}", id.0)
}

/// A finished job's toast.
pub fn on_event(s: &mut AppState, e: &JobEvent) {
    let Some(j) = s.jobs.runner.job(e.id) else {
        return;
    };
    let target = j.spec.target.as_deref().map(|t| target_name(s, t));
    let took = elapsed(j.secs.unwrap_or(0.0));
    let (kind, title, body, action) = match &e.state {
        JobState::Succeeded => (
            ToastKind::Success,
            format!("{} done", j.spec.title),
            Some(match target {
                Some(t) => format!("{t} · {took}"),
                None => took,
            }),
            None,
        ),
        JobState::Failed {
            error,
            maybe_applied,
        } => {
            let mut body = error.message.clone();
            if *maybe_applied {
                if !body.ends_with(['.', '!', '?']) {
                    body.push('.');
                }
                body.push_str(" It may have partly applied.");
            }
            let action = if *maybe_applied {
                ("Re-check", "jobs.recheck")
            } else {
                ("Show", "jobs.show")
            };
            (
                ToastKind::Failure,
                format!("{} failed", j.spec.title),
                Some(body),
                Some(action),
            )
        }
        JobState::Unknown { reason } => (
            ToastKind::Unknown,
            format!("{}: outcome unknown", j.spec.title),
            Some(reason.clone()),
            Some(("Re-check", "jobs.recheck")),
        ),
        JobState::Cancelled => (
            ToastKind::Info,
            format!("{} cancelled", j.spec.title),
            j.note.clone(),
            None,
        ),
        JobState::Queued | JobState::Running { .. } => return,
    };
    s.toasts.push(ToastSpec {
        key: job_key(e.id),
        title,
        body,
        kind,
        action,
    });
}

/// Runs a toast's action.
fn run_action(s: &mut AppState, key: &str, action: &str, tx: &mut Tx) {
    let job = key
        .strip_prefix("job-")
        .and_then(|n| n.parse().ok())
        .map(JobId);
    match (action, job) {
        ("jobs.recheck", Some(id)) => {
            super::recheck(s, id, tx);
            s.toasts.close(key);
        }
        ("jobs.show", Some(id)) => dock::reveal(s, id),
        // Any other id is a registered action (WB-009).
        _ => match crate::action::find(action) {
            Some(a) if (a.enabled)(s).is_ok() => (a.run)(s, tx),
            Some(_) => {}
            None => super::open_dock(s),
        },
    }
}

/// The overlay: the region with the newest [`VISIBLE`] toasts over a "+N more" card, on one
/// opaque tray. The card closes the stack at the bottom, so the stack's top edge is a toast,
/// never a chip over the pane, and no pane text shows between toasts.
pub fn overlay(s: &AppState, _cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    if s.toasts.items.is_empty() {
        return;
    }
    let th = vcx.th;
    let k = th.kit;
    let n = s.toasts.items.len();
    let hidden = n.saturating_sub(VISIBLE);
    let mut region = ToastRegion::new();
    for i in &s.toasts.items[hidden..] {
        region = region.toast(toast(th, &i.spec));
    }
    if hidden > 0 {
        let more = Button::new(format!("+{hidden} more"))
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Small)
            .help("Open Jobs")
            .on_press(|s: &mut AppState| super::open_dock(s))
            .build(k)
            .key("toast/more");
        // A card of the stack's own width and surface, not a chip floating over the pane.
        let mut card = row()
            .key("toast/more-card")
            .w(TOAST_W)
            .px(12.0)
            .py(8.0)
            .gap(8.0)
            .center_y()
            .radius(8.0)
            .fill(k.c.layer_01)
            .border(1.0, k.c.border_muted)
            .child(
                text("Older notifications are in Jobs")
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .grow(1.0)
                    .shrink()
                    .truncate(),
            )
            .child(more);
        for s in k.shadow_layers(&k.elevation.floating) {
            card = card.box_shadow(s);
        }
        region = region.toast(card);
    }
    // Inside the main column, above the dock (its tab row when closed): never over the
    // inspector or a dock row (FU-19). No tray behind the stack: each toast is opaque.
    let [right, bottom] = inset(s);
    vcx.layer
        .push(region.build(k).pin(None, None, Some(right), Some(bottom)));
}

/// The closed dock's tab row (`shell::dock::ROW_H`, private to the shell).
const DOCK_ROW: f32 = 32.0;

/// Gap between the stack and the main column's edges.
pub const INSET: f32 = 16.0;

/// The stack's `[right, bottom]` distance from the window's edges: past the open inspector, and
/// above the open dock (else its tab row) and an empty query tab's foot ([`query_foot`]).
pub fn inset(s: &AppState) -> [f32; 2] {
    let sh = &s.shell;
    let right = if sh.inspector.is_open() {
        sh.inspector.width()
    } else {
        0.0
    } + INSET;
    let dock = if sh.dock.open {
        sh.dock.height
    } else {
        DOCK_ROW
    };
    [right, dock + query_foot(s) + INSET]
}

/// The active query tab's status bar (`query::editor::status_bar`, 24 high).
const STATUS_BAR: f32 = 24.0;
/// The empty results area under it (`results::view`'s hint, at its 64 minimum, plus a line
/// should the hint wrap to three).
const RESULTS_HINT: f32 = 80.0;

/// What the stack lifts over in an active query tab with no result yet: its status bar and the
/// "Results appear here" hint, so the toast for the tab just opened covers neither (FU-19). A tab
/// with results keeps the stack over the grid, whose area is far taller than a toast, so the
/// status line above it stays clear too.
fn query_foot(s: &AppState) -> f32 {
    let Some(id) = crate::features::query::active(s) else {
        return 0.0;
    };
    match s.query.tabs.get(&id) {
        Some(t) if t.results.active_entry().is_none() => STATUS_BAR + RESULTS_HINT,
        _ => 0.0,
    }
}

fn toast(th: &Theme, t: &ToastSpec) -> El {
    let k = th.kit;
    let c = &k.c;
    let key = t.key.clone();
    let mut content = col().grow(1.0).shrink().gap(4.0).a11y_hidden().child(
        text(t.title.clone())
            .font(TextStyle {
                line_height: 20.0,
                ..k.ty.ui_medium
            })
            .color(c.text_strong)
            .wrap()
            .w_full(),
    );
    if let Some(b) = &t.body {
        content = content.child(
            text(b.clone())
                .font(k.ty.small)
                .color(c.text_muted)
                .wrap()
                .w_full(),
        );
    }
    let glyph = match t.kind {
        // ⓘ, not the cancelled ⊘, which reads as "blocked" on an agent's or app notice (FU-05).
        ToastKind::Info => el()
            .role("image")
            .label("info")
            .size(12.0, 12.0)
            .center()
            .child(rune::icon(&INFO, 12.0).color(c.text_muted).a11y_hidden()),
        kind => super::status_icon(
            th,
            &match kind {
                ToastKind::Success => JobState::Succeeded,
                ToastKind::Failure => JobState::Failed {
                    error: Default::default(),
                    maybe_applied: false,
                },
                _ => JobState::Unknown {
                    reason: String::new(),
                },
            },
        ),
    };
    let close_key = key.clone();
    let close = IconButton::new(k.glyph.close)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("Close")
        .on_press(move |s: &mut AppState| s.toasts.close(&close_key))
        .build(k)
        .key(format!("toast/{key}/close"));
    let top = row()
        .w_full()
        .gap(12.0)
        .items_start()
        .child(el().size(16.0, 20.0).center().child(glyph.a11y_hidden()))
        .child(content)
        .child(close);
    let mut root = col()
        .key(format!("toast/{key}"))
        .role("status")
        .label(t.title.clone())
        .description(t.body.clone().unwrap_or_default())
        .w(TOAST_W)
        .padding(12.0)
        .gap(12.0)
        .radius(8.0)
        .fill(c.layer_01)
        .border(1.0, mix(th, t.kind))
        .child(top);
    for s in k.shadow_layers(&k.elevation.floating) {
        root = root.box_shadow(s);
    }
    if let Some((label, action)) = t.action {
        let akey = key.clone();
        root = root.child(
            row().pl(28.0).gap(8.0).child(
                Button::new(label)
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Regular)
                    .on_press_tx(move |s: &mut AppState, tx| run_action(s, &akey, action, tx))
                    .build(k)
                    .key(format!("toast/{key}/action")),
            ),
        );
    }
    root.transition(Transition::move_edge(Edge::Bottom))
        .motion(rune::Spring::new(0.28, 0.0))
}

/// A border that carries the status hue faintly, so a failure reads at a glance.
fn mix(th: &Theme, kind: ToastKind) -> rune::Color {
    crate::theme::mix_oklab(th.kit.c.layer_01, th.t.status(kind.hue()), 0.35)
}
