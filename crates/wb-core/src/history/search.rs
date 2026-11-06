//! Searching loaded history entries (WB-028).

use super::{HistoryEntry, Outcome};
use crate::TargetId;

/// Which outcomes a search keeps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum OutcomeFilter {
    #[default]
    Any,
    /// Ok and capped.
    Ok,
    /// Errors only.
    Errors,
}

/// A search's filters.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Filter {
    pub outcome: OutcomeFilter,
    pub pinned_only: bool,
    /// Only this target's entries (`This target`); `None` is every target.
    pub target: Option<TargetId>,
}

impl Filter {
    fn keeps(&self, e: &HistoryEntry) -> bool {
        let outcome = match self.outcome {
            OutcomeFilter::Any => true,
            OutcomeFilter::Ok => e.outcome.ok(),
            OutcomeFilter::Errors => e.outcome == Outcome::Error,
        };
        outcome
            && (!self.pinned_only || e.pinned)
            && self.target.as_ref().is_none_or(|t| *t == e.target)
    }
}

/// Whether `q` (lower case) matches `hay` (lower case): as a substring, or every word of `q` is
/// the start of some word of `hay`.
fn matches(hay: &str, q: &str) -> bool {
    if hay.contains(q) {
        return true;
    }
    let words: Vec<&str> = hay
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .collect();
    let mut terms = q.split_whitespace().peekable();
    terms.peek().is_some() && terms.all(|t| words.iter().any(|w| w.starts_with(t)))
}

/// The entries matching `q` (case-insensitive substring or word-prefix over the SQL and the
/// target's name) and `f`: pinned first, then newest. An empty `q` matches everything.
pub fn search<'a>(entries: &'a [HistoryEntry], q: &str, f: &Filter) -> Vec<&'a HistoryEntry> {
    let q = q.trim().to_lowercase();
    let mut out: Vec<&HistoryEntry> = entries
        .iter()
        .filter(|e| f.keeps(e))
        .filter(|e| {
            q.is_empty() || {
                let hay = format!("{}\n{}", e.sql.to_lowercase(), e.target_name.to_lowercase());
                matches(&hay, &q)
            }
        })
        .collect();
    out.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then(b.ts.cmp(&a.ts))
            .then(b.id.cmp(&a.id))
    });
    out
}

/// Consecutive entries (in `rows`' order) with the same SQL on the same target collapse into
/// the first, with how many it stands for.
pub fn collapse<'a>(rows: &[&'a HistoryEntry]) -> Vec<(&'a HistoryEntry, usize)> {
    let mut out: Vec<(&HistoryEntry, usize)> = Vec::new();
    for e in rows {
        match out.last_mut() {
            Some((last, n))
                if last.target == e.target
                    && last.sql_sha256 == e.sql_sha256
                    && last.pinned == e.pinned =>
            {
                *n += 1
            }
            _ => out.push((e, 1)),
        }
    }
    out
}

/// The newest `n` distinct statements across targets (the palette's recent queries, WB-009).
pub fn recent(entries: &[HistoryEntry], n: usize) -> Vec<&HistoryEntry> {
    let mut all: Vec<&HistoryEntry> = entries.iter().collect();
    all.sort_by(|a, b| b.ts.cmp(&a.ts).then(b.id.cmp(&a.id)));
    let mut seen = std::collections::HashSet::new();
    all.into_iter()
        .filter(|e| seen.insert(e.sql_sha256.clone()))
        .take(n)
        .collect()
}
