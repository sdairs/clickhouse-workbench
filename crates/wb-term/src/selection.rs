//! Selection and search in buffer coordinates.
//!
//! A buffer line is `0..rows` for the screen (top to bottom, at the bottom of the scrollback)
//! and negative for history: `-1` is the newest history line. A viewport row `r` shows buffer
//! line `r - display_offset`.

/// How a selection grows from its anchor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SelKind {
    /// Character cells (single click drag).
    #[default]
    Cells,
    /// Whole words, split at `semantic_escape_chars` (double click).
    Words,
    /// Whole lines (triple click).
    Lines,
    /// A rectangle (Option-drag).
    Block,
}

/// A cell in buffer coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BufPoint {
    /// Negative = scrollback.
    pub line: i64,
    pub col: u16,
}

impl BufPoint {
    pub const fn new(line: i64, col: u16) -> BufPoint {
        BufPoint { line, col }
    }

    /// The buffer point under viewport cell (`row`, `col`).
    pub fn from_viewport(row: u16, col: u16, display_offset: usize) -> BufPoint {
        BufPoint {
            line: row as i64 - display_offset as i64,
            col,
        }
    }

    /// The viewport row showing this point, if visible.
    pub fn viewport_row(self, display_offset: usize, rows: u16) -> Option<u16> {
        let r = self.line + display_offset as i64;
        (0..rows as i64).contains(&r).then_some(r as u16)
    }
}

/// What the user dragged: both ends inclusive, in either order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Selection {
    pub kind: SelKind,
    pub anchor: BufPoint,
    pub head: BufPoint,
}

impl Selection {
    pub fn new(kind: SelKind, anchor: BufPoint, head: BufPoint) -> Selection {
        Selection { kind, anchor, head }
    }

    /// `(start, end)` with `start <= end`.
    pub fn ordered(&self) -> (BufPoint, BufPoint) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }
}

/// A resolved selection (words and lines expanded), both ends inclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SelRange {
    pub start: BufPoint,
    pub end: BufPoint,
    pub block: bool,
}

impl SelRange {
    /// The selected columns of `line` as `start..end` (exclusive end), if any, for a grid
    /// `cols` wide: the highlight rects of one row.
    pub fn cols_in_line(&self, line: i64, cols: u16) -> Option<std::ops::Range<u16>> {
        if line < self.start.line || line > self.end.line {
            return None;
        }
        if self.block {
            let (a, b) = (
                self.start.col.min(self.end.col),
                self.start.col.max(self.end.col),
            );
            return Some(a..(b + 1).min(cols));
        }
        let from = if line == self.start.line {
            self.start.col
        } else {
            0
        };
        let to = if line == self.end.line {
            self.end.col + 1
        } else {
            cols
        };
        (from < to.min(cols)).then(|| from..to.min(cols))
    }

    pub fn contains(&self, p: BufPoint, cols: u16) -> bool {
        self.cols_in_line(p.line, cols)
            .is_some_and(|r| r.contains(&p.col))
    }
}

/// A find query (WB-042).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchQuery {
    pub text: String,
    pub case_sensitive: bool,
    /// Treat `text` as a regular expression; otherwise it is literal.
    pub regex: bool,
}

impl SearchQuery {
    /// Why the query can't run (an invalid regular expression); `None` when it can. A literal
    /// query always can.
    pub fn error(&self) -> Option<String> {
        if !self.regex || self.text.is_empty() {
            return None;
        }
        regex_automata::meta::Regex::new(&self.text)
            .err()
            .map(|e| e.to_string())
    }
}

/// One find hit, both ends inclusive. Matches span soft-wrapped lines but never hard breaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Match {
    pub start: BufPoint,
    pub end: BufPoint,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewport_mapping_round_trips() {
        let p = BufPoint::from_viewport(3, 7, 10);
        assert_eq!(p, BufPoint::new(-7, 7));
        assert_eq!(p.viewport_row(10, 24), Some(3));
        assert_eq!(p.viewport_row(0, 24), None);
    }

    #[test]
    fn range_columns() {
        let r = SelRange {
            start: BufPoint::new(0, 5),
            end: BufPoint::new(2, 3),
            block: false,
        };
        assert_eq!(r.cols_in_line(0, 80), Some(5..80));
        assert_eq!(r.cols_in_line(1, 80), Some(0..80));
        assert_eq!(r.cols_in_line(2, 80), Some(0..4));
        assert_eq!(r.cols_in_line(3, 80), None);
        let b = SelRange { block: true, ..r };
        assert_eq!(b.cols_in_line(1, 80), Some(3..6));
        assert!(b.contains(BufPoint::new(1, 4), 80));
        let sel = Selection::new(SelKind::Cells, BufPoint::new(2, 0), BufPoint::new(-1, 4));
        assert_eq!(sel.ordered().0, BufPoint::new(-1, 4));
    }

    #[test]
    fn only_a_bad_regex_is_an_error() {
        let q = |text: &str, regex| SearchQuery {
            text: text.to_owned(),
            case_sensitive: false,
            regex,
        };
        assert!(q("a(b", true).error().is_some());
        assert!(q("a(b", false).error().is_none());
        assert!(q(r"line \d+", true).error().is_none());
        assert!(q("", true).error().is_none());
    }
}
