//! Recent activity: the last [`SHOWN`] lifecycle actions, newest first, from a
//! [`RecentActivity`] provider. Until WB-046 registers its `ActivityStore` provider ([`provider`],
//! one line), the fallback reads WB-008's command log: only records whose invocation was
//! `mutating` and has ended (FU-17: a running start isn't "started dev" yet), rendered "12:04 ·
//! Workbench · started test in ~/acme", a failure as "couldn't start dev: port in use" with ✕
//! and an unknown ending with the faint `?`. Clicking an entry opens that record in the Command
//! log dock.
//!
//! `poll` lands the command log into `State::activity` only when its generation moves.

use std::collections::HashMap;
use std::time::Duration;

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize};
use wb_chctl::CommandRecord;
use wb_core::TargetId;
use wb_core::activity::Outcome;
use wb_core::activity::sources::command_log;
use wb_core::command_log::utc_hms;
use wb_core::projects::abbreviate_home;

use crate::feature::ViewCtx;
use crate::state::AppState;

/// Entries shown.
pub const SHOWN: usize = 8;

/// One line of the list.
#[derive(Clone, Debug, PartialEq)]
pub struct ActivityLine {
    /// `HH:MM` (UTC, as the command log shows times).
    pub time: String,
    /// "Workbench", "You", "Agent · claude".
    pub actor: String,
    /// "started test in ~/acme".
    pub summary: String,
    /// How it ended (never running: only ended commands are listed).
    pub outcome: Outcome,
    /// The command-log record it opens.
    pub record: Option<u64>,
}

impl ActivityLine {
    /// "12:04 · Workbench · started test in ~/acme".
    pub fn text(&self) -> String {
        format!("{} · {} · {}", self.time, self.actor, self.summary)
    }
}

/// Where recent activity comes from.
pub trait RecentActivity {
    /// The newest `n` entries, newest first.
    fn recent(&self, n: usize) -> Vec<ActivityLine>;
}

/// The actor as people read it.
pub fn actor(a: &str) -> String {
    match a {
        "app:workbench" => "Workbench".to_owned(),
        "human" => "You".to_owned(),
        "ci" => "CI".to_owned(),
        a => match a.strip_prefix("agent:") {
            Some(id) if !id.is_empty() => format!("Agent · {id}"),
            _ => "Unknown".to_owned(),
        },
    }
}

/// The fallback provider: WB-008's command log, Cloud ids named from the inventory (`names`:
/// service id → name; the short id when it isn't there).
pub struct CommandLogActivity<'a> {
    pub records: &'a [CommandRecord],
    pub names: HashMap<String, String>,
}

impl CommandLogActivity<'_> {
    pub fn line(r: &CommandRecord, names: &HashMap<String, String>) -> ActivityLine {
        let hm = utc_hms(r.started_at);
        let time = hm.get(..5).unwrap_or(&hm).to_owned();
        let mut summary = super::summarize::summarize_named(r, &|id| names.get(id).cloned());
        if let Some(cwd) = &r.cwd
            && super::summarize::known(&r.args).is_some()
            && r.args.first().is_some_and(|a| a == "local")
            && command_log::outcome(r) == Outcome::Ok
        {
            summary = format!("{summary} in {}", abbreviate_home(cwd));
        }
        ActivityLine {
            time,
            actor: actor(&r.actor),
            summary,
            outcome: command_log::outcome(r),
            record: Some(r.id),
        }
    }
}

impl RecentActivity for CommandLogActivity<'_> {
    fn recent(&self, n: usize) -> Vec<ActivityLine> {
        let mut mine: Vec<&CommandRecord> = self
            .records
            .iter()
            .filter(|r| r.mutating && r.outcome.is_finished())
            .collect();
        mine.sort_by(|a, b| b.started_at.cmp(&a.started_at).then(b.id.cmp(&a.id)));
        mine.into_iter()
            .take(n)
            .map(|r| Self::line(r, &self.names))
            .collect()
    }
}

/// Cloud service and Postgres ids → their names, from the inventory.
pub fn cloud_names(s: &AppState) -> HashMap<String, String> {
    s.inventory
        .store
        .iter()
        .filter_map(|t| match &t.id {
            TargetId::CloudService { id, .. } | TargetId::CloudPostgres { id, .. } => {
                Some((id.clone(), t.display_name.clone()))
            }
            _ => None,
        })
        .collect()
}

/// The provider in use. Registration point: WB-046 replaces this one line with its store.
pub fn provider<'a>(
    records: &'a [CommandRecord],
    names: HashMap<String, String>,
) -> Box<dyn RecentActivity + 'a> {
    Box::new(CommandLogActivity { records, names })
}

/// Lands the newest lines when the command log moved. True when they changed.
pub fn land(s: &mut AppState) -> bool {
    let log = &s.commandlog.log;
    // Names come from the inventory, so a landed service list renames old lines too.
    // A command whose job still runs isn't listed until the job ends (FU-17).
    let running = crate::features::activity::fetch::running_jobs(s);
    let g = (
        log.generation(),
        s.inventory.store.generation(),
        crate::features::activity::fetch::running_key(&running),
    );
    if s.fleet.seen_log.as_ref() == Some(&g) {
        return false;
    }
    s.fleet.seen_log = Some(g);
    let records = crate::features::activity::fetch::unheld(log.records(), &running);
    let lines = provider(&records, cloud_names(s)).recent(SHOWN);
    if lines == s.fleet.activity {
        return false;
    }
    s.fleet.activity = lines;
    true
}

fn open_record(s: &mut AppState, id: u64, tx: &mut Tx) {
    crate::features::commandlog::open_dock(s);
    crate::features::commandlog::land(s);
    crate::features::commandlog::select(s, id);
    tx.wake_after(Duration::ZERO);
}

/// The list, or nothing when there is no activity yet.
pub fn view(s: &AppState, vcx: &ViewCtx<'_>) -> Option<El> {
    let lines = &s.fleet.activity;
    if lines.is_empty() {
        return None;
    }
    let th = vcx.th;
    let k = th.kit;
    let mut list = col()
        .key("fleet/activity")
        .role("list")
        .label("Recent activity")
        .w_full()
        .gap(1.0);
    for (i, l) in lines.iter().enumerate() {
        let mut r = row()
            .key(format!("fleet/activity/{i}"))
            .role("listitem")
            .label(l.text())
            .w_full()
            .h(26.0)
            .px(8.0)
            .gap(6.0)
            .center_y()
            .radius(k.radius.md)
            .child(
                text(l.time.clone())
                    .font(k.ty.mono)
                    .color(k.c.text_faint)
                    .a11y_hidden(),
            )
            .child(
                text(format!("· {} ·", l.actor))
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .a11y_hidden(),
            )
            .child(
                text(l.summary.clone())
                    .font(k.ty.ui)
                    .color(k.c.text_base)
                    .truncate()
                    .help_when_truncated(l.summary.clone())
                    .shrink()
                    .a11y_hidden(),
            );
        if l.outcome != Outcome::Ok {
            r = r.child(crate::features::activity::fleet_strip::outcome_mark(
                &l.outcome, *th,
            ));
        }
        if let Some(id) = l.record {
            r = r.on_press_tx(move |s: &mut AppState, tx: &mut Tx| open_record(s, id, tx));
        }
        list = list.child(k.interactive(r));
    }
    let footer = Button::new("Command log")
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .help("Open the full command log")
        .on_press(|s: &mut AppState| crate::features::commandlog::open_dock(s))
        .build(k)
        .key("fleet/activity/all");
    Some(
        col()
            .w_full()
            .gap(6.0)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .child(super::heading(vcx, "Recent activity"))
                    .child(rune::el().grow(1.0))
                    .child(footer),
            )
            .child(
                col()
                    .w_full()
                    .padding(4.0)
                    .radius(k.radius.md)
                    .fill(k.c.layer_01)
                    .border(1.0, k.c.border_muted)
                    .child(list),
            ),
    )
}
