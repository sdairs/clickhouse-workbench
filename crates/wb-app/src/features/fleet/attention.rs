//! The attention strip: [`attention`] turns exact rules (WB-023's table, rows 1–11) into items,
//! critical before warning before info, oldest first within a severity; [`gather`] builds its
//! inputs from the app; [`view`] draws at most [`SHOWN`] of them, then "<n> more".
//!
//! Filters never apply here. Unknown status (not refreshed, auth needed) is never an item by
//! itself; row 4 covers auth. Rows 5, 8 and 11 can be dismissed: a dismissal holds while the
//! condition does, and `poll` forgets it once the condition clears ([`prune`]).

use std::collections::BTreeSet;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rune::{El, Icon, Tx, col, el, icon, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant};
use wb_chctl::models::cloud_auth::AuthState;
use wb_core::remotes::HealthState;
use wb_core::{Engine, TargetId};
use wb_core::{EnvTag, EnvTags, JobId, JobState, Location, Scope, ScopeHealth, Status, Target};

use crate::feature::ViewCtx;
use crate::features::cloud_auth::CloudAuthState;
use crate::features::cloud_auth::state::Check;
use crate::state::AppState;
use crate::theme::{self, StatusHue};

/// Items shown before "<n> more".
pub const SHOWN: usize = 5;
/// Row 5 looks this far back (seconds).
pub const JOB_WINDOW: Duration = Duration::from_secs(60 * 60);
/// Row 8 waits this long before a failing source is an item.
pub const STALE_AFTER: Duration = Duration::from_secs(2 * 60);
/// The access-list entry row 9 looks for.
pub const ANY_IP: &str = "0.0.0.0/0";

/// One refresh source that isn't fresh: a thin view over `InventoryStore::health`.
#[derive(Clone, Debug, PartialEq)]
pub struct SourceHealth {
    /// An element-key part, no `/`.
    pub key: String,
    pub scope: Scope,
    /// The sidebar section it feeds ("Local · ~/acme", "Cloud · Acme Inc").
    pub section: String,
    /// The project display, org name or group.
    pub place: String,
    /// Failing since (`ScopeHealth::Stale::since` on the wall clock).
    pub since: SystemTime,
    /// The chctl error code (or failure kind).
    pub code: String,
}

/// A job as the strip reads it.
#[derive(Clone, Debug, PartialEq)]
pub struct JobSummary {
    pub id: JobId,
    pub title: String,
    pub state: JobState,
    /// When it ended, once finished.
    pub ended: Option<SystemTime>,
}

/// Dismissed item keys.
pub type Dismissals = BTreeSet<String>;

/// Everything [`attention`] reads.
pub struct AttentionInputs<'a> {
    pub targets: &'a [Target],
    pub sources: &'a [SourceHealth],
    pub jobs: &'a [JobSummary],
    pub auth: &'a CloudAuthState,
    pub tags: &'a EnvTags,
    pub dismissed: &'a Dismissals,
    pub now: SystemTime,
    /// When each remote was last reached (row 3's age); a remote missing here was never reached.
    pub last_seen: &'a [(TargetId, SystemTime)],
    /// Cloud services whose `ipAccessList` holds `0.0.0.0/0` (row 9). The inventory keeps no
    /// access list, so this comes from the `service get` each open Service page holds.
    pub open_to_any: &'a [TargetId],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Critical,
    Warning,
    /// Work in progress: the shared transition glyph (◐), as the toolbar's jobs indicator.
    Progress,
    Info,
}

/// What an item's button (or a press on its text) does.
#[derive(Clone, Debug, PartialEq)]
pub enum AttentionAction {
    SelectTarget(TargetId),
    SignIn,
    OpenJob(JobId),
    /// Refresh this source now.
    Retry(Scope),
    /// The Service page's Overview.
    OpenOverview(TargetId),
    OpenJobsDock,
    /// Sets the Environment filter to `prod? (untagged)`.
    ShowSuggested,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AttentionItem {
    /// Stable while the condition holds; an element-key part (no `/`).
    pub key: String,
    pub severity: Severity,
    pub text: String,
    pub target: Option<TargetId>,
    pub action: AttentionAction,
    pub dismissible: bool,
    /// How old the condition is, for "oldest first" (`None`: no age known, sorts first).
    pub since: Option<SystemTime>,
    /// The table row it comes from (1–11), the tie-breaker.
    pub rule: u8,
}

/// "40 s", "3 min", "2 h", "5 d".
pub fn age(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        86_400.. => format!("{} d", s / 86_400),
        3600.. => format!("{} h", s / 3600),
        60.. => format!("{} min", s / 60),
        _ => format!("{s} s"),
    }
}

fn ago(now: SystemTime, t: SystemTime) -> Duration {
    now.duration_since(t).unwrap_or_default()
}

fn item(
    rule: u8,
    severity: Severity,
    key: String,
    text: String,
    target: Option<TargetId>,
    action: AttentionAction,
) -> AttentionItem {
    AttentionItem {
        key,
        severity,
        text,
        target,
        action,
        dismissible: matches!(rule, 5 | 8 | 11),
        since: None,
        rule,
    }
}

fn is_prod(t: &Target, tags: &EnvTags) -> bool {
    t.env
        .as_ref()
        .or_else(|| tags.get(&t.id))
        .is_some_and(EnvTag::is_prod)
}

fn select(t: &Target) -> AttentionAction {
    AttentionAction::SelectTarget(t.id.clone())
}

/// Every item the rules produce, sorted, without the dismissed ones.
pub fn attention(i: &AttentionInputs<'_>) -> Vec<AttentionItem> {
    let mut out = Vec::new();
    // 1–3: failed, degraded, unreachable targets.
    for t in i.targets {
        let k = t.id.key();
        let remote = matches!(t.location, Location::Remote { .. });
        match t.status {
            Status::Failed => {
                let text = if remote {
                    format!("{}: authentication failed", t.display_name)
                } else {
                    format!("{} failed", t.display_name)
                };
                out.push(item(
                    1,
                    Severity::Critical,
                    format!("failed-{k}"),
                    text,
                    Some(t.id.clone()),
                    select(t),
                ));
            }
            Status::Degraded => {
                let raw = t
                    .facts
                    .cloud_state
                    .clone()
                    .or_else(|| t.facts.raw_state.clone())
                    .unwrap_or_else(|| "degraded".to_owned());
                out.push(item(
                    2,
                    Severity::Critical,
                    format!("degraded-{k}"),
                    format!("{} is {raw}", t.display_name),
                    Some(t.id.clone()),
                    select(t),
                ));
            }
            Status::Unreachable if remote => {
                let seen = i.last_seen.iter().find(|(id, _)| *id == t.id).map(|p| p.1);
                let text = match seen {
                    Some(at) => {
                        format!("{} unreachable for {}", t.display_name, age(ago(i.now, at)))
                    }
                    None => format!("{} never reached", t.display_name),
                };
                let mut it = item(
                    3,
                    Severity::Critical,
                    format!("unreachable-{k}"),
                    text,
                    Some(t.id.clone()),
                    select(t),
                );
                it.since = seen;
                out.push(it);
            }
            _ => {}
        }
    }
    // 4: Cloud credentials need a sign-in.
    if let Check::Known(st) = &i.auth.check {
        let message = match st {
            AuthState::NeedsSignIn { message, .. } | AuthState::LoginRequired { message } => {
                Some(message.as_str())
            }
            _ => None,
        };
        if let Some(m) = message {
            let text = if m.trim().is_empty() {
                "Cloud sign-in needed".to_owned()
            } else {
                format!("Cloud sign-in needed: {}", m.trim())
            };
            out.push(item(
                4,
                Severity::Critical,
                "cloud-sign-in".to_owned(),
                text,
                None,
                AttentionAction::SignIn,
            ));
        }
    }
    // 5: jobs that failed or ended unknown in the last hour; 10: jobs running.
    let mut running = 0;
    for j in i.jobs {
        match (&j.state, j.ended) {
            (JobState::Queued | JobState::Running { .. }, _) => running += 1,
            (JobState::Failed { .. } | JobState::Unknown { .. }, Some(end))
                if ago(i.now, end) <= JOB_WINDOW =>
            {
                let text = match j.state {
                    JobState::Failed { .. } => format!("{} failed", j.title),
                    _ => format!("{} needs a re-check", j.title),
                };
                let mut it = item(
                    5,
                    Severity::Critical,
                    format!("job-{}", j.id.0),
                    text,
                    None,
                    AttentionAction::OpenJob(j.id),
                );
                it.since = Some(end);
                out.push(it);
            }
            _ => {}
        }
    }
    // 6: prod targets stopped (idle is not stopped).
    for t in i.targets {
        if t.status == Status::Stopped && is_prod(t, i.tags) {
            out.push(item(
                6,
                Severity::Warning,
                format!("prod-stopped-{}", t.id.key()),
                format!("{} (prod) is stopped", t.display_name),
                Some(t.id.clone()),
                select(t),
            ));
        }
    }
    // 7: Docker down under a project with local Postgres; 8: any other failing source.
    for src in i.sources {
        let docker = src.code == "docker_unavailable"
            && matches!(
                &src.scope,
                Scope::LocalProject { project, engine: Engine::Postgres }
                    if i.targets.iter().any(|t| matches!(
                        &t.id,
                        TargetId::LocalPostgres { project: p, .. } if p == project
                    ))
            );
        let mut it = if docker {
            // ✕, as the sidebar's "Docker isn't running" row (FU-11).
            item(
                7,
                Severity::Critical,
                format!("docker-{}", src.key),
                format!("Docker isn't running (Postgres in {})", src.place),
                None,
                AttentionAction::Retry(src.scope.clone()),
            )
        } else if ago(i.now, src.since) > STALE_AFTER {
            item(
                8,
                Severity::Warning,
                format!("stale-{}", src.key),
                format!(
                    "Couldn't refresh {} for {}",
                    src.section,
                    age(ago(i.now, src.since))
                ),
                None,
                AttentionAction::Retry(src.scope.clone()),
            )
        } else {
            continue;
        };
        it.since = Some(src.since);
        out.push(it);
    }
    // 9: prod services open to any address.
    for t in i.targets {
        if i.open_to_any.contains(&t.id) && is_prod(t, i.tags) {
            out.push(item(
                9,
                Severity::Warning,
                format!("open-{}", t.id.key()),
                format!("{} (prod) accepts connections from any IP", t.display_name),
                Some(t.id.clone()),
                AttentionAction::OpenOverview(t.id.clone()),
            ));
        }
    }
    if running > 0 {
        out.push(item(
            10,
            Severity::Progress,
            "jobs-running".to_owned(),
            format!(
                "{} in progress",
                crate::features::jobs::indicator::label(running)
            ),
            None,
            AttentionAction::OpenJobsDock,
        ));
    }
    // 11: untagged targets that look like prod.
    let suggested = i
        .targets
        .iter()
        .filter(|t| {
            t.env.is_none()
                && i.tags.get(&t.id).is_none()
                && i.tags
                    .suggestion(t)
                    .is_some_and(|sg| sg.tag == EnvTag::Prod)
        })
        .count();
    if suggested > 0 {
        let text = if suggested == 1 {
            "1 target looks like prod but is untagged".to_owned()
        } else {
            format!("{suggested} targets look like prod but are untagged")
        };
        out.push(item(
            11,
            Severity::Info,
            "untagged-prod".to_owned(),
            text,
            None,
            AttentionAction::ShowSuggested,
        ));
    }
    out.retain(|it| !(it.dismissible && i.dismissed.contains(&it.key)));
    out.sort_by(|a, b| {
        let since = |x: &AttentionItem| x.since.unwrap_or(UNIX_EPOCH);
        (a.severity, since(a), a.rule, &a.text).cmp(&(b.severity, since(b), b.rule, &b.text))
    });
    out
}

/// Forgets dismissals whose condition has cleared (`current` is every item key, dismissed or
/// not). True when it dropped one.
pub fn prune(dismissed: &mut Dismissals, current: &BTreeSet<String>) -> bool {
    let before = dismissed.len();
    dismissed.retain(|k| current.contains(k));
    dismissed.len() != before
}

/// The inputs [`attention`] needs, owned, as of `s` (see [`Gathered::inputs`]).
pub struct Gathered {
    pub targets: Vec<Target>,
    pub sources: Vec<SourceHealth>,
    pub jobs: Vec<JobSummary>,
    pub last_seen: Vec<(TargetId, SystemTime)>,
    pub open_to_any: Vec<TargetId>,
    pub now: SystemTime,
}

impl Gathered {
    pub fn inputs<'a>(&'a self, s: &'a AppState, dismissed: &'a Dismissals) -> AttentionInputs<'a> {
        AttentionInputs {
            targets: &self.targets,
            sources: &self.sources,
            jobs: &self.jobs,
            auth: &s.cloud_auth,
            tags: &s.env_tags.tags,
            dismissed,
            now: self.now,
            last_seen: &self.last_seen,
            open_to_any: &self.open_to_any,
        }
    }
}

/// App time `t` on the wall clock, given that app time `now` is `wall`.
fn wall_at(wall: SystemTime, now: f64, t: f64) -> SystemTime {
    let back = (now - t).max(0.0);
    wall.checked_sub(Duration::from_secs_f64(back))
        .unwrap_or(UNIX_EPOCH)
}

/// Every source that isn't fresh: each open project's two lists, the global list while watched,
/// each org's two lists and the org list itself.
fn sources(s: &AppState, wall: SystemTime, now: f64) -> Vec<SourceHealth> {
    let inv = &s.inventory;
    let mut scopes: Vec<(String, Scope, String, String)> = Vec::new();
    for p in s.projects.projects.ordered() {
        for (engine, tag) in [
            (Engine::ClickHouse, "clickhouse"),
            (Engine::Postgres, "postgres"),
        ] {
            scopes.push((
                format!("local-{}-{tag}", p.id),
                Scope::LocalProject {
                    project: p.path.clone(),
                    engine,
                },
                format!("Local · {}", p.display),
                p.display.clone(),
            ));
        }
    }
    if inv
        .scheduler
        .is_watched(&crate::features::local_servers::GLOBAL)
    {
        scopes.push((
            "local-global".to_owned(),
            Scope::LocalGlobal,
            "Local · all projects".to_owned(),
            "all projects".to_owned(),
        ));
    }
    for o in crate::features::cloud_services::orgs::sorted(inv) {
        let key = super::cards::part(&o.id);
        let section = format!("Cloud · {}", o.name);
        scopes.push((
            format!("cloud-{key}"),
            Scope::CloudOrg(o.id.clone()),
            section.clone(),
            o.name.clone(),
        ));
        scopes.push((
            format!("cloud-pg-{key}"),
            Scope::CloudPostgresOrg(o.id.clone()),
            section,
            o.name.clone(),
        ));
    }
    let mut out: Vec<SourceHealth> = scopes
        .into_iter()
        .filter_map(
            |(key, scope, section, place)| match inv.store.health(&scope) {
                ScopeHealth::Stale { since, code } => Some(SourceHealth {
                    key,
                    scope,
                    section,
                    place,
                    since: wall_at(wall, now, since),
                    code,
                }),
                _ => None,
            },
        )
        .collect();
    if let ScopeHealth::Stale { since, code } = &inv.orgs_health {
        out.push(SourceHealth {
            key: "cloud-orgs".to_owned(),
            scope: Scope::CloudOrg(String::new()),
            section: "Cloud organizations".to_owned(),
            place: "Cloud".to_owned(),
            since: wall_at(wall, now, *since),
            code: code.clone(),
        });
    }
    out
}

/// The app's attention inputs now.
pub fn gather(s: &AppState) -> Gathered {
    let wall = super::wall_now(s);
    let now = s.fleet.now;
    let targets: Vec<Target> = s.inventory.store.iter().cloned().collect();
    let jobs = s
        .jobs
        .runner
        .jobs()
        .map(|j| JobSummary {
            id: j.id,
            title: j.spec.title.clone(),
            state: j.state.clone(),
            ended: j
                .state
                .is_finished()
                .then(|| wall_at(wall, now, j.started_at + j.secs.unwrap_or(0.0))),
        })
        .collect();
    let last_seen = s
        .remotes
        .registry
        .iter()
        .filter_map(|r| {
            let at = match s.remotes.probes.health(r.id) {
                HealthState::Ok { at, .. } => *at,
                HealthState::Failing {
                    last_seen: Some(t), ..
                } => *t,
                _ => return None,
            };
            Some((r.target_id(), at))
        })
        .collect();
    let open_to_any = s
        .cloud_services
        .pages
        .values()
        .filter(|p| {
            p.service
                .as_ref()
                .is_some_and(|svc| svc.ip_access_list.iter().any(|e| e.source == ANY_IP))
        })
        .map(|p| p.target.clone())
        .collect();
    Gathered {
        targets,
        sources: sources(s, wall, now),
        jobs,
        last_seen,
        open_to_any,
        now: wall,
    }
}

/// The current items and the keys of every item before dismissals.
pub fn current(s: &AppState) -> (Vec<AttentionItem>, BTreeSet<String>) {
    let g = gather(s);
    let none = Dismissals::new();
    let all = attention(&g.inputs(s, &none));
    let keys = all.iter().map(|i| i.key.clone()).collect();
    let shown = all
        .into_iter()
        .filter(|i| !(i.dismissible && s.fleet.dismissed.contains(&i.key)))
        .collect();
    (shown, keys)
}

/// Runs an item's action.
pub fn run(s: &mut AppState, a: &AttentionAction, tx: &mut Tx) {
    match a {
        AttentionAction::SelectTarget(id) => super::cards::select_target(s, id),
        AttentionAction::SignIn => {
            if let Some(act) = crate::action::find("cloud.sign-in") {
                (act.run)(s, tx);
            }
        }
        AttentionAction::OpenJob(id) => {
            crate::features::jobs::select(s, *id);
            crate::features::jobs::open_dock(s);
        }
        AttentionAction::Retry(scope) => super::refresh_scope(s, scope),
        AttentionAction::OpenOverview(id) => {
            super::cards::select_target(s, id);
            crate::features::cloud_services::page::open(s, id);
        }
        AttentionAction::OpenJobsDock => crate::features::jobs::open_dock(s),
        AttentionAction::ShowSuggested => {
            super::filters::set(s, |f| f.env = super::filters::EnvFilter::SuggestedProd);
        }
    }
    tx.wake_after(Duration::ZERO);
}

/// ▲ (Inter has no triangle glyph at this size).
static TRIANGLE: Icon = Icon {
    name: "wb-fleet-warning",
    view: 8.0,
    body: r#"<path d="M4 0.8L7.4 7.2H0.6Z" fill="currentColor"/>"#,
};

/// The severity glyph: ✕ red, ▲ and • neutral (amber is for transitions only).
fn glyph(vcx: &ViewCtx<'_>, sev: Severity) -> El {
    let th = vcx.th;
    let k = th.kit;
    let (g, label) = match sev {
        Severity::Critical => {
            return el()
                .size(12.0, 12.0)
                .center()
                .role("image")
                .label("critical")
                .child(theme::status_dot(th.t, StatusHue::Failed, false).a11y_hidden());
        }
        Severity::Progress => {
            return el()
                .size(12.0, 12.0)
                .center()
                .role("image")
                .label("in progress")
                .child(theme::status_dot(th.t, StatusHue::Transition, false).a11y_hidden());
        }
        Severity::Warning => (
            icon(&TRIANGLE, 8.0).color(k.c.text_base).a11y_hidden(),
            "warning",
        ),
        Severity::Info => (
            el().size(5.0, 5.0)
                .radius(2.5)
                .fill(k.c.text_faint)
                .a11y_hidden(),
            "info",
        ),
    };
    el().size(12.0, 12.0)
        .center()
        .role("image")
        .label(label)
        .child(g)
}

fn action_label(a: &AttentionAction) -> &'static str {
    match a {
        AttentionAction::SelectTarget(_) => "Show",
        AttentionAction::SignIn => "Sign in",
        AttentionAction::OpenJob(_) => "Open job",
        AttentionAction::Retry(_) => "Retry",
        AttentionAction::OpenOverview(_) => "Open Overview",
        AttentionAction::OpenJobsDock => "Show jobs",
        AttentionAction::ShowSuggested => "Show them",
    }
}

fn item_row(it: &AttentionItem, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let key = format!("fleet/attention/{}", it.key);
    let ink = match it.severity {
        Severity::Info => k.c.text_muted,
        _ => k.c.text_base,
    };
    let act = it.action.clone();
    let button = Button::new(action_label(&it.action))
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .on_press_tx(move |s: &mut AppState, tx: &mut Tx| run(s, &act, tx))
        .build(k)
        .key(format!("{key}/action"));
    let mut r = row()
        .key(key.clone())
        .role("listitem")
        .label(it.text.clone())
        .w_full()
        .h(30.0)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(k.radius.md)
        .child(glyph(vcx, it.severity))
        .child(
            text(it.text.clone())
                .font(k.ty.ui)
                .color(ink)
                .truncate()
                .help_when_truncated(it.text.clone())
                .grow(1.0)
                .shrink()
                .a11y_hidden(),
        )
        .child(button);
    if it.dismissible {
        let dkey = it.key.clone();
        r = r.child(
            IconButton::new(k.glyph.close)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label("Dismiss")
                .help("Dismiss until this clears and comes back")
                .on_press(move |s: &mut AppState| {
                    s.fleet.dismissed.insert(dkey.clone());
                })
                .build(k)
                .key(format!("{key}/dismiss")),
        );
    }
    k.interactive(r)
}

/// The strip, or nothing when there are no items (an empty strip is hidden, not "All good").
pub fn view(s: &AppState, items: &[AttentionItem], vcx: &ViewCtx<'_>) -> Option<El> {
    if items.is_empty() {
        return None;
    }
    let k = vcx.th.kit;
    let all = s.fleet.attention_all;
    let n = if all {
        items.len()
    } else {
        items.len().min(SHOWN)
    };
    let mut list = col()
        .key("fleet/attention")
        .role("list")
        .label("Attention")
        .w_full()
        .padding(4.0)
        .gap(2.0)
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted);
    for it in &items[..n] {
        list = list.child(item_row(it, vcx));
    }
    if items.len() > SHOWN {
        let label = if all {
            "Show fewer".to_owned()
        } else {
            format!("{} more", items.len() - SHOWN)
        };
        list = list.child(
            row().w_full().px(4.0).child(
                Button::new(label)
                    .variant(ButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut AppState| s.fleet.attention_all ^= true)
                    .build(k)
                    .key("fleet/attention/more"),
            ),
        );
    }
    Some(
        col()
            .w_full()
            .gap(6.0)
            .child(super::heading(vcx, "Attention"))
            .child(list),
    )
}
