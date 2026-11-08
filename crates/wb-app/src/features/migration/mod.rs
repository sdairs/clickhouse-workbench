//! `migration` (WB-040, D-14): "Generate migration" on the Compare tab turns WB-039's
//! [`Comparison`] into an ordered, commented `.sql` script ([`generate::generate`]) that would
//! make the LEFT target's database match the RIGHT one, previews it ([`preview`]), saves it where
//! the person chooses and opens it in a query tab bound to the LEFT target, cursor at line 1.
//!
//! **Nothing runs**: no statement is sent to either target and no chctl command is run by this
//! feature. A prod LEFT opens its tab read-only (WB-049's per-tab lock, which every new tab on a
//! prod target starts in); the person unlocks it to run anything. Cancel in the Save dialog
//! writes nothing and opens nothing; Copy puts the script on the clipboard and opens nothing.
//!
//! Keys: `migration/preview` (`…/counts`, `…/count/<section>`, `…/text`, `…/nothing`),
//! `migration/save`, `migration/copy`, `migration/cancel`; the button is WB-039's
//! `compare/generate`.

pub mod ddl;
#[cfg(test)]
mod fu19_tests;
pub mod generate;
pub mod preview;
mod safe_types;
pub mod scenes;
#[cfg(test)]
mod tests;
pub mod types;

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use rune::{FileDialogOptions, FileDialogResult, Tx};
use wb_core::TargetId;

use crate::action::Action;
use crate::feature::Feature;
use crate::features::compare::compare::Comparison;
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::features::query::state::{FileRef, text_hash};
use crate::shell::TabId;
use crate::state::AppState;
use types::{Migration, MigrationOptions};

pub static FEATURE: Feature = Feature {
    id: "migration",
    overlays: Some(preview::overlay),
    ..Feature::NONE
};

pub static GENERATE: Action = Action {
    id: "compare.generate-migration",
    title: "Generate migration script",
    section: "Compare",
    keywords: &["migration", "ddl", "alter", "script", "drift", "sql"],
    // With nothing to migrate it opens "Left already matches right" (FU-19), like the button.
    enabled: |s| match s.compare.comparison() {
        Some(_) => Ok(()),
        None => Err("Compare two targets first"),
    },
    run: |s, _| open_preview(s),
    ..Action::BASE
};

/// The open preview.
#[derive(Clone, Debug)]
pub struct Preview {
    pub migration: Migration,
    /// `migration.to_sql()`.
    pub sql: String,
    /// The LEFT target: the tab opens on it, the script runs there.
    pub left: TargetId,
    pub left_name: String,
    pub right_name: String,
    pub left_db: String,
    pub right_db: String,
    /// `migrate-<left>-to-match-<right>-<YYYYMMDD-HHMM>.sql`.
    pub file_name: String,
}

/// `AppState::migration`.
#[derive(Default)]
pub struct State {
    pub preview: Option<Preview>,
}

/// How the LEFT and RIGHT targets read in the header: `local default`, `prod-eu`.
fn label(s: &AppState, t: &TargetId) -> String {
    let name = crate::features::compare::target_name(s, t);
    match t {
        TargetId::LocalClickHouse { .. } => format!("local {name}"),
        _ => name,
    }
}

/// The options for `c`: labels from the inventory, no cluster (no target kind carries one yet).
pub fn options(s: &AppState, c: &Comparison) -> MigrationOptions {
    MigrationOptions {
        left_label: label(s, &c.pair.left),
        right_label: label(s, &c.pair.right),
        ..MigrationOptions::default()
    }
}

/// The Generate button's tooltip.
pub fn generate_help(s: &AppState) -> String {
    match &s.compare.run {
        Some(r) => format!(
            "Script to make {} match {} (never run by itself)",
            crate::features::compare::target_name(s, &r.pair.left),
            crate::features::compare::target_name(s, &r.pair.right)
        ),
        None => "Compare two targets first".to_owned(),
    }
}

/// A file-name part: lower case, runs of anything but letters and digits as one `-`.
fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_owned()
}

/// `migrate-<left>-to-match-<right>-<YYYYMMDD-HHMM>.sql` (UTC).
pub fn file_name(left: &str, right: &str, now: SystemTime) -> String {
    let iso = wb_core::command_log::utc_iso(now);
    let digits: String = iso.chars().filter(char::is_ascii_digit).collect();
    let stamp = format!(
        "{}-{}",
        digits.get(..8).unwrap_or(""),
        digits.get(8..12).unwrap_or("")
    );
    format!(
        "migrate-{}-to-match-{}-{stamp}.sql",
        slug(left),
        slug(right)
    )
}

/// The preview for the shown comparison, at `now`.
pub fn preview_for(s: &AppState, now: SystemTime) -> Option<Preview> {
    let c = s.compare.comparison()?;
    let migration = generate::generate(c, &options(s, c), now);
    let left_name = crate::features::compare::target_name(s, &c.pair.left);
    let right_name = crate::features::compare::target_name(s, &c.pair.right);
    Some(Preview {
        sql: migration.to_sql(),
        migration,
        left: c.pair.left.clone(),
        file_name: file_name(&left_name, &right_name, now),
        left_name,
        right_name,
        left_db: c.pair.left_db.clone(),
        right_db: c.pair.right_db.clone(),
    })
}

/// "Generate migration" (WB-039's `on_generate`): opens the preview.
pub fn open_preview(s: &mut AppState) {
    match preview_for(s, SystemTime::now()) {
        Some(p) => s.migration.preview = Some(p),
        None => s.toasts.push(ToastSpec {
            key: "migration-none".into(),
            title: "Nothing to generate yet".into(),
            body: Some(
                "Compare two targets first; the script is built from the comparison.".into(),
            ),
            kind: ToastKind::Info,
            action: None,
        }),
    }
}

pub fn cancel(s: &mut AppState) {
    s.migration.preview = None;
}

/// Copy: the script on the clipboard; nothing opens.
pub fn copy(s: &mut AppState, tx: &mut Tx) {
    let Some(p) = &s.migration.preview else {
        return;
    };
    tx.copy(p.sql.clone());
    s.toasts.push(ToastSpec {
        key: "migration-copied".into(),
        title: "Copied the migration script".into(),
        body: Some("Nothing was run.".into()),
        kind: ToastKind::Success,
        action: None,
    });
}

/// Save…: the Save dialog in the active project (home if none), then the file and its tab.
pub fn save(s: &mut AppState, tx: &mut Tx) {
    let Some(p) = &s.migration.preview else {
        return;
    };
    let directory = s
        .projects
        .active_path()
        .map(Path::to_path_buf)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from));
    let options = FileDialogOptions {
        title: "Save migration script".into(),
        directory,
        file_name: Some(p.file_name.clone()),
        ..Default::default()
    }
    .filter("SQL", &["sql"]);
    tx.save_file(
        options,
        |s: &mut AppState, result: FileDialogResult, _tx| match result {
            Ok(Some(path)) => saved(s, &with_sql_extension(path)),
            // Cancelled: nothing written, nothing opened; the preview stays.
            Ok(None) => {}
            Err(e) => failed(s, &e.to_string()),
        },
    );
}

fn with_sql_extension(p: PathBuf) -> PathBuf {
    if p.extension().is_some() {
        p
    } else {
        p.with_extension("sql")
    }
}

fn failed(s: &mut AppState, why: &str) {
    s.toasts.push(ToastSpec {
        key: "migration-save".into(),
        title: "Couldn't save the migration script".into(),
        body: Some(why.to_owned()),
        kind: ToastKind::Failure,
        action: None,
    });
}

/// Writes the previewed script to `path`, then opens it.
fn saved(s: &mut AppState, path: &Path) {
    let Some(p) = s.migration.preview.clone() else {
        return;
    };
    match crate::features::query::files::write(path, &p.sql) {
        Ok(mtime) => {
            open_saved(s, &p, path, mtime);
        }
        Err(e) => failed(s, &e.to_string()),
    }
}

/// The saved script in a new query tab on the LEFT target, its file `path`, cursor at line 1,
/// nothing run. WB-025's entry point (the one WB-044's `OpenQueryTab` uses) takes no path, so
/// the file is set on the tab after.
pub fn open_saved(s: &mut AppState, p: &Preview, path: &Path, mtime: SystemTime) -> TabId {
    let id = crate::features::bridge::drain::open_query_tab(s, &p.left, &p.sql);
    let t = s.query.tab_mut(id);
    t.database = Some(p.left_db.clone());
    t.file = Some(FileRef {
        path: path.to_path_buf(),
        mtime,
    });
    t.saved_text_hash = text_hash(&p.sql);
    t.edit.set_caret(0);
    t.edit.focused = true;
    s.migration.preview = None;
    s.shell.generation += 1;
    s.toasts.push(ToastSpec {
        key: "migration-saved".into(),
        title: format!("Saved {}", p.file_name_of(path)),
        body: Some(format!(
            "Opened on {}. Nothing was run: review it, then run it yourself.",
            p.left_name
        )),
        kind: ToastKind::Success,
        action: None,
    });
    id
}

impl Preview {
    fn file_name_of(&self, path: &Path) -> String {
        path.file_name().map_or_else(
            || self.file_name.clone(),
            |n| n.to_string_lossy().into_owned(),
        )
    }
}
