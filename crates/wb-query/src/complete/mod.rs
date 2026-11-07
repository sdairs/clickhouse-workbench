//! Completion (WB-030): keywords, functions (with signatures and one-line docs), databases,
//! tables, columns, table functions, formats, engines, settings and data types, from a
//! target's [`Index`]. Pure: the app runs [`complete`] off the UI thread on each keystroke.
//!
//! - [`context`]: what the caret's position asks for, and the fragment being typed.
//! - [`score`]: the match tiers (prefix > camel hump > substring > subsequence).
//! - [`index`]: the immutable snapshot; [`loader`]: reading it from `system.*`.
//!
//! Ranking: tier, then the context's kind order, then aliases below their targets, then
//! shorter, then alphabetical. At most `limit` items.

pub mod builtin_keywords;
pub mod context;
pub mod index;
pub mod loader;
pub mod score;

use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::HashMap;

use crate::catalog::{ColumnInfo, DatabaseInfo, ObjectKind, TableInfo};
use crate::lex::quote_ident;

pub use context::{
    Context, Fragment, TableRef, analyze, context, fragment, statement_region, table_refs,
};
pub use index::{FunctionInfo, Index, Named, Parts, TypeInfo};
pub use loader::IndexLoader;
pub use score::score;

/// Items a list shows at most.
pub const LIMIT: usize = 50;
/// The database tables complete from when the tab has none.
pub const DEFAULT_DB: &str = "default";

/// What an item is; its badge in the popup.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ItemKind {
    Keyword,
    Function,
    Aggregate,
    TableFunction,
    Database,
    Table,
    Column,
    Format,
    Engine,
    Setting,
    Type,
}

impl ItemKind {
    /// The popup's kind badge.
    pub fn badge(self) -> &'static str {
        match self {
            ItemKind::Keyword => "kw",
            ItemKind::Function | ItemKind::TableFunction => "fn",
            ItemKind::Aggregate => "agg",
            ItemKind::Database => "db",
            ItemKind::Table => "tbl",
            ItemKind::Column => "col",
            ItemKind::Format => "fmt",
            ItemKind::Engine => "eng",
            ItemKind::Setting => "set",
            ItemKind::Type => "type",
        }
    }
}

/// One item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    /// What the list shows.
    pub label: String,
    /// What accepting it writes in place of the fragment.
    pub insert: String,
    /// Where the caret goes, in bytes from the start of `insert`.
    pub caret_offset: usize,
    pub kind: ItemKind,
    /// Signature, type or facts: `toStartOfHour(datetime) — Rounds down …`, `DateTime`,
    /// `table · 1.2M rows`.
    pub detail: String,
    /// The match tier ([`score`]).
    pub score: u32,
}

/// Items for `caret` in `statement` (the text of the statement the caret is in, see
/// [`statement_region`]), tables of `default_db` (else `default`) first after `FROM`.
pub fn complete(
    index: &Index,
    statement: &str,
    caret: usize,
    default_db: Option<&str>,
    limit: usize,
) -> Vec<Completion> {
    let (ctx, frag) = analyze(statement, caret);
    complete_in(index, &ctx, &frag, default_db, limit)
}

/// What a candidate is, borrowed from the index until it makes the cut.
enum Src<'a> {
    Keyword(&'a str),
    Function(&'a FunctionInfo),
    Combined(&'a FunctionInfo, &'a str),
    TableFunction(&'a Named),
    Database(&'a DatabaseInfo),
    Table(&'a TableInfo),
    Column(&'a ColumnInfo, Option<&'a str>),
    Format(&'a str),
    Engine(&'a str),
    Setting(&'a Named),
    Type(&'a TypeInfo),
}

struct Cand<'a> {
    tier: u32,
    rank: u8,
    alias: bool,
    label: Cow<'a, str>,
    src: Src<'a>,
}

impl Cand<'_> {
    fn key(&self) -> (Reverse<u32>, u8, bool, usize, &str) {
        (
            Reverse(self.tier),
            self.rank,
            self.alias,
            self.label.len(),
            &self.label,
        )
    }
}

struct Gather<'a, 'q> {
    q: &'q str,
    out: Vec<Cand<'a>>,
}

impl<'a> Gather<'a, '_> {
    fn add(&mut self, rank: u8, alias: bool, label: &'a str, src: Src<'a>) {
        if let Some(tier) = score(self.q, label) {
            self.out.push(Cand {
                tier,
                rank,
                alias,
                label: Cow::Borrowed(label),
                src,
            });
        }
    }
}

/// [`complete`] for an already analysed position.
pub fn complete_in(
    index: &Index,
    ctx: &Context,
    frag: &Fragment,
    default_db: Option<&str>,
    limit: usize,
) -> Vec<Completion> {
    let p = index.parts();
    let cat = index.catalog();
    let default_db = default_db.unwrap_or(DEFAULT_DB);
    let mut g = Gather {
        q: &frag.text,
        out: Vec::new(),
    };
    match ctx {
        Context::None => return Vec::new(),
        Context::StatementStart => {
            for k in builtin_keywords::STATEMENT_STARTS {
                g.add(0, false, k, Src::Keyword(k));
            }
        }
        Context::TableRef { db: None } => {
            tables_of(&mut g, index, default_db, 0);
            for d in cat.databases().unwrap_or_default() {
                g.add(1, false, &d.name, Src::Database(d));
            }
            for f in &p.table_functions {
                g.add(2, false, &f.name, Src::TableFunction(f));
            }
        }
        Context::TableRef { db: Some(db) } => tables_of(&mut g, index, db, 0),
        Context::ColumnOf { table } => {
            let db = table.db.as_deref().unwrap_or(default_db);
            if let Some(cols) = cat.columns(db, &table.table) {
                for c in cols.iter() {
                    g.add(0, false, &c.name, Src::Column(c, None));
                }
            }
        }
        Context::Expression { tables } => {
            columns(&mut g, index, tables, default_db, 0);
            functions(&mut g, p, 1);
            keywords(&mut g, p, 2);
        }
        Context::Other { tables } => {
            keywords(&mut g, p, 0);
            functions(&mut g, p, 1);
            columns(&mut g, index, tables, default_db, 2);
        }
        Context::Format => {
            for f in &p.formats {
                g.add(0, false, f, Src::Format(f));
            }
        }
        Context::Setting => {
            for s in &p.settings {
                g.add(0, false, &s.name, Src::Setting(s));
            }
        }
        Context::Engine => {
            for e in &p.engines {
                g.add(0, false, e, Src::Engine(e));
            }
        }
        Context::Type => {
            for t in &p.types {
                g.add(0, !t.alias_to.is_empty(), &t.name, Src::Type(t));
            }
        }
    }
    let mut out = g.out;
    if out.len() > limit && limit > 0 {
        out.select_nth_unstable_by(limit - 1, |a, b| a.key().cmp(&b.key()));
        out.truncate(limit);
    }
    out.sort_by(|a, b| a.key().cmp(&b.key()));
    out.truncate(limit);
    out.into_iter().map(|c| build(c, frag)).collect()
}

fn keywords<'a>(g: &mut Gather<'a, '_>, p: &'a Parts, rank: u8) {
    for k in &p.keywords {
        g.add(rank, false, k, Src::Keyword(k));
    }
}

fn functions<'a>(g: &mut Gather<'a, '_>, p: &'a Parts, rank: u8) {
    for f in &p.functions {
        g.add(rank, !f.alias_to.is_empty(), &f.name, Src::Function(f));
    }
    combined(g, p, rank);
}

fn tables_of<'a>(g: &mut Gather<'a, '_>, index: &'a Index, db: &str, rank: u8) {
    if let Some(o) = index.catalog().objects(db) {
        for t in &o.tables {
            g.add(rank, false, &t.name, Src::Table(t));
        }
    }
}

/// `<aggregate><Combinator>` when the fragment is a known aggregate followed by letters that
/// start a combinator (`uniqExactI` → `uniqExactIf`).
fn combined<'a>(g: &mut Gather<'a, '_>, p: &'a Parts, rank: u8) {
    let q = g.q;
    for &i in &p.aggregates {
        let f = &p.functions[i];
        let n = f.name.len();
        if q.len() <= n || !q.is_char_boundary(n) || !q[..n].eq_ignore_ascii_case(&f.name) {
            continue;
        }
        let rest = &q[n..];
        for c in &p.combinators {
            if c.len() >= rest.len() && c[..rest.len()].eq_ignore_ascii_case(rest) {
                let label = format!("{}{c}", f.name);
                if p.function(&label).is_some() {
                    continue;
                }
                g.out.push(Cand {
                    tier: score::PREFIX,
                    rank,
                    alias: false,
                    label: Cow::Owned(label),
                    src: Src::Combined(f, c),
                });
            }
        }
    }
}

/// Columns of the statement's tables; a name two tables share is qualified.
fn columns<'a>(
    g: &mut Gather<'a, '_>,
    index: &'a Index,
    tables: &'a [TableRef],
    default_db: &str,
    rank: u8,
) {
    let cat = index.catalog();
    let mut seen: HashMap<&str, usize> = HashMap::new();
    let mut sets = Vec::new();
    for t in tables {
        let db = t.db.as_deref().unwrap_or(default_db);
        if let Some(cols) = cat.columns(db, &t.table) {
            for c in cols.iter() {
                *seen.entry(c.name.as_str()).or_default() += 1;
            }
            sets.push((t, cols));
        }
    }
    for (t, cols) in sets {
        for c in cols.iter() {
            let ambiguous = seen.get(c.name.as_str()).copied().unwrap_or(0) > 1;
            let qual = ambiguous.then(|| t.qualifier());
            g.add(rank, false, &c.name, Src::Column(c, qual));
        }
    }
}

/// Words that start or join clauses: a name spelled like one is quoted.
const RESERVED: &[&str] = &[
    "AND", "AS", "BY", "FORMAT", "FROM", "GROUP", "HAVING", "INTO", "JOIN", "LIMIT", "NOT", "ON",
    "OR", "ORDER", "PREWHERE", "SELECT", "SETTINGS", "UNION", "USING", "VALUES", "WHERE", "WITH",
];

/// `name` as completion writes it: bare when it is a plain word (ClickHouse reads most
/// keywords as names: `FROM events`), backticked with `lex::quote_ident` when it has other
/// characters, starts with a digit, or is a clause word.
pub fn ident(name: &str) -> Cow<'_, str> {
    let plain = name
        .as_bytes()
        .first()
        .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !RESERVED.iter().any(|r| r.eq_ignore_ascii_case(name));
    if plain {
        Cow::Borrowed(name)
    } else {
        let mut q = quote_ident(name).into_owned();
        if !q.starts_with('`') {
            q = format!("`{q}`");
        }
        Cow::Owned(q)
    }
}

/// `1.2M`, `12K`, `532`.
pub fn short_count(n: u64) -> String {
    let f = n as f64;
    if n >= 1_000_000_000 {
        format!("{:.1}B", f / 1e9)
    } else if n >= 1_000_000 {
        format!("{:.1}M", f / 1e6)
    } else {
        // One format below a million (FU-12 11): "2 836", "70 000", digits in groups of three
        // joined by a narrow no-break space.
        let digits = n.to_string();
        let mut out = String::new();
        for (i, c) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i).is_multiple_of(3) {
                out.push('\u{202F}');
            }
            out.push(c);
        }
        out
    }
}

/// A keyword in the case the fragment is typed in: upper when it has no lower-case letter.
fn keyword_case(k: &str, frag: &str) -> String {
    if frag.bytes().any(|b| b.is_ascii_lowercase()) {
        k.to_ascii_lowercase()
    } else {
        k.to_ascii_uppercase()
    }
}

fn call(name: &str, parametric: bool) -> (String, usize) {
    let insert = if parametric {
        format!("{name}()()")
    } else {
        format!("{name}()")
    };
    (insert, name.len() + 1)
}

fn with_doc(sig: String, doc: &str) -> String {
    if doc.is_empty() {
        sig
    } else {
        format!("{sig} — {doc}")
    }
}

fn build(c: Cand<'_>, frag: &Fragment) -> Completion {
    let label = c.label.into_owned();
    let ident = |s: &str| ident(s).into_owned();
    let (insert, caret, kind, detail) = match c.src {
        Src::Keyword(k) => (
            keyword_case(k, &frag.text),
            None,
            ItemKind::Keyword,
            "keyword".to_owned(),
        ),
        Src::Function(f) => {
            let (ins, at) = call(&f.name, f.parametric);
            let detail = if f.alias_to.is_empty() {
                with_doc(f.signature(), &f.doc)
            } else {
                format!("alias of {}", f.alias_to)
            };
            let kind = if f.is_aggregate {
                ItemKind::Aggregate
            } else {
                ItemKind::Function
            };
            (ins, Some(at), kind, detail)
        }
        Src::Combined(f, comb) => {
            let (ins, at) = call(&label, f.parametric);
            (
                ins,
                Some(at),
                ItemKind::Aggregate,
                format!("{} with the -{comb} combinator", f.name),
            )
        }
        Src::TableFunction(f) => {
            let (ins, at) = call(&f.name, false);
            (
                ins,
                Some(at),
                ItemKind::TableFunction,
                with_doc(format!("{}(…)", f.name), &f.doc),
            )
        }
        Src::Database(d) => (
            format!("{}.", ident(&d.name)),
            None,
            ItemKind::Database,
            if d.tables > 0 {
                format!("database · {} tables", d.tables)
            } else {
                "database".to_owned()
            },
        ),
        Src::Table(t) => {
            let what = match t.kind {
                ObjectKind::Table => "table",
                ObjectKind::View => "view",
                ObjectKind::MaterializedView => "materialized view",
                ObjectKind::Dictionary => "dictionary",
            };
            let detail = match t.total_rows {
                Some(n) => format!("{what} · {} rows", short_count(n)),
                None => what.to_owned(),
            };
            (ident(&t.name), None, ItemKind::Table, detail)
        }
        Src::Column(col, qual) => {
            let insert = match qual {
                Some(q) => format!("{}.{}", ident(q), ident(&col.name)),
                None => ident(&col.name),
            };
            let detail = match qual {
                Some(q) => format!("{} · {q}", col.type_text),
                None => col.type_text.clone(),
            };
            (insert, None, ItemKind::Column, detail)
        }
        Src::Format(f) => (f.to_owned(), None, ItemKind::Format, "output format".into()),
        Src::Engine(e) => (e.to_owned(), None, ItemKind::Engine, "table engine".into()),
        Src::Setting(s) => (
            format!("{} = ", s.name),
            None,
            ItemKind::Setting,
            if s.doc.is_empty() {
                "setting".to_owned()
            } else {
                s.doc.clone()
            },
        ),
        Src::Type(t) => (
            t.name.clone(),
            None,
            ItemKind::Type,
            if t.alias_to.is_empty() {
                "data type".to_owned()
            } else {
                format!("alias of {}", t.alias_to)
            },
        ),
    };
    Completion {
        caret_offset: caret.unwrap_or(insert.len()),
        label,
        insert,
        kind,
        detail,
        score: c.tier,
    }
}

/// Accepting `c` with the caret at `caret` in `text`: the new text and caret. It replaces the
/// fragment before the caret and the rest of the word after it.
pub fn apply(text: &str, caret: usize, c: &Completion) -> (String, usize) {
    let r = accept_range(text, caret);
    let mut out = String::with_capacity(text.len() + c.insert.len());
    out.push_str(&text[..r.start]);
    out.push_str(&c.insert);
    out.push_str(&text[r.end..]);
    (out, r.start + c.caret_offset)
}

/// The byte range accepting an item at `caret` replaces.
pub fn accept_range(text: &str, caret: usize) -> std::ops::Range<usize> {
    let caret = caret.min(text.len());
    fragment(text, caret).map_or(caret..caret, |f| f.range)
}

#[cfg(test)]
mod count_tests {
    #[test]
    fn counts_share_one_format_below_a_million() {
        assert_eq!(super::short_count(2836), "2\u{202F}836");
        assert_eq!(super::short_count(70_000), "70\u{202F}000");
        assert_eq!(super::short_count(999), "999");
        assert_eq!(super::short_count(3_400_000), "3.4M");
    }
}
