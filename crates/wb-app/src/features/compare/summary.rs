//! The Objects page's derived state: the summary's rows after the category chips and the name
//! search, and the one `DiffState` of the whole comparison (a file per object in summary order,
//! identical ones collapsed, normalized unless "Show raw DDL", expected differences annotated).

use std::collections::BTreeMap;

use rune_kit::diff::{Annotation, DiffMode, DiffState, FileDiff, LineRef, Side as DiffSide};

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
            // Raw DDL, and objects whose only differences are expected ones (their normalized
            // texts are equal), show the server's text, so the hidden difference is visible.
            let canonical = s.compare.raw || o.category == Category::ExpectedOnly;
            let text = |side: &compare::SideInventory| {
                side.objects
                    .get(&o.name)
                    .map(|x| normalize::canonical(&x.ddl))
                    .unwrap_or_default()
            };
            let (l, rt) = if canonical {
                (text(&c.left), text(&c.right))
            } else {
                (
                    o.left.as_ref().map(|n| n.text.clone()).unwrap_or_default(),
                    o.right.as_ref().map(|n| n.text.clone()).unwrap_or_default(),
                )
            };
            files.push(FileDiff::from_texts(path, &l, &rt));
            if o.category == Category::Same {
                same.push(i);
            }
            if s.compare.raw {
                continue;
            }
            for (side, n, shown) in [(DiffSide::Old, &o.left, &l), (DiffSide::New, &o.right, &rt)] {
                for (j, (line, e)) in n.iter().flat_map(|n| n.expected.iter()).enumerate() {
                    let line = if canonical {
                        normalize::line_for(shown, e)
                    } else {
                        *line
                    };
                    let id = format!("{i}:{}:{j}", if side == DiffSide::Old { "l" } else { "r" });
                    notes.insert(id.clone(), e.describe());
                    ann.push(Annotation::new(i, LineRef::new(side, line as u32), id));
                }
            }
        }
    }
    let mut d = DiffState::new(files);
    d.set_mode(DiffMode::Split);
    d.set_annotations(ann);
    for i in same {
        d.set_collapsed(i, true);
    }
    s.compare.diff = d;
    s.compare.notes = notes;
}
