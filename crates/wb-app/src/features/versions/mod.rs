//! `versions` (WB-014): the "Versions" tab for the ClickHouse builds clickhousectl manages in
//! `~/.clickhouse/versions/`: the default (`local which`), what is installed (`local list`) and
//! which running servers use it, the minors available for download (`local list --remote`), and
//! Install, Use and Remove, each a WB-010 job that shows its command.
//!
//! - Opening: the palette action `versions.open` ([`OPEN`]) and [`open_page`] (WB-013's version
//!   field "Change…" link calls it). One tab, re-focused if open.
//! - Reads run on the job runner's driver ([`reads`]) while the tab is open: on open, on window
//!   focus, and after any job that installs, uses or removes a version, wherever it started
//!   (WB-013's Start included). The remote list is cached for ten minutes. No timer polling.
//! - Guards come from chctl: `version_is_default` and `server_running` open the matching step
//!   of the remove dialog ([`remove`]); only its explicit "force" button adds `--force`.
//!
//! Keys: `versions/tab`, `versions/default` (`…/use-stable`), `versions/installed`,
//! `versions/installed/<version>` (`…/use`, `…/reinstall`, `…/remove`, `…/default-badge`,
//! `…/in-use`, `…/spinner`), `versions/use-popover` (`…/global`, `…/confirm`),
//! `versions/available`, `versions/available/<minor>` (`…/install`, `…/use`),
//! `versions/channel/<latest|stable|lts>/install` and `…/use`, `versions/install-exact`
//! (`…/install`, `…/error`), `versions/remote-error` (`…/retry`), `versions/refresh`,
//! `versions/remove-dialog` (`…/confirm`, `…/force`, `…/cancel`, `…/choose-default`,
//! `…/in-use`).

pub mod jobs;
pub mod page;
pub mod reads;
pub mod remove;
pub mod scenes;
mod use_popover;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rune::{Cx, TextEdit, Tx};
use rune_kit::TableState;
use wb_chctl::models::local_versions::{AvailableVersions, InstalledVersions, Which};
use wb_chctl::{ChctlError, Output};
use wb_core::{Engine, InventoryStore, JobId, Location, Status, TargetId, Visibility};

use crate::action::Action;
use crate::feature::{CloseVerdict, Feature, TabSpec, TabTitle, ViewCtx};
use crate::shell::TabId;
use crate::state::AppState;

use reads::{Read, Reads};

pub const KIND: &str = "versions";
/// How long the remote list is good for.
pub const REMOTE_TTL: f64 = 600.0;

pub static FEATURE: Feature = Feature {
    id: "versions",
    tabs: &[TabSpec {
        kind: KIND,
        singleton: true,
        title,
        view: page::view,
        save,
        restore,
        close,
    }],
    overlays: Some(overlays),
    poll: Some(poll),
    ..Feature::NONE
};

/// `versions.open`.
pub static OPEN: Action = Action {
    id: "versions.open",
    title: "Open versions",
    section: "Local",
    keywords: &[
        "clickhouse",
        "install",
        "use",
        "remove",
        "default",
        "upgrade",
    ],
    run: |s, _| {
        open_page(s);
    },
    ..Action::BASE
};

/// Opens the Versions tab, or re-focuses it.
pub fn open_page(s: &mut AppState) -> TabId {
    s.shell.tabs.open(KIND)
}

fn title(s: &AppState, _: TabId) -> TabTitle {
    TabTitle {
        busy: !s.versions.tracked.is_empty(),
        ..TabTitle::new("Versions")
    }
}

fn save(_: &AppState, _: TabId) -> Option<serde_json::Value> {
    Some(serde_json::json!({}))
}

fn restore(_: &mut AppState, _: TabId, _: &serde_json::Value) -> bool {
    true
}

fn close(_: &mut AppState, _: TabId) -> CloseVerdict {
    CloseVerdict::Close
}

/// A read's failure, from the envelope: branch on `code` only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadError {
    pub code: String,
    pub message: String,
}

impl ReadError {
    fn from_chctl(e: &ChctlError) -> Self {
        Self {
            code: wb_core::inventory::error_code(e),
            message: e.to_string(),
        }
    }
}

/// One read's last answer.
#[derive(Clone, Debug)]
pub struct Loaded<T> {
    pub data: Option<T>,
    pub error: Option<ReadError>,
    pub loading: bool,
    /// When it last landed.
    pub at: Option<f64>,
}

impl<T> Default for Loaded<T> {
    fn default() -> Self {
        Self {
            data: None,
            error: None,
            loading: false,
            at: None,
        }
    }
}

impl<T: serde::de::DeserializeOwned> Loaded<T> {
    fn land(&mut self, r: Result<Output, ChctlError>, now: f64) {
        self.loading = false;
        self.at = Some(now);
        match r.and_then(|o| wb_chctl::decode::<T>(&o.stdout)) {
            Ok(v) => {
                self.data = Some(v);
                self.error = None;
            }
            Err(e) => {
                self.data = None;
                self.error = Some(ReadError::from_chctl(&e));
            }
        }
    }
}

/// `which` failed because nothing is the default: "No default version" + "Use stable".
pub fn no_default(e: &ReadError) -> bool {
    matches!(
        e.code.as_str(),
        "version_selection_required" | "version_not_installed"
    )
}

/// The Use popover: which version it sets and where it hangs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsePopover {
    pub version: String,
    /// The key of the button it opened from.
    pub anchor: String,
}

/// `AppState::versions`.
pub struct State {
    pub which: Loaded<Which>,
    pub installed: Loaded<InstalledVersions>,
    pub available: Loaded<AvailableVersions>,
    pub installed_table: TableState,
    pub available_table: TableState,
    /// The "Install exact version…" field and chctl's `invalid_version` for it.
    pub exact: TextEdit,
    pub exact_error: Option<String>,
    pub use_popover: Option<UsePopover>,
    /// "Update ~/.local/bin/clickhouse symlink" (off adds `--no-global`).
    pub use_global: bool,
    pub remove: Option<remove::Dialog>,
    /// This page's running jobs.
    pub tracked: BTreeMap<JobId, jobs::Tracked>,
    /// Finished jobs waiting for the re-read to name what they did in a toast.
    pub pending: Vec<jobs::Pending>,
    pub reads: Reads,
    want: BTreeSet<Read>,
    was_open: bool,
    last_visibility: Option<Visibility>,
    seen_generation: Option<u64>,
    finished: BTreeSet<JobId>,
    seeded: bool,
    shown_second: Option<u64>,
    /// The app clock at the last poll.
    pub now: f64,
}

impl Default for State {
    fn default() -> Self {
        Self {
            which: Loaded::default(),
            installed: Loaded::default(),
            available: Loaded::default(),
            installed_table: TableState::new().key("versions/installed"),
            available_table: TableState::new().key("versions/available"),
            exact: TextEdit::new(""),
            exact_error: None,
            use_popover: None,
            use_global: true,
            remove: None,
            tracked: BTreeMap::new(),
            pending: Vec::new(),
            reads: Reads::default(),
            want: BTreeSet::new(),
            was_open: false,
            last_visibility: None,
            seen_generation: None,
            finished: BTreeSet::new(),
            seeded: false,
            shown_second: None,
            now: 0.0,
        }
    }
}

impl State {
    /// Asks for `r` on the next poll.
    pub fn want(&mut self, r: Read) {
        self.want.insert(r);
        match r {
            Read::Which => self.which.loading = true,
            Read::Installed => self.installed.loading = true,
            Read::Remote => self.available.loading = true,
        }
    }

    /// Installed and the default.
    pub fn want_local(&mut self) {
        self.want(Read::Which);
        self.want(Read::Installed);
    }

    /// Whether the remote list is older than [`REMOTE_TTL`] (or was never read).
    fn remote_stale(&self, now: f64) -> bool {
        self.available.at.is_none_or(|at| now - at >= REMOTE_TTL) && !self.available.loading
    }

    /// Whether `spec` (exact or minor) is installed, by the last Installed read.
    pub fn is_installed(&self, spec: &str) -> bool {
        self.installed.data.as_ref().is_some_and(|l| l.has(spec))
    }
}

/// Whether exact build `exact` is what `spec` names: itself, or a build of minor `spec`.
pub fn matches_spec(exact: &str, spec: &str) -> bool {
    exact == spec || wb_chctl::models::local_versions::belongs_to(exact, spec)
}

/// Where the page's commands run: the active project, else the app home (the same rule as
/// Cloud's `cloud_cwd()`). Versions are global, so any directory works.
pub fn cwd(s: &AppState) -> Option<PathBuf> {
    s.inventory
        .cloud_cwd
        .clone()
        .or_else(|| s.projects.active_path().map(Path::to_path_buf))
}

/// Running local ClickHouse servers whose version is exactly `version` (`26.9.1.585` never
/// matches `26.9.1.5`), from every project the inventory sees (the global list and open
/// projects' lists).
pub fn in_use_by(version: &str, inventory: &InventoryStore) -> Vec<TargetId> {
    let mut out: Vec<TargetId> = inventory
        .iter()
        .filter(|t| t.kind == Engine::ClickHouse && t.status == Status::Running)
        .filter(|t| matches!(t.id, TargetId::LocalClickHouse { .. }))
        .filter(|t| t.version.as_deref() == Some(version))
        .map(|t| t.id.clone())
        .collect();
    out.sort();
    out.dedup();
    out
}

/// "default · ~/acme": a server's name and its project, the home directory shortened.
pub fn server_label(id: &TargetId, inventory: &InventoryStore) -> String {
    let (name, project) = match id {
        TargetId::LocalClickHouse { project, name } => (name.clone(), project.clone()),
        other => return other.key(),
    };
    let name = inventory.get(id).map_or(name, |t| t.display_name.clone());
    let project = match inventory.get(id).map(|t| &t.location) {
        Some(Location::Local { project }) => project.clone(),
        _ => project,
    };
    format!("{name} · {}", tilde(&project.display().to_string()))
}

/// `$HOME/x` → `~/x`.
pub fn tilde(path: &str) -> String {
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() && home != "/" => match path.strip_prefix(&home) {
            Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("~{rest}"),
            _ => path.to_owned(),
        },
        _ => path.to_owned(),
    }
}

/// A binary path as the header shows it: `~/.clickhouse/versions/…`, whoever's home it is in.
pub fn short_binary_path(path: &str) -> String {
    match path.find("/.clickhouse/") {
        Some(i) => format!("~{}", &path[i..]),
        None => tilde(path),
    }
}

/// Whether the Versions tab is open (anywhere in the strip).
pub fn is_open(s: &AppState) -> bool {
    s.shell.tabs.iter().any(|t| t.kind == KIND)
}

fn overlays(s: &AppState, _cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    use_popover::overlay(s, vcx);
    remove::overlay(s, vcx);
}

/// The `FEATURE` poll: [`step`], then a wake for the next paced release.
fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    let mut changed = step(s, now);
    // A running job's elapsed time ticks once a second while the tab is open.
    let second = (is_open(s) && !s.versions.tracked.is_empty()).then(|| now.max(0.0) as u64);
    if second != s.versions.shown_second {
        s.versions.shown_second = second;
        changed |= second.is_some();
    }
    if let Some(sec) = second {
        tx.wake_after(Duration::from_secs_f64((sec as f64 + 1.0 - now).max(0.0)));
    }
    if let Some(at) = s.versions.reads.next_release().filter(|t| t.is_finite()) {
        tx.wake_after(Duration::from_secs_f64((at - now).max(0.0)));
    }
    changed
}

/// Wraps the jobs driver, decides what to read, issues it, lands answers, and follows jobs.
/// True when anything the page shows changed.
pub fn step(s: &mut AppState, now: f64) -> bool {
    s.versions.now = now;
    let mut changed = false;
    for r in s.versions.reads.attach(&mut s.services, now) {
        s.versions.want(r);
    }
    let open = is_open(s);
    if open && !s.versions.was_open {
        s.versions.want_local();
        if s.versions.remote_stale(now) {
            s.versions.want(Read::Remote);
        }
        changed = true;
    }
    s.versions.was_open = open;
    let v = s.inventory.scheduler.visibility();
    let regained = s
        .versions
        .last_visibility
        .is_some_and(|last| last != Visibility::Focused && v == Visibility::Focused);
    s.versions.last_visibility = Some(v);
    if open && regained {
        s.versions.want_local();
        changed = true;
    }
    changed |= jobs::sync(s);
    changed |= submit_wanted(s);
    let landed = s.versions.reads.drain();
    for (r, result) in landed {
        let st = &mut s.versions;
        match r {
            Read::Which => st.which.land(result, now),
            Read::Installed => st.installed.land(result, now),
            Read::Remote => st.available.land(result, now),
        }
        changed = true;
    }
    if s.versions.reads.idle() && s.versions.want.is_empty() && !s.versions.pending.is_empty() {
        jobs::resolve_pending(s);
        changed = true;
    }
    changed
}

/// Issues what is wanted, once there is a driver.
fn submit_wanted(s: &mut AppState) -> bool {
    if s.versions.want.is_empty() || !s.versions.reads.ready() {
        return false;
    }
    let cwd = cwd(s);
    let want = std::mem::take(&mut s.versions.want);
    for r in want {
        s.versions.reads.submit(r, cwd.clone());
    }
    true
}

/// Reads and lands everything wanted now, synchronously on an inline driver: scenes call it so
/// the first frame already shows the page's data.
pub fn settle(s: &mut AppState) {
    for _ in 0..4 {
        step(s, s.versions.now);
        if s.versions.reads.idle() && s.versions.want.is_empty() {
            break;
        }
    }
}

#[cfg(test)]
mod tests;
