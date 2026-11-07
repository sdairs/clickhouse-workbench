//! `export` (WB-032): the full result of a statement streamed to a file (CSV, TSV, JSON lines,
//! Parquet) by re-running it server-side with that `FORMAT` (`wb_query::export`), never from the
//! capped grid. Entry points: the results bar's "Export ▾" ([`menu::button`]), the row-cap
//! notice's Export, the palette action `export.results`, and [`menu::open`] for other pages
//! (WB-033's Data tab passes its generated SELECT as a [`Source`]).
//!
//! Each export runs as a job with progress and cancel. WB-010's `JobRunner` only runs chctl
//! steps, so export jobs are app-side: they live here and show in the dock's **Exports** tab
//! (status glyph, file, target, bytes written, elapsed, Cancel / Reveal), with WB-010's toasts
//! when they end.
//!
//! Keys: `export/menu-button`, `export/menu`, `export/format/<csv|tsv|jsonl|parquet>`,
//! `export/warning`, `export/warning/ok`, `export/warning/cancel`, `export/jobs`,
//! `export/job/<id>`, `export/job/<id>/cancel`, `export/job/<id>/reveal`, `export/empty`.

pub mod job;
pub mod menu;
pub mod scenes;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc;

use rune::Tx;
use wb_core::TargetId;
use wb_query::export::ExportFormat;

use crate::action::Action;
use crate::feature::{DockSpec, Feature};
use crate::shell::TabId;
use crate::state::AppState;

pub use job::{ExportJob, ExportState};

/// The dock item id.
pub const DOCK_ID: &str = "exports";

pub static FEATURE: Feature = Feature {
    id: "export",
    dock: Some(DockSpec {
        items: job::dock_items,
        view: job::dock_view,
    }),
    overlays: Some(menu::overlay),
    poll: Some(job::poll),
    ..Feature::NONE
};

/// What an export re-runs: the statement as executed, where, and how.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    /// The query tab it came from (for its route), if any.
    pub tab: Option<TabId>,
    pub sql: String,
    pub target: TargetId,
    pub database: Option<String>,
    /// Plain `SET k = v` statements of the tab's session, sent as settings (exports are
    /// sessionless: the tab's session may be busy).
    pub settings: BTreeMap<String, String>,
    /// The file name's stem (the tab title, slugged).
    pub title: String,
}

/// A chosen file waiting for the Query API warning to be confirmed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    pub source: Source,
    pub format: ExportFormat,
    pub path: PathBuf,
}

/// `AppState::export`.
pub struct State {
    /// The open menu: what it exports, and the element it hangs from.
    pub menu: Option<(Source, &'static str)>,
    /// The Query API warning, before the export starts.
    pub warning: Option<Pending>,
    pub jobs: Vec<ExportJob>,
    pub next_id: u64,
    /// The app clock at the last poll (the elapsed column).
    pub now: f64,
    /// The whole second the dock last drew for running exports.
    pub shown_second: Option<u64>,
    pub tx: mpsc::Sender<job::Msg>,
    pub rx: mpsc::Receiver<job::Msg>,
}

impl Default for State {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        State {
            menu: None,
            warning: None,
            jobs: Vec::new(),
            next_id: 1,
            now: 0.0,
            shown_second: None,
            tx,
            rx,
        }
    }
}

impl State {
    pub fn job(&self, id: u64) -> Option<&ExportJob> {
        self.jobs.iter().find(|j| j.id == id)
    }

    pub fn running(&self) -> usize {
        self.jobs
            .iter()
            .filter(|j| j.state == ExportState::Running)
            .count()
    }
}

/// `export.results`: opens the Export menu for the active query tab's result.
pub static EXPORT_RESULTS: Action = Action {
    id: "export.results",
    title: "Export results…",
    section: "Results",
    keywords: &["csv", "tsv", "json", "parquet", "download", "file", "save"],
    enabled: |s| menu::active_source(s).map(|_| ()),
    run: |s, _| {
        if let Ok(src) = menu::active_source(s) {
            menu::open(s, src, menu::BUTTON_KEY);
        }
    },
    ..Action::BASE
};

/// `export.reveal`: shows the newest exported file in Finder (the done toast's button).
pub static REVEAL: Action = Action {
    id: "export.reveal",
    title: "Reveal the last export in Finder",
    section: "Results",
    keywords: &["export", "file", "finder", "show"],
    enabled: |s| {
        job::last_done(s)
            .map(|_| ())
            .ok_or("no export has finished")
    },
    run: |s: &mut AppState, _tx: &mut Tx| {
        if let Some(id) = job::last_done(s) {
            job::reveal(s, id);
        }
    },
    ..Action::BASE
};

/// `SET k = v[, k2 = v2]` statements as settings; anything else (a quoted expression, a `SET
/// ROLE`, `SET DEFAULT ROLE`) is skipped.
pub fn session_settings(recorded: &[String]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for stmt in recorded {
        let t = stmt.trim().trim_end_matches(';').trim();
        let Some(rest) = t
            .get(..4)
            .filter(|h| h.eq_ignore_ascii_case("SET "))
            .map(|_| &t[4..])
        else {
            continue;
        };
        for part in rest.split(',') {
            let Some((k, v)) = part.split_once('=') else {
                continue;
            };
            let k = k.trim();
            let mut v = v.trim();
            if v.len() >= 2 && v.starts_with('\'') && v.ends_with('\'') {
                v = &v[1..v.len() - 1];
            }
            let plain = |s: &str| {
                !s.is_empty()
                    && s.chars()
                        .all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
            };
            if plain(k) && plain(v) {
                out.insert(k.to_owned(), v.to_owned());
            }
        }
    }
    out
}

/// `Query 1` → `query-1`, `orders.sql` → `orders`.
pub fn slug(title: &str) -> String {
    let stem = title.strip_suffix(".sql").unwrap_or(title);
    let s: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let s = s.trim_matches('-').to_owned();
    if s.is_empty() { "export".into() } else { s }
}

#[cfg(test)]
mod unit {
    use super::*;

    #[test]
    fn plain_sets_become_settings() {
        let got = session_settings(&[
            "SET max_threads = 4".into(),
            "set join_algorithm='hash', max_memory_usage = 1000000;".into(),
            "SET ROLE admin".into(),
            "SET x = concat('a', 'b')".into(),
        ]);
        assert_eq!(got.len(), 3);
        assert_eq!(got["max_threads"], "4");
        assert_eq!(got["join_algorithm"], "hash");
        assert_eq!(got["max_memory_usage"], "1000000");
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("Query 1"), "query-1");
        assert_eq!(slug("orders.sql"), "orders");
        assert_eq!(slug("…"), "export");
    }
}
