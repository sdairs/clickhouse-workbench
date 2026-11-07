//! `prodsafety` (WB-049, D-12): the query side of prod safety, on top of WB-022's tags, policy and
//! confirmation dialog.
//!
//! - **Per-tab unlock** ([`lock`]): each query tab on a prod target holds a
//!   [`Unlock`](wb_core::safety::query::Unlock), `Locked` until the lock chip is pressed and the
//!   click confirmation accepted. It lives only here, never in `workspace.json`, and ends when
//!   the tab closes, its target changes, its target stops being prod, or the app quits.
//! - **The run gate** ([`gate`], called by WB-025's `run::start_plan`): classifies the planned
//!   statements (`wb_query::sql_class`), asks `check_run`, and either lets the run go (with
//!   `readonly`, which `HttpDirect` sends as `readonly=2`), shows the write warning
//!   ([`banner`]), or opens WB-022's confirmation (`TypedName` for a destructive statement on
//!   an unlocked prod tab, `Simple` off prod). Over the Query API, which carries no settings
//!   until CHG-07, a locked prod tab runs only `Read` statements.
//! - **The frame** ([`frame`], WB-025's `prod_frame` slot): a 2 pt `prod_frame` top edge, the
//!   lock chip ("read-only" outlined while locked, "writes allowed" filled) and the banner.
//!
//! Keys: `prodsafety/frame`, `prodsafety/strip`, `prodsafety/lock`, `prodsafety/relock`,
//! `prodsafety/warning` (`…/run`, `…/unlock`, `…/cancel`); the dialog keeps WB-022's
//! `env_tags/confirm*` keys.

pub mod banner;
#[cfg(test)]
mod guard_tests;
pub mod lock;
pub mod scenes;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::ops::Range;

use rune::{El, Tx, col, row, text};
use wb_core::safety::query::{RunVerdict, StatementClass, Unlock, check_run};
use wb_core::{Confirmation, SafetyPolicy, Target, TargetId};
use wb_query::sql_class::{classify_ranges, verb};
use wb_query::transport::Route;

use crate::feature::{Feature, ViewCtx};
use crate::features::env_tags::confirm::{self, ConfirmRequest};
use crate::features::query::state::{PlannedStatement, Readiness, text_hash};
use crate::shell::TabId;
use crate::state::AppState;

pub static FEATURE: Feature = Feature {
    id: "prodsafety",
    poll: Some(poll),
    ..Feature::NONE
};

/// `AppState::prodsafety`.
#[derive(Default)]
pub struct State {
    tabs: HashMap<TabId, TabLock>,
    /// A run the person already answered for (Run anyway, a confirmed dialog): the next
    /// [`gate`] for the same tab and ranges lets it through with this `readonly`.
    approved: Option<Approved>,
    /// A run to start on the next `poll` (dialogs resolve without a `Tx`).
    go: Option<Go>,
}

/// One query tab's lock and warning.
#[derive(Default)]
pub struct TabLock {
    pub unlock: Unlock,
    /// The target the lock was taken for: a different one relocks.
    target: Option<TargetId>,
    pub warning: Option<Warning>,
}

/// The write warning over a prod editor.
#[derive(Clone, Debug)]
pub struct Warning {
    pub planned: Vec<PlannedStatement>,
    pub class: StatementClass,
    /// `Some(readonly)`: Run anyway sends it with `readonly` (`check_run`'s `Warn`). `None`:
    /// blocked until the tab is unlocked (`NeedsUnlock`).
    pub readonly: Option<bool>,
    /// The statement's keyword for the message ("INSERT", "DROP TABLE").
    pub verb: String,
    /// The buffer it was planned from: an edit drops the warning.
    text_hash: u64,
}

struct Approved {
    tab: TabId,
    ranges: Vec<Range<usize>>,
    readonly: bool,
}

struct Go {
    tab: TabId,
    planned: Vec<PlannedStatement>,
    /// `Some(readonly)`: run it as approved; `None`: through the gate again.
    approve: Option<bool>,
}

impl State {
    /// The tab's lock (`Locked` for a tab never unlocked).
    pub fn unlock(&self, tab: TabId) -> Unlock {
        self.tabs.get(&tab).map(|l| l.unlock).unwrap_or_default()
    }

    pub fn warning(&self, tab: TabId) -> Option<&Warning> {
        self.tabs.get(&tab)?.warning.as_ref()
    }
}

/// Whether "Run read-only" can do anything for `class`: `readonly=2` refuses every write, DDL,
/// destructive and administration statement except `SET` (a session setting), so the others are
/// only offered "Unlock to run" (FU-10). A read, and an unknown statement (it may still be one),
/// are offered.
pub fn readonly_can_run(class: &StatementClass) -> bool {
    matches!(
        class,
        StatementClass::Read | StatementClass::Admin("SET") | StatementClass::Unknown
    )
}

/// The tab's target, when it is prod (by its tag, through WB-022's policy).
pub fn prod_target(s: &AppState, tab: TabId) -> Option<&Target> {
    let id = s.query.tabs.get(&tab)?.target.as_ref()?;
    let t = s.inventory.store.get(id)?;
    SafetyPolicy::new(&s.env_tags.tags)
        .query_readonly_default(t)
        .then_some(t)
}

fn lock_mut(s: &mut AppState, tab: TabId) -> &mut TabLock {
    let target = s.query.tabs.get(&tab).and_then(|t| t.target.clone());
    s.prodsafety.tabs.entry(tab).or_insert_with(|| TabLock {
        target,
        ..TabLock::default()
    })
}

fn set_warning(s: &mut AppState, tab: TabId, w: Option<Warning>) {
    if w.is_some() || s.prodsafety.warning(tab).is_some() {
        lock_mut(s, tab).warning = w;
        s.shell.generation += 1;
    }
}

/// WB-025's run gate: `Some(readonly)` when `planned` may run now on `tab`'s `target`, else
/// `None` after showing the warning or opening the confirmation (the run starts once answered).
pub fn gate(
    s: &mut AppState,
    tab: TabId,
    target: &Target,
    planned: &[PlannedStatement],
) -> Option<bool> {
    let ranges: Vec<Range<usize>> = planned.iter().map(|p| p.range.clone()).collect();
    if let Some(a) = s.prodsafety.approved.take()
        && a.tab == tab
        && a.ranges == ranges
    {
        set_warning(s, tab, None);
        return Some(a.readonly);
    }
    let prod = SafetyPolicy::new(&s.env_tags.tags).query_readonly_default(target);
    let text = s.query.tabs.get(&tab)?.edit.text.as_str();
    let (class, worst) = classify_ranges(text, &ranges);
    let worst_sql = worst.and_then(|r| text.get(r)).unwrap_or_default();
    let what = match class {
        StatementClass::Destructive(l) | StatementClass::Admin(l) => l.to_owned(),
        _ => verb(worst_sql).unwrap_or_else(|| class.label().to_owned()),
    };
    let hash = text_hash(text);
    let statements: Vec<String> = planned
        .iter()
        .filter_map(|p| text.get(p.range.clone()))
        .take(5)
        .map(str::to_owned)
        .collect();
    let settings = matches!(
        crate::features::query::run::readiness(s, tab),
        Readiness::Ready {
            route: Route::Http,
            ..
        }
    );
    let unlock = s.prodsafety.unlock(tab);
    let warning = |readonly| Warning {
        planned: planned.to_vec(),
        class,
        readonly,
        verb: what.clone(),
        text_hash: hash,
    };
    match check_run(prod, &unlock, &class, settings) {
        RunVerdict::Run { readonly } => {
            set_warning(s, tab, None);
            Some(readonly)
        }
        RunVerdict::Warn { readonly, .. } => {
            set_warning(s, tab, Some(warning(Some(readonly))));
            None
        }
        RunVerdict::NeedsUnlock { .. } => {
            set_warning(s, tab, Some(warning(None)));
            None
        }
        RunVerdict::NeedsConfirm { level, .. } => {
            set_warning(s, tab, None);
            confirm_destructive(s, tab, target, planned, &what, statements, level);
            None
        }
    }
}

/// WB-022's dialog for a destructive statement, the statements in place of the command list.
fn confirm_destructive(
    s: &mut AppState,
    tab: TabId,
    target: &Target,
    planned: &[PlannedStatement],
    verb: &str,
    statements: Vec<String>,
    level: Confirmation,
) {
    let name = target.display_name.clone();
    let planned = planned.to_vec();
    let mut body = vec![format!(
        "This statement can delete data or objects on {name}, and it can't be undone."
    )];
    if level == Confirmation::TypedName {
        body.push(format!(
            "{name} is tagged prod. Writes are allowed in this tab, so it will run as written."
        ));
    }
    confirm::request(
        s,
        ConfirmRequest {
            title: format!("Run {verb} on {name}?"),
            body,
            // SQL, not a shell command: a plain mono block, no `$` (FU-10).
            code: Some(statements.join("\n")),
            confirm_label: "Run".to_owned(),
            ..ConfirmRequest::new(level, name, move |s: &mut AppState, ok| {
                if ok {
                    s.prodsafety.go = Some(Go {
                        tab,
                        planned,
                        approve: Some(false),
                    });
                }
            })
        },
    )
}

/// Starts `planned` on `tab` as approved with `readonly` (Run anyway, Run read-only).
pub fn run_approved(
    s: &mut AppState,
    tab: TabId,
    planned: Vec<PlannedStatement>,
    readonly: bool,
    tx: &mut Tx,
) {
    s.prodsafety.approved = Some(Approved {
        tab,
        ranges: planned.iter().map(|p| p.range.clone()).collect(),
        readonly,
    });
    set_warning(s, tab, None);
    crate::features::query::run::start_plan(s, tab, planned, None, tx);
    // Not taken: the run didn't reach the gate (already running, target gone).
    s.prodsafety.approved = None;
}

/// Drops the warning on `tab` (Cancel).
pub fn dismiss(s: &mut AppState, tab: TabId) {
    set_warning(s, tab, None);
}

/// WB-025's `prod_frame` slot: the red edge, the lock strip and the warning, on prod tabs only.
pub fn frame(s: &AppState, tab: TabId, vcx: &mut ViewCtx<'_>) -> Option<El> {
    let target = prod_target(s, tab)?;
    let k = vcx.th.kit;
    let red = vcx.th.t.prod_frame;
    let unlocked = s.prodsafety.unlock(tab).is_unlocked();
    let name = &target.display_name;
    let edge = rune::el()
        .key("prodsafety/frame")
        .role("separator")
        .label(format!("{name} is a prod target"))
        .w_full()
        .h(2.0)
        .fill(red);
    let hint = if unlocked {
        format!("Writes to {name} are allowed in this tab.")
    } else {
        format!("{name} is prod: queries in this tab run read-only.")
    };
    let strip = row()
        .key("prodsafety/strip")
        .w_full()
        .h(30.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .fill(k.c.page)
        .child(
            text(hint)
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate()
                .shrink()
                .grow(1.0),
        )
        .child(lock::chip(tab, unlocked, vcx));
    let mut c = col().w_full().child(edge).child(strip);
    if let Some(b) = banner::view(s, tab, target, vcx) {
        c = c.child(b);
    }
    Some(c)
}

fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    let _ = now;
    let mut changed = false;
    // Closed tabs let go of their lock.
    let before = s.prodsafety.tabs.len();
    s.prodsafety
        .tabs
        .retain(|id, _| s.query.tabs.contains_key(id));
    changed |= s.prodsafety.tabs.len() != before;
    let policy = SafetyPolicy::new(&s.env_tags.tags);
    for (id, q) in &s.query.tabs {
        let prod = q
            .target
            .as_ref()
            .and_then(|t| s.inventory.store.get(t))
            .is_some_and(|t| policy.query_readonly_default(t));
        let lock = s.prodsafety.tabs.entry(*id).or_insert_with(|| TabLock {
            target: q.target.clone(),
            ..TabLock::default()
        });
        // A new target, or one that is no longer prod, relocks.
        if lock.target != q.target || !prod {
            lock.target = q.target.clone();
            if lock.unlock.is_unlocked() {
                lock.unlock = Unlock::Locked;
                changed = true;
            }
            if lock.warning.take().is_some() {
                changed = true;
            }
        }
        if lock
            .warning
            .as_ref()
            .is_some_and(|w| w.text_hash != text_hash(&q.edit.text))
        {
            lock.warning = None;
            changed = true;
        }
    }
    if let Some(go) = s.prodsafety.go.take() {
        match go.approve {
            Some(readonly) => run_approved(s, go.tab, go.planned, readonly, tx),
            None => {
                crate::features::query::run::start_plan(s, go.tab, go.planned, None, tx);
            }
        }
        changed = true;
    }
    if changed {
        s.shell.generation += 1;
    }
    changed
}
