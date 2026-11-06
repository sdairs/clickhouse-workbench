//! What completion offers at the caret: [`context`] reads the current statement with WB-024's
//! lexer, finds the identifier fragment being typed ([`Fragment`]) and classifies what comes
//! before it. The statement's tables ([`table_refs`]) are read from the whole statement, so a
//! SELECT list typed before its FROM clause still knows them.

use std::ops::Range;

use crate::lex::{Tok, tokens};
use crate::split::split;

/// A table the statement reads, as written: `db.table AS alias`, `table alias`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TableRef {
    pub db: Option<String>,
    pub table: String,
    pub alias: Option<String>,
}

impl TableRef {
    /// `table` with no database or alias.
    pub fn named(table: &str) -> TableRef {
        TableRef {
            table: table.to_owned(),
            ..TableRef::default()
        }
    }

    /// What a qualified column is written with: the alias, else the table.
    pub fn qualifier(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.table)
    }
}

/// What the caret's position asks for (WB-030's context table).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Context {
    /// The statement's first word: statement keywords.
    StatementStart,
    /// After `FROM`, `JOIN`, `INTO`, `TABLE`, … (`db: None`): tables of the tab's database,
    /// databases, table functions. After `<db>.` in that position: that database's tables.
    TableRef { db: Option<String> },
    /// After `<table or alias>.`: that table's columns.
    ColumnOf { table: TableRef },
    /// After `SELECT`, `WHERE`, `BY`, `ON`, `(`, an operator, `,` in those clauses: columns of
    /// the statement's tables, functions, keywords.
    Expression { tables: Vec<TableRef> },
    /// After `FORMAT`: output formats.
    Format,
    /// After `SETTINGS`, a leading `SET`, `,` in a SETTINGS clause: settings.
    Setting,
    /// After `ENGINE =`: engines.
    Engine,
    /// After `::`, `CAST(x AS`, a column name in `CREATE TABLE … (`: data types.
    Type,
    /// Anywhere else: keywords, functions, columns of the statement's tables.
    Other { tables: Vec<TableRef> },
    /// Inside a string, a comment or a double-quoted identifier: nothing.
    None,
}

/// The identifier being typed at the caret.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fragment {
    /// What accepting a completion replaces: the fragment before the caret and the rest of the
    /// word after it (a backtick-quoted name from its opening backtick through its closing one).
    pub range: Range<usize>,
    /// The fragment before the caret, without a leading backtick.
    pub text: String,
    /// The fragment is inside a backtick being typed.
    pub backtick: bool,
}

/// One significant token: kind, text, range.
#[derive(Clone, Copy, Debug)]
struct T<'a> {
    tok: Tok,
    text: &'a str,
}

impl T<'_> {
    fn kw(&self, w: &str) -> bool {
        self.tok == Tok::Keyword && self.text.eq_ignore_ascii_case(w)
    }

    fn punct(&self, p: &str) -> bool {
        matches!(self.tok, Tok::Punct | Tok::Op) && self.text == p
    }

    fn name(&self) -> Option<String> {
        match self.tok {
            Tok::Ident | Tok::Keyword => Some(self.text.to_owned()),
            Tok::QuotedIdent => Some(unquote(self.text)),
            _ => None,
        }
    }
}

/// A quoted identifier's name: quotes off, `\x` and doubled quotes undone.
pub fn unquote(q: &str) -> String {
    let mut chars = q.chars();
    let Some(open) = chars.next() else {
        return String::new();
    };
    let inner: Vec<char> = chars.collect();
    let inner = match inner.last() {
        Some(c) if *c == open => &inner[..inner.len() - 1],
        _ => &inner[..],
    };
    let mut out = String::new();
    let mut i = 0;
    while i < inner.len() {
        let c = inner[i];
        if (c == '\\' || c == open) && i + 1 < inner.len() {
            out.push(inner[i + 1]);
            i += 2;
        } else {
            out.push(c);
            i += 1;
        }
    }
    out
}

/// The byte range of the statement the caret is in, from just after the `;` that ends the
/// previous statement to the `;` that ends this one (or the buffer's end). Separators are the
/// `;` tokens outside every statement `split` finds, so `;` in strings, comments and inline
/// `INSERT … FORMAT` data never cut.
pub fn statement_region(buffer: &str, caret: usize) -> Range<usize> {
    let caret = caret.min(buffer.len());
    let stmts = split(buffer);
    let inside = |p: usize| stmts.iter().any(|s| s.range.start < p && p < s.range.end);
    let mut start = 0;
    let mut end = buffer.len();
    for (tok, r) in tokens(buffer) {
        if tok != Tok::Semicolon || inside(r.start) {
            continue;
        }
        if r.end <= caret {
            start = r.end;
        } else {
            end = r.start;
            break;
        }
    }
    start..end
}

/// The fragment at `caret` in `text`, and whether completion may run there at all (`None`
/// inside a string, a comment or a double-quoted identifier).
pub fn fragment(text: &str, caret: usize) -> Option<Fragment> {
    let caret = caret.min(text.len());
    for (tok, r) in tokens(text) {
        if r.start >= caret {
            break;
        }
        let s = &text[r.clone()];
        let inside = r.start < caret && caret < r.end;
        // An unterminated string or comment runs to the end; a line comment goes on at its end.
        let open_end =
            caret == r.end && (tok == Tok::Error || (tok == Tok::Comment && !s.starts_with("/*")));
        if !(inside || open_end) {
            continue;
        }
        return match tok {
            Tok::QuotedIdent | Tok::Error if s.starts_with('`') => Some(Fragment {
                range: r.start..r.end,
                text: unquote(&text[r.start..caret]),
                backtick: true,
            }),
            Tok::Ident | Tok::Keyword | Tok::Number if inside => {
                let start = r.start;
                Some(Fragment {
                    range: start..r.end,
                    text: text[start..caret].to_owned(),
                    backtick: false,
                })
                .filter(|f| f.text.bytes().next().is_some_and(|b| !b.is_ascii_digit()))
                .or(Some(Fragment {
                    range: caret..caret,
                    ..Fragment::default()
                }))
            }
            Tok::String | Tok::Heredoc | Tok::Comment | Tok::QuotedIdent | Tok::Error => None,
            _ => Some(Fragment {
                range: caret..caret,
                ..Fragment::default()
            }),
        };
    }
    // The word that ends at the caret (and runs on after it).
    let b = text.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut start = caret;
    while start > 0 && word(b[start - 1]) {
        start -= 1;
    }
    let mut end = caret;
    while end < b.len() && word(b[end]) {
        end += 1;
    }
    if b.get(start).is_some_and(u8::is_ascii_digit) {
        start = caret;
        end = caret;
    }
    Some(Fragment {
        range: start..end,
        text: text[start..caret].to_owned(),
        backtick: false,
    })
}

/// What completion offers at `caret` in `statement`, and the fragment it filters by.
pub fn analyze(statement: &str, caret: usize) -> (Context, Fragment) {
    let caret = caret.min(statement.len());
    let Some(frag) = fragment(statement, caret) else {
        return (Context::None, Fragment::default());
    };
    let all: Vec<T<'_>> = significant(statement, statement.len());
    let before: Vec<T<'_>> = significant(statement, frag.range.start);
    let tables = || table_refs_of(&all);
    let ctx = classify(&before, tables);
    (ctx, frag)
}

/// [`analyze`]'s context.
pub fn context(statement: &str, caret: usize) -> Context {
    analyze(statement, caret).0
}

/// The tables `statement` reads in its `FROM`, `JOIN` and `INTO` items.
pub fn table_refs(statement: &str) -> Vec<TableRef> {
    table_refs_of(&significant(statement, statement.len()))
}

fn significant(s: &str, upto: usize) -> Vec<T<'_>> {
    tokens(s)
        .take_while(|(_, r)| r.end <= upto)
        .filter(|(t, _)| !matches!(t, Tok::Space | Tok::Comment))
        .map(|(tok, r)| T { tok, text: &s[r] })
        .collect()
}

const TABLE_WORDS: &[&str] = &[
    "FROM", "JOIN", "INTO", "TABLE", "DESCRIBE", "DESC", "TRUNCATE",
];
const EXPR_WORDS: &[&str] = &[
    "SELECT", "WHERE", "PREWHERE", "BY", "HAVING", "ON", "USING", "DISTINCT", "AND", "OR", "NOT",
    "WHEN", "THEN", "ELSE", "CASE",
];
const CLAUSES: &[&str] = &[
    "SELECT", "FROM", "WHERE", "PREWHERE", "BY", "HAVING", "ON", "USING", "SETTINGS", "JOIN",
    "LIMIT", "FORMAT", "WITH", "VALUES", "SET", "INTO", "WINDOW", "QUALIFY",
];

/// The clause keyword `sig`'s end is in, at its own parenthesis depth, or `"("` inside one.
fn clause<'a>(sig: &[T<'a>]) -> Option<&'a str> {
    let mut depth = 0usize;
    for t in sig.iter().rev() {
        if t.punct(")") {
            depth += 1;
        } else if t.punct("(") {
            if depth == 0 {
                return Some("(");
            }
            depth -= 1;
        } else if depth == 0 && t.tok == Tok::Keyword {
            let up = t.text.to_ascii_uppercase();
            if let Some(c) = CLAUSES.iter().find(|c| **c == up) {
                return Some(*c);
            }
        }
    }
    None
}

/// The index of the unmatched `(` that `sig`'s end is inside.
fn open_paren(sig: &[T<'_>]) -> Option<usize> {
    let mut depth = 0usize;
    for (i, t) in sig.iter().enumerate().rev() {
        if t.punct(")") {
            depth += 1;
        } else if t.punct("(") {
            if depth == 0 {
                return Some(i);
            }
            depth -= 1;
        }
    }
    None
}

fn table_position(sig: &[T<'_>]) -> bool {
    let Some(last) = sig.last() else {
        return false;
    };
    if last.tok == Tok::Keyword {
        let up = last.text.to_ascii_uppercase();
        if TABLE_WORDS.contains(&up.as_str()) {
            return true;
        }
        // `UPDATE t` and `EXISTS t` as statements; `IF NOT EXISTS t` after CREATE.
        if (up == "UPDATE" || up == "EXISTS") && (sig.len() == 1 || sig[0].kw("CREATE")) {
            return true;
        }
    }
    last.punct(",") && clause(&sig[..sig.len() - 1]) == Some("FROM")
}

fn classify<'a>(sig: &[T<'a>], tables: impl Fn() -> Vec<TableRef>) -> Context {
    let n = sig.len();
    let Some(last) = sig.last() else {
        return Context::StatementStart;
    };
    if last.punct(".") && n >= 2 {
        let Some(q) = sig[n - 2].name() else {
            return Context::Other { tables: tables() };
        };
        if n >= 4
            && sig[n - 3].punct(".")
            && let Some(db) = sig[n - 4].name()
        {
            return Context::ColumnOf {
                table: TableRef {
                    db: Some(db),
                    table: q,
                    alias: None,
                },
            };
        }
        if table_position(&sig[..n - 2]) {
            return Context::TableRef { db: Some(q) };
        }
        let refs = tables();
        let table = refs
            .iter()
            .find(|r| r.alias.as_deref() == Some(q.as_str()))
            .or_else(|| refs.iter().find(|r| r.table == q))
            .cloned()
            .unwrap_or_else(|| TableRef::named(&q));
        return Context::ColumnOf { table };
    }
    if last.punct("::") {
        return Context::Type;
    }
    if last.kw("AS")
        && let Some(p) = open_paren(&sig[..n - 1])
        && p > 0
        && sig[p - 1].text.eq_ignore_ascii_case("CAST")
    {
        return Context::Type;
    }
    if last.punct("=") && n >= 2 && sig[n - 2].kw("ENGINE") {
        return Context::Engine;
    }
    if last.kw("FORMAT") {
        return Context::Format;
    }
    if last.kw("SETTINGS") || (last.kw("SET") && n == 1) {
        return Context::Setting;
    }
    if last.punct(",") && matches!(clause(&sig[..n - 1]), Some("SETTINGS" | "SET")) {
        return Context::Setting;
    }
    if column_type_position(sig) {
        return Context::Type;
    }
    if table_position(sig) {
        return Context::TableRef { db: None };
    }
    let expr = (last.tok == Tok::Keyword
        && EXPR_WORDS.iter().any(|w| last.text.eq_ignore_ascii_case(w)))
        || last.punct("(")
        || (last.tok == Tok::Op && !last.punct("::"))
        || (last.punct(",")
            && matches!(
                clause(&sig[..n - 1]),
                Some("SELECT" | "WHERE" | "PREWHERE" | "BY" | "HAVING" | "ON" | "USING" | "(")
            ));
    if expr {
        Context::Expression { tables: tables() }
    } else {
        Context::Other { tables: tables() }
    }
}

/// `CREATE TABLE t (name ` or `…, name `: a column's type comes next.
fn column_type_position(sig: &[T<'_>]) -> bool {
    let n = sig.len();
    if n < 3 || !sig[0].kw("CREATE") || !matches!(sig[n - 1].tok, Tok::Ident | Tok::QuotedIdent) {
        return false;
    }
    let Some(p) = open_paren(&sig[..n - 1]) else {
        return false;
    };
    // The column list is the CREATE TABLE's own parenthesis, right after the table name.
    let head = &sig[..p];
    let is_table = head.iter().any(|t| t.kw("TABLE"))
        && !head.iter().any(|t| t.kw("SELECT"))
        && head
            .last()
            .is_some_and(|t| matches!(t.tok, Tok::Ident | Tok::QuotedIdent))
        && open_paren(head).is_none();
    let prev = &sig[n - 2];
    is_table && (n - 2 == p || (prev.punct(",") && open_paren(&sig[..n - 2]) == Some(p)))
}

fn table_refs_of(sig: &[T<'_>]) -> Vec<TableRef> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < sig.len() {
        let t = sig[i];
        let from = t.kw("FROM");
        let starts = from || t.kw("JOIN") || (t.kw("INTO") && !next_is(sig, i + 1, "OUTFILE"));
        i += 1;
        if !starts {
            continue;
        }
        while let Some(next) = read_item(sig, &mut i, &mut out) {
            if !(from && next) {
                break;
            }
        }
    }
    out
}

fn next_is(sig: &[T<'_>], i: usize, w: &str) -> bool {
    sig.get(i).is_some_and(|t| t.kw(w))
}

/// Skips a balanced `( … )` starting at `*i`.
fn skip_group(sig: &[T<'_>], i: &mut usize) {
    let mut depth = 0usize;
    while *i < sig.len() {
        let t = sig[*i];
        *i += 1;
        if t.punct("(") {
            depth += 1;
        } else if t.punct(")") {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return;
            }
        }
    }
}

/// Reads one FROM/JOIN item at `*i` (a table, a table function or a subquery, with its alias);
/// pushes a table. `Some(true)` when a `,` follows (another FROM item).
fn read_item(sig: &[T<'_>], i: &mut usize, out: &mut Vec<TableRef>) -> Option<bool> {
    let first = sig.get(*i)?;
    let mut table = None;
    if first.punct("(") {
        skip_group(sig, i);
    } else {
        // A table may be named like a keyword (`events`, `tables`): the item's first word is
        // its name whatever it lexes as.
        if !matches!(first.tok, Tok::Ident | Tok::QuotedIdent | Tok::Keyword) {
            return None;
        }
        let mut parts = vec![first.name()?];
        *i += 1;
        while sig.get(*i).is_some_and(|t| t.punct("."))
            && let Some(p) = sig.get(*i + 1).and_then(T::name)
        {
            parts.push(p);
            *i += 2;
        }
        if sig.get(*i).is_some_and(|t| t.punct("(")) {
            skip_group(sig, i);
        } else {
            let t = parts.pop()?;
            table = Some(TableRef {
                db: parts.pop(),
                table: t,
                alias: None,
            });
        }
    }
    let mut alias = None;
    if sig.get(*i).is_some_and(|t| t.kw("AS")) {
        alias = sig.get(*i + 1).and_then(T::name);
        *i += 2;
    } else if let Some(t) = sig.get(*i)
        && matches!(t.tok, Tok::Ident | Tok::QuotedIdent)
    {
        alias = t.name();
        *i += 1;
    }
    if let Some(mut t) = table {
        t.alias = alias;
        out.push(t);
    }
    while sig
        .get(*i)
        .is_some_and(|t| t.kw("FINAL") || t.tok == Tok::Number || t.kw("SAMPLE"))
    {
        *i += 1;
    }
    let comma = sig.get(*i).is_some_and(|t| t.punct(","));
    if comma {
        *i += 1;
    }
    Some(comma)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regions_cut_at_separating_semicolons() {
        let b = "SELECT 1; SELECT ';' FROM t;\nSEL";
        assert_eq!(&b[statement_region(b, 3)], "SELECT 1");
        assert_eq!(&b[statement_region(b, 15)], " SELECT ';' FROM t");
        assert_eq!(&b[statement_region(b, b.len())], "\nSEL");
    }

    #[test]
    fn unquote_backticks() {
        assert_eq!(unquote("`my-table`"), "my-table");
        assert_eq!(unquote("`a\\`b`"), "a`b");
        assert_eq!(unquote("`my-t"), "my-t");
    }
}
