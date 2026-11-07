//! The cards: one per location, in sidebar order — open projects (active first), "all
//! projects" while it is watched, Cloud orgs by name, Remote groups by name — each a header
//! (title as the sidebar section and one action, with the status counts on a line under both)
//! over a row per target.
//!
//! A row ([`rows`](super::rows)): status dot, name, `PG` for Postgres, env badge, short
//! version, detail (local `:8123`, Cloud replicas × memory while running, Postgres `pg17`, remote `up 3 d` / `unreachable · 3m`, else the state
//! word). The name keeps its width; the detail is what truncates. At most [`ROWS`] rows, then
//! "Show all (N)". A press selects the target (sidebar and inspector); a double press opens a
//! Cloud target's page, or reveals a local or remote one in the sidebar.
//!
//! Cards show their sidebar section's states: "Checking…" before the first answer, the rows
//! dimmed under the shared "Couldn't refresh" row while stale, an empty state that teaches the
//! command, and Cloud's sign-in state.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rune::{El, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize};
use wb_core::projects::ProjectId;
use wb_core::{Engine, Lane, RefreshKind, Scope, ScopeHealth, Source, Target, TargetId};

use crate::feature::{Selection, ViewCtx};
use crate::features::cloud_auth::WriteAbility;
use crate::features::{cloud_services, local_servers, remotes};
use crate::state::AppState;

use super::empty::{self, Entry};
use super::filters::LocationFilter;
use super::rows::{counts, loading_row, stale_row, target_row};

/// Rows a card shows before "Show all (N)".
pub const ROWS: usize = 12;
/// The narrowest a card gets (points).
pub const MIN_W: f32 = 300.0;
/// Space between cards.
pub const GAP: f32 = 12.0;

/// An id or group as an element-key part: `%` and `/` percent-encoded.
pub fn part(s: &str) -> String {
    s.replace('%', "%25").replace('/', "%2F")
}

/// What a card is for.
#[derive(Clone, Debug, PartialEq)]
pub enum CardKind {
    Local {
        project: ProjectId,
        path: PathBuf,
        display: String,
    },
    /// "Local · all projects": running servers of projects that aren't open.
    Global,
    /// No project open: the sidebar's "Open a project folder…" (FU-11).
    NoProject,
    Cloud {
        org: String,
        name: String,
    },
    /// Cloud before the first org list, or while the credentials are checked.
    CloudLoading,
    /// Cloud with no usable credentials.
    CloudSignedOut,
    Remote {
        group: String,
    },
    /// No remotes registered.
    NoRemotes,
}

/// What a card's body shows besides rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Body {
    Rows,
    Loading,
    Empty,
}

/// One card as built from the state.
pub struct Card<'a> {
    pub id: String,
    pub title: String,
    pub kind: CardKind,
    /// Every target the card holds, in order; `shown` is what the filters leave.
    pub all: Vec<&'a Target>,
    pub shown: Vec<&'a Target>,
    pub body: Body,
    /// The last refresh failed: `(since, code, what Retry refreshes, the command)`.
    pub stale: Option<(f64, String, RefreshKind, String)>,
    pub auth_required: bool,
}

impl Card<'_> {
    pub fn location(&self) -> LocationFilter {
        match self.kind {
            CardKind::Local { .. } | CardKind::Global | CardKind::NoProject => {
                LocationFilter::Local
            }
            CardKind::Cloud { .. } | CardKind::CloudLoading | CardKind::CloudSignedOut => {
                LocationFilter::Cloud
            }
            CardKind::Remote { .. } | CardKind::NoRemotes => LocationFilter::Remote,
        }
    }

    /// The project display, org name or group (what Search matches besides names).
    pub fn place(&self) -> &str {
        match &self.kind {
            CardKind::Local { display, .. } => display,
            CardKind::Cloud { name, .. } => name,
            CardKind::Remote { group } => group,
            _ => "",
        }
    }
}

/// The selection feature that owns `id`'s inspector.
pub fn owner(id: &TargetId) -> &'static str {
    match id {
        TargetId::LocalClickHouse { .. } | TargetId::LocalPostgres { .. } => {
            local_servers::FEATURE_ID
        }
        TargetId::CloudService { .. } => cloud_services::FEATURE_ID,
        TargetId::CloudPostgres { .. } => crate::features::cloud_postgres::FEATURE_ID,
        TargetId::Remote { .. } => remotes::FEATURE_ID,
    }
}

/// Selects `id` as its sidebar row would (activating a local target's project).
pub fn select_target(s: &mut AppState, id: &TargetId) {
    s.shell.selection = Selection::Item {
        feature: owner(id),
        id: id.key(),
    };
    if let Some(path) = s
        .inventory
        .store
        .get(id)
        .and_then(local_servers::rows::project_of)
        .map(Path::to_owned)
        && let Some(p) = s.projects.projects.by_path(&path).map(|p| p.id.clone())
        && s.projects.active().map(|a| &a.id) != Some(&p)
    {
        crate::features::projects::activate(s, &p);
    }
}

/// A double press: a Cloud target's page, else the target revealed in the sidebar.
pub(super) fn open_target(s: &mut AppState, id: &TargetId, tx: &mut Tx) {
    select_target(s, id);
    match id {
        TargetId::CloudService { .. } => {
            cloud_services::page::open(s, id);
        }
        TargetId::CloudPostgres { .. } => {
            crate::features::cloud_postgres::page::open(s, id);
        }
        TargetId::Remote { id: uuid } => {
            s.shell.sidebar.set_open(true);
            tx.scroll_into_view(remotes::sidebar::row_key(*uuid));
        }
        TargetId::LocalClickHouse { .. } | TargetId::LocalPostgres { .. } => {
            s.shell.sidebar.set_open(true);
            tx.scroll_into_view(local_servers::rows::row_key(id));
        }
    }
    s.shell.sync();
    tx.wake_after(Duration::ZERO);
}

fn health_of(s: &AppState, scope: &Scope) -> ScopeHealth {
    s.inventory.store.health(scope)
}

fn stale_of(
    s: &AppState,
    scope: &Scope,
    retry: RefreshKind,
    command: String,
) -> Option<(f64, String, RefreshKind, String)> {
    match health_of(s, scope) {
        ScopeHealth::Stale { since, code } => Some((since, code, retry, command)),
        _ => None,
    }
}

/// A project's targets: ClickHouse first, then Postgres, each `default` first then by name.
/// (WB-015's Postgres rows land in the inventory already; this reads them from there.)
fn local_rows<'a>(s: &'a AppState, project: &Path) -> Vec<&'a Target> {
    let here: Vec<&Target> = s
        .inventory
        .store
        .iter()
        .filter(|t| local_servers::rows::project_of(t) == Some(project))
        .collect();
    let mut out = Vec::new();
    for engine in [Engine::ClickHouse, Engine::Postgres] {
        let mut mine: Vec<&Target> = here.iter().copied().filter(|t| t.kind == engine).collect();
        local_servers::rows::sort(&mut mine);
        out.extend(mine);
    }
    out
}

/// Every card, before filters narrow rows, in sidebar order.
pub fn build(s: &AppState) -> Vec<Card<'_>> {
    let inv = &s.inventory;
    let mut out = Vec::new();
    if s.projects.projects.is_empty() {
        out.push(Card {
            id: "local".to_owned(),
            title: "Local".to_owned(),
            kind: CardKind::NoProject,
            all: Vec::new(),
            shown: Vec::new(),
            body: Body::Empty,
            stale: None,
            auth_required: false,
        });
    }
    for p in s.projects.projects.ordered() {
        let all = local_rows(s, &p.path);
        let lane = Lane {
            kind: RefreshKind::LocalProject(p.path.clone()),
            engine: Some(Engine::ClickHouse),
        };
        let landed = inv.scheduler.completed_once(&lane);
        let ch = local_servers::sections::scope(&p.path);
        let stale = stale_of(
            s,
            &ch,
            RefreshKind::LocalProject(p.path.clone()),
            local_servers::inspector::list_command(&p.path),
        );
        let body = match (all.is_empty(), landed || stale.is_some()) {
            (false, _) => Body::Rows,
            (true, true) => Body::Empty,
            (true, false) => Body::Loading,
        };
        out.push(Card {
            id: format!("local-{}", p.id),
            title: format!("Local · {}", p.display),
            kind: CardKind::Local {
                project: p.id.clone(),
                path: p.path.clone(),
                display: p.display.clone(),
            },
            all,
            shown: Vec::new(),
            body,
            stale,
            auth_required: false,
        });
    }
    if inv.scheduler.is_watched(&local_servers::GLOBAL) {
        let mut all: Vec<&Target> = inv
            .store
            .iter()
            .filter(|t| t.source == Source::LocalGlobal)
            .filter(|t| {
                local_servers::rows::project_of(t)
                    .is_none_or(|p| s.projects.projects.by_path(p).is_none())
            })
            .collect();
        all.sort_by(|a, b| {
            (local_servers::rows::project_of(a), &a.display_name)
                .cmp(&(local_servers::rows::project_of(b), &b.display_name))
        });
        let landed = inv.scheduler.completed_once(&Lane {
            kind: RefreshKind::LocalGlobal,
            engine: None,
        });
        let stale = stale_of(
            s,
            &Scope::LocalGlobal,
            RefreshKind::LocalGlobal,
            "clickhousectl local clickhouse list --global --json".to_owned(),
        );
        let body = match (all.is_empty(), landed || stale.is_some()) {
            (false, _) => Body::Rows,
            (true, true) => Body::Empty,
            (true, false) => Body::Loading,
        };
        out.push(Card {
            id: "local-global".to_owned(),
            title: "Local · all projects".to_owned(),
            kind: CardKind::Global,
            all,
            shown: Vec::new(),
            body,
            stale,
            auth_required: false,
        });
    }
    let auth = &s.cloud_auth;
    // Signed out, or the check couldn't run: the same connect card as the sidebar's section.
    if auth.needs_sign_in() || (auth.failure().is_some() && inv.orgs.is_empty()) {
        out.push(Card {
            id: "cloud".to_owned(),
            title: "Cloud".to_owned(),
            kind: CardKind::CloudSignedOut,
            all: Vec::new(),
            shown: Vec::new(),
            body: Body::Empty,
            stale: None,
            auth_required: false,
        });
    } else {
        let orgs = cloud_services::orgs::sorted(inv);
        // The sidebar's own test, so both show Cloud as checking at once.
        if cloud_services::sidebar::checking_orgs(s) {
            out.push(Card {
                id: "cloud".to_owned(),
                title: "Cloud".to_owned(),
                kind: CardKind::CloudLoading,
                all: Vec::new(),
                shown: Vec::new(),
                body: Body::Loading,
                stale: None,
                auth_required: false,
            });
        }
        // The active organization's card only (FU-21, D-18): switch it in the sidebar.
        for o in orgs
            .into_iter()
            .filter(|o| inv.active_org() == Some(o.id.as_str()))
        {
            let mut all: Vec<&Target> = cloud_services::rows::ordered(inv.store.iter(), &o.id)
                .into_iter()
                .map(|(_, t)| t)
                .collect();
            let pg_scope = Scope::CloudPostgresOrg(o.id.clone());
            let mut pg: Vec<&Target> = inv.store.iter().filter(|t| pg_scope.contains(t)).collect();
            pg.sort_by(|a, b| (&a.display_name, a.id.key()).cmp(&(&b.display_name, b.id.key())));
            all.extend(pg);
            let scope = Scope::CloudOrg(o.id.clone());
            let health = health_of(s, &scope);
            let stale = stale_of(
                s,
                &scope,
                RefreshKind::CloudServices { org: o.id.clone() },
                cloud_services::inspector::list_command(&o.id),
            );
            let landed = inv.scheduler.completed_once(&Lane {
                kind: RefreshKind::CloudServices { org: o.id.clone() },
                engine: None,
            });
            let body = match (all.is_empty(), landed || stale.is_some()) {
                (false, _) => Body::Rows,
                (true, true) => Body::Empty,
                (true, false) => Body::Loading,
            };
            out.push(Card {
                id: format!("cloud-{}", part(&o.id)),
                title: if o.name.is_empty() {
                    "Cloud".to_owned()
                } else {
                    format!("Cloud · {}", o.name)
                },
                kind: CardKind::Cloud {
                    org: o.id.clone(),
                    name: o.name.clone(),
                },
                all,
                shown: Vec::new(),
                body,
                stale,
                auth_required: health == ScopeHealth::AuthRequired,
            });
        }
    }
    let groups = s.remotes.registry.groups();
    if groups.is_empty() {
        out.push(Card {
            id: "remotes".to_owned(),
            title: "Remote".to_owned(),
            kind: CardKind::NoRemotes,
            all: Vec::new(),
            shown: Vec::new(),
            body: Body::Empty,
            stale: None,
            auth_required: false,
        });
    }
    for g in groups {
        let all: Vec<&Target> = s
            .remotes
            .registry
            .in_group(&g)
            .into_iter()
            .filter_map(|r| inv.store.get(&r.target_id()))
            .collect();
        let body = if all.is_empty() {
            Body::Loading
        } else {
            Body::Rows
        };
        out.push(Card {
            id: format!("remote-{}", part(&g)),
            title: format!("Remote · {g}"),
            kind: CardKind::Remote { group: g },
            all,
            shown: Vec::new(),
            body,
            stale: None,
            auth_required: false,
        });
    }
    out
}

/// The header's one action: Start server, Create service or Add remote.
fn header_action(s: &AppState, c: &Card<'_>, vcx: &ViewCtx<'_>) -> Option<El> {
    let k = vcx.th.kit;
    let key = format!("fleet/card/{}/action", c.id);
    let b = |label: &str| {
        Button::new(format!("+ {label}"))
            .variant(ButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
    };
    let built = match &c.kind {
        CardKind::Local { project, .. } => {
            let start = crate::action::find(empty::START_ACTION)?;
            let p = project.clone();
            match (start.enabled)(s) {
                Ok(()) => b("Start server")
                    .on_press_tx(move |s: &mut AppState, tx: &mut Tx| empty::start_in(s, &p, tx))
                    .build(k),
                Err(why) => b("Start server").disabled(true).help(why).build(k),
            }
        }
        CardKind::Cloud { org, .. } => {
            crate::action::find(empty::CREATE_ACTION)?;
            let read_only = s.cloud_auth.write_ability() == WriteAbility::NeedsApiKey;
            let o = org.clone();
            let mut btn = b("Create service");
            if read_only {
                btn = btn.disabled(true).help(cloud_services::sidebar::NEEDS_KEY);
            } else {
                btn = btn.on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                    empty::create_in(s, Some(o.clone()), tx)
                });
            }
            btn.build(k)
        }
        CardKind::Remote { group } => {
            let g = group.clone();
            b("Add remote")
                .on_press(move |s: &mut AppState| remotes::dialog::open_new(s, Some(&g)))
                .build(k)
        }
        _ => return None,
    };
    Some(built.key(key))
}

/// The card's empty state, by kind.
fn empty_body(s: &AppState, c: &Card<'_>, vcx: &mut ViewCtx<'_>) -> El {
    let key = format!("fleet/card/{}/empty", c.id);
    let entries: Vec<Entry> = match &c.kind {
        CardKind::Local {
            project, display, ..
        } => {
            return empty::state(
                vcx,
                &key,
                &format!("No local servers in {display}"),
                vec![empty::start_entry(project)],
            );
        }
        CardKind::Global => {
            return empty::state(
                vcx,
                &key,
                "No running servers in other projects",
                Vec::new(),
            );
        }
        CardKind::Cloud { org, name } => {
            return empty::state(
                vcx,
                &key,
                &format!("No services in {name}"),
                vec![empty::create_entry(s, org)],
            );
        }
        CardKind::NoProject => {
            return empty::state(
                vcx,
                &key,
                "No project open",
                vec![empty::open_project_entry()],
            );
        }
        CardKind::CloudSignedOut => empty::sign_in_entries(),
        CardKind::NoRemotes => vec![empty::register_entry()],
        CardKind::CloudLoading | CardKind::Remote { .. } => Vec::new(),
    };
    let title = match c.kind {
        CardKind::CloudSignedOut => match s.cloud_auth.failure() {
            Some(f) => f.title.clone(),
            None => "Connect ClickHouse Cloud".to_owned(),
        },
        _ => "Self-hosted ClickHouse goes here".to_owned(),
    };
    empty::state(vcx, &key, &title, entries)
}

/// One card, `w` points wide.
pub fn view(s: &AppState, c: &Card<'_>, w: f32, vcx: &mut ViewCtx<'_>) -> El {
    let th = vcx.th;
    let k = th.kit;
    // The title and the one action on a line, the status counts under both at the card's
    // full width (wrapping, never truncated), so neither the title nor the action eats them.
    let mut title_row = row()
        .key("title-row")
        .w_full()
        .h(30.0)
        .gap(8.0)
        .center_y()
        .child(
            text(c.title.clone())
                .key("title")
                .role("heading")
                .font(k.ty.ui_medium)
                .color(k.c.text_strong)
                .truncate()
                .help_when_truncated(c.title.clone())
                .shrink(),
        )
        .child(el().grow(1.0).min_w(0.0));
    if let Some(a) = header_action(s, c, vcx) {
        title_row = title_row.child(a);
    }
    let mut header = col()
        .key(format!("fleet/card/{}/header", c.id))
        .w_full()
        .pl(8.0)
        .child(title_row);
    let parts = counts(s, &c.all);
    if !parts.is_empty() {
        // Lines break only between counts, never leaving a "·" at a line's end (FU-11): the
        // lines are laid out here from an estimate of the small font's width.
        let lines = count_lines(&parts, w - 28.0);
        header = header.child(
            text(lines.join("\n"))
                .label(parts.join(" · "))
                .key("counts")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .w_full()
                .pr(8.0)
                .pb(2.0),
        );
    }
    let mut body = col().w_full().gap(1.0);
    let dim = c.stale.is_some() || c.auth_required;
    match c.body {
        Body::Loading => {
            let line = match c.kind {
                CardKind::CloudLoading => "Checking for organizations…",
                CardKind::Remote { .. } => "Not probed yet",
                CardKind::Cloud { .. } => "Checking for services…",
                _ => "Checking for servers…",
            };
            body = body.child(loading_row(&c.id, line, vcx));
        }
        Body::Empty if c.stale.is_none() => body = body.child(empty_body(s, c, vcx)),
        _ => {}
    }
    let expanded = s.fleet.expanded.contains(&c.id);
    let n = if expanded {
        c.shown.len()
    } else {
        c.shown.len().min(ROWS)
    };
    for t in &c.shown[..n] {
        let dim = dim || super::rows::source_stale(s, t);
        body = body.child(target_row(s, &c.id, t, dim, vcx));
    }
    if c.shown.len() > ROWS {
        let id = c.id.clone();
        let label = if expanded {
            "Show fewer".to_owned()
        } else {
            format!("Show all ({})", c.shown.len())
        };
        body = body.child(
            row().w_full().px(4.0).child(
                Button::new(label)
                    .variant(ButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut AppState| {
                        if !s.fleet.expanded.remove(&id) {
                            s.fleet.expanded.insert(id.clone());
                        }
                    })
                    .build(k)
                    .key(format!("fleet/card/{}/more", c.id)),
            ),
        );
    }
    if c.auth_required {
        body = body.child(
            text("Sign in again to refresh")
                .key(format!("fleet/card/{}/auth", c.id))
                .font(k.ty.small)
                .color(k.c.text_faint)
                .px(8.0)
                .py(4.0),
        );
    }
    if let Some(st) = &c.stale {
        body = body.child(stale_row(s, &c.id, st, vcx));
    }
    col()
        .key(format!("fleet/card/{}", c.id))
        .role("group")
        .label(c.title.clone())
        .w(w)
        .padding(6.0)
        .gap(4.0)
        .radius(k.radius.lg)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(header)
        .child(body)
}

/// The small font's average advance, overestimated so a laid-out line never wraps again.
const SMALL_CHAR_W: f32 = 6.6;

/// `parts` joined with " · " into lines no wider than `avail` (estimated): a line breaks only
/// between counts, so no line ends with a separator.
pub fn count_lines(parts: &[String], avail: f32) -> Vec<String> {
    let width = |t: &str| t.chars().count() as f32 * SMALL_CHAR_W;
    let mut lines: Vec<String> = Vec::new();
    for p in parts {
        match lines.last_mut() {
            Some(l) if width(l) + width(" · ") + width(p) <= avail => {
                l.push_str(" · ");
                l.push_str(p);
            }
            _ => lines.push(p.clone()),
        }
    }
    lines
}
