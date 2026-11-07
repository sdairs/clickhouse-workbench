//! The Objects page's derived state: the summary's rows after the category chips and the name
//! search, and the one `DiffState` of the whole comparison (a file per object in summary order,
//! identical ones collapsed, normalized unless "Show raw DDL", expected differences annotated).
//!
//! An "expected only" object reads as the same: its normalized text (equal on both sides) drawn as
//! unchanged lines, with the annotations saying what the servers' texts differ in, so it is never
//! tinted as drift nor counted in the file's +/− (FU-10). "Show raw DDL" shows the servers' own
//! texts as a real diff. Split mode always wraps, inside tokens (at `/` and `(`), so the diff is
//! split only while each side fits its longest line ([`fits_split`]), else unified, scrolling
//! sideways (raw DDL's long Keeper paths usually are).

use std::collections::BTreeMap;

use rune_kit::diff::{
    Annotation, DiffMode, DiffState, FileDiff, LineKind, LineRef, Side as DiffSide,
};

use super::compare::{self, Category};
use super::normalize;
use crate::state::AppState;

/// The summary rows after the chips and the search.
pub fn derive_rows(s: &mut AppState) {
    let q = s.compare.search.text.to_lowercase();
    let rows = match s.compare.comparison() {
        Some(c) => c
            .objects
            .iter()
            .enumerate()
            .filter(|(_, o)| !s.compare.hidden.contains(&o.category))
            .filter(|(_, o)| q.is_empty() || o.name.to_lowercase().contains(&q))
            .map(|(i, _)| i)
            .collect(),
        None => Vec::new(),
    };
    s.compare.rows = rows;
}

/// One file per object in summary order (identical ones collapsed), normalized unless raw, with
/// the expected differences as annotations.
pub fn build_diff(s: &mut AppState) {
    let mut notes = BTreeMap::new();
    let mut ann = Vec::new();
    let mut files = Vec::new();
    let mut same = Vec::new();
    if let Some(r) = &s.compare.run
        && let Some(c) = &r.comparison
    {
        let db = &r.pair.left_db;
        for (i, o) in c.objects.iter().enumerate() {
            let path = format!("{db}.{}", o.name);
            // Raw DDL shows each server's own text.
            let raw = s.compare.raw;
            let text = |side: &compare::SideInventory| {
                side.objects
                    .get(&o.name)
                    .map(|x| normalize::canonical(&x.ddl))
                    .unwrap_or_default()
            };
            let (l, rt) = if raw {
                (text(&c.left), text(&c.right))
            } else {
                (
                    o.left.as_ref().map(|n| n.text.clone()).unwrap_or_default(),
                    o.right.as_ref().map(|n| n.text.clone()).unwrap_or_default(),
                )
            };
            files.push(if o.category == Category::ExpectedOnly && !raw {
                unchanged(path, &l)
            } else {
                FileDiff::from_texts(path, &l, &rt)
            });
            if o.category == Category::Same {
                same.push(i);
            }
            if raw {
                continue;
            }
            for (side, n) in [(DiffSide::Old, &o.left), (DiffSide::New, &o.right)] {
                for (j, (line, e)) in n.iter().flat_map(|n| n.expected.iter()).enumerate() {
                    let id = format!("{i}:{}:{j}", if side == DiffSide::Old { "l" } else { "r" });
                    notes.insert(id.clone(), e.describe());
                    ann.push(Annotation::new(i, LineRef::new(side, *line as u32), id));
                }
            }
        }
    }
    let split = fits_split(&files, s.compare.diff_w);
    let mut d = DiffState::new(files);
    d.set_mode(if split {
        DiffMode::Split
    } else {
        DiffMode::Unified
    });
    d.set_annotations(ann);
    for i in same {
        d.set_collapsed(i, true);
    }
    s.compare.diff = d;
    s.compare.notes = notes;
}

/// A mono column's width as the diff draws it (measured on the snapshots, with a margin), and each
/// side's gutter (bar, line number, padding).
const COL_W: f32 = 7.0;
const SIDE_GUTTER: f32 = 56.0;

/// Whether split mode can draw every line of `files` on one line per side in a pane `width` wide:
/// split always wraps, and wrapping cuts tokens (`LowCardinality(` / `String)`), so a pane too
/// narrow for the longest line reads unified, scrolling sideways (FU-10). An unknown width
/// (before the first layout) stays split.
pub fn fits_split(files: &[FileDiff], width: Option<f32>) -> bool {
    let Some(w) = width else {
        return true;
    };
    let longest = files
        .iter()
        .flat_map(|f| f.hunks.iter().flat_map(|h| &h.lines))
        .map(|l| l.text.chars().count())
        .max()
        .unwrap_or(0);
    longest as f32 * COL_W + SIDE_GUTTER <= w / 2.0
}

/// `text` as one file of unchanged lines on both sides: no tint, no +/− counts.
pub fn unchanged(path: String, text: &str) -> FileDiff {
    let mut f = FileDiff::from_texts(path, "", text);
    for h in &mut f.hunks {
        (h.old_start, h.old_count) = (h.new_start, h.new_count);
        for l in &mut h.lines {
            l.kind = LineKind::Context;
            l.old = l.new;
        }
    }
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_only_while_the_longest_line_fits_a_side() {
        let f = vec![FileDiff::from_texts(
            "a",
            "    `country` String,\n",
            "    `country` LowCardinality(String),\n",
        )];
        assert!(fits_split(&f, None), "before a layout");
        assert!(fits_split(&f, Some(1000.0)));
        assert!(
            !fits_split(&f, Some(500.0)),
            "37 columns don't fit a 250 pt side"
        );
    }

    #[test]
    fn an_unchanged_file_has_no_counts_and_numbers_both_sides() {
        let f = unchanged(
            "raw.geo".into(),
            "CREATE TABLE raw.geo\n(\n    `x` UInt8\n)\n",
        );
        assert_eq!((f.additions(), f.deletions()), (0, 0));
        let lines: Vec<_> = f.hunks.iter().flat_map(|h| &h.lines).collect();
        assert_eq!(lines.len(), 4);
        assert!(lines.iter().all(|l| l.kind == LineKind::Context));
        assert_eq!(lines[3].old, Some(4));
        assert_eq!(lines[3].new, Some(4));
    }
}
