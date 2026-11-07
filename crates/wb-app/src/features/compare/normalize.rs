//! DDL normalization for Compare (WB-039 "Normalization"), pure. Both sides' DDL go through
//! [`normalize`] before diffing; every rewrite is token-aware (`wb_query::lex::tokens`), so string
//! literals and quoted identifiers are never touched except where a rule names them.
//!
//! 1. The server's `formatQueryOrNull` text is the input (the fallbacks live in `load`).
//! 2. Noise ([`canonical`]): `UUID '<uuid>'` clauses go, `.inner_id.<uuid>` becomes
//!    `.inner_id.<mv>` (the object's own name when it is the MV, else `{uuid}`), and UUIDs inside
//!    Keeper path literals (`'/…'`) become `{uuid}`.
//! 3. Engine family: `Replicated<X>MergeTree('<path>', '<replica>'[, args])` and
//!    `Shared<X>MergeTree(['<path>', '<replica>'][, args])` become `<X>MergeTree[(args)]`.
//! 4. Settings: a table's `SETTINGS k = v` whose `v` equals the side's
//!    `system.merge_tree_settings` value is dropped (the clause too when nothing is left).
//! 5. Database mapping: the right side's `<right_db>.` qualifier becomes `<left_db>.`, and so do
//!    `dictGet*('<db>.<dict>', …)` and `SOURCE(CLICKHOUSE(… DB '<db>'))` literals.
//! 6. `DEFINER = <user>` becomes `DEFINER = <definer>`; `SQL SECURITY` is kept.
//! 7. A trailing newline.
//!
//! Every rewrite that hides a real difference is an [`Expected`] at the line it sits on. The rules
//! live here so WB-040 can ask "is this difference expected?" the same way ([`is_expected`]).

use std::collections::BTreeMap;
use std::ops::Range;

use wb_query::lex::{Tok, tokens};

/// A difference that is not drift.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Expected {
    /// An engine family rewrite. In one side's [`Normalized`], `left` is the engine as written
    /// and `right` the family put in its place; in an `ObjectComparison`, the left and right
    /// side's engines as written.
    EngineFamily { left: String, right: String },
    /// A dropped `k = v` that is the side's MergeTree default.
    DefaultSetting(String),
    /// The right database name was mapped onto the left's.
    DatabaseRenamed,
    /// The databases' engines differ (Replicated vs Atomic): shown once, in the header.
    DatabaseEngine,
    /// The definer user, hidden.
    Definer(String),
}

impl Expected {
    /// The annotation's text.
    pub fn describe(&self) -> String {
        match self {
            Expected::EngineFamily { left, right } => {
                format!("Expected: engine {left} compares as {right}")
            }
            Expected::DefaultSetting(kv) => format!("Expected: {kv} is this server's default"),
            Expected::DatabaseRenamed => "Expected: the database name is mapped".to_owned(),
            Expected::DatabaseEngine => "Expected: database engines differ".to_owned(),
            Expected::Definer(u) => format!("Expected: definer {u}"),
        }
    }
}

/// One side's DDL after normalization, and the expected differences it hid (1-based lines).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Normalized {
    pub text: String,
    pub expected: Vec<(usize, Expected)>,
}

/// What normalization needs to know about a side.
pub trait SideFacts {
    fn merge_tree_default(&self, name: &str) -> Option<&str>;
}

impl SideFacts for BTreeMap<String, String> {
    fn merge_tree_default(&self, name: &str) -> Option<&str> {
        self.get(name).map(String::as_str)
    }
}

/// Whether every difference between `left` and `right` is an expected one: their normalized
/// texts are equal.
#[allow(dead_code, reason = "WB-040 asks it of its own diffs")]
pub fn is_expected(left: &Normalized, right: &Normalized) -> bool {
    left.text == right.text
}

type Toks = Vec<(Tok, Range<usize>)>;

fn toks(s: &str) -> Toks {
    tokens(s).collect()
}

fn is_word(t: Tok) -> bool {
    matches!(t, Tok::Keyword | Tok::Ident)
}

/// The next token after `i` that isn't a space or a comment.
fn next_solid(t: &Toks, i: usize) -> Option<usize> {
    (i + 1..t.len()).find(|&j| !matches!(t[j].0, Tok::Space | Tok::Comment))
}

fn prev_solid(t: &Toks, i: usize) -> Option<usize> {
    (0..i)
        .rev()
        .find(|&j| !matches!(t[j].0, Tok::Space | Tok::Comment))
}

fn text<'a>(s: &'a str, t: &Toks, i: usize) -> &'a str {
    &s[t[i].1.clone()]
}

fn word_is(s: &str, t: &Toks, i: usize, w: &str) -> bool {
    is_word(t[i].0) && text(s, t, i).eq_ignore_ascii_case(w)
}

/// A string literal's content (`'a\'b'` → `a'b`).
pub fn unquote(lit: &str) -> String {
    let inner = lit
        .strip_prefix('\'')
        .and_then(|l| l.strip_suffix('\''))
        .unwrap_or(lit);
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if let Some(n) = chars.next() {
                    out.push(match n {
                        'n' => '\n',
                        't' => '\t',
                        '0' => '\0',
                        o => o,
                    });
                }
            }
            '\'' if chars.peek() == Some(&'\'') => {
                chars.next();
                out.push('\'');
            }
            c => out.push(c),
        }
    }
    out
}

/// A quoted identifier's name (`` `a``b` `` → ``a`b``), or the word itself.
fn ident_name(raw: &str) -> String {
    match raw.chars().next() {
        Some(q @ ('`' | '"')) => {
            let inner = &raw[1..raw.len().saturating_sub(1).max(1)];
            inner
                .replace(&format!("{q}{q}"), &q.to_string())
                .replace(&format!("\\{q}"), &q.to_string())
        }
        _ => raw.to_owned(),
    }
}

/// Applies non-overlapping `(range, replacement)` edits.
fn apply(s: &str, mut edits: Vec<(Range<usize>, String)>) -> String {
    edits.sort_by_key(|(r, _)| r.start);
    let mut out = String::with_capacity(s.len());
    let mut at = 0;
    for (r, rep) in edits {
        if r.start < at {
            continue;
        }
        out.push_str(&s[at..r.start]);
        out.push_str(&rep);
        at = r.end;
    }
    out.push_str(&s[at..]);
    out
}

fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// Every UUID in `s` replaced by `{uuid}`.
fn mask_uuids(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s.is_char_boundary(i) && i + 36 <= s.len() && s.is_char_boundary(i + 36) {
            let w = &s[i..i + 36];
            if is_uuid(w) {
                out.push_str("{uuid}");
                i += 36;
                continue;
            }
        }
        let c = s[i..].chars().next().unwrap_or(' ');
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// The object name in `CREATE … <db>.<name>` (the last part of the first qualified name).
fn object_name(s: &str, t: &Toks) -> Option<String> {
    let mut i = 0;
    let mut seen_kind = false;
    while i < t.len() {
        let (k, _) = t[i];
        if is_word(k) {
            let w = text(s, t, i).to_ascii_uppercase();
            if matches!(w.as_str(), "TABLE" | "VIEW" | "DICTIONARY") {
                seen_kind = true;
            } else if seen_kind && !matches!(w.as_str(), "IF" | "NOT" | "EXISTS") {
                break;
            }
        } else if seen_kind && k == Tok::QuotedIdent {
            break;
        }
        i += 1;
    }
    let mut name = None;
    while i < t.len() && (is_word(t[i].0) || t[i].0 == Tok::QuotedIdent || text(s, t, i) == ".") {
        if text(s, t, i) != "." {
            name = Some(ident_name(text(s, t, i)));
        }
        i += 1;
    }
    name
}

/// Step 2 alone: what the server's text looks like without UUID noise, with a trailing newline.
pub fn canonical(ddl: &str) -> String {
    let t = toks(ddl);
    // The MV whose inner table it is is only known when the MV itself is the object.
    let mv = ddl
        .trim_start()
        .get(..24)
        .is_some_and(|h| h.eq_ignore_ascii_case("CREATE MATERIALIZED VIEW"));
    let me = object_name(ddl, &t).filter(|_| mv);
    let mut edits = Vec::new();
    for i in 0..t.len() {
        let (k, r) = (t[i].0, t[i].1.clone());
        if word_is(ddl, &t, i, "UUID")
            && let Some(j) = next_solid(&t, i)
            && t[j].0 == Tok::String
        {
            // ` UUID '…'`: the clause and the space before it.
            let start = if i > 0 && t[i - 1].0 == Tok::Space {
                t[i - 1].1.start
            } else {
                r.start
            };
            edits.push((start..t[j].1.end, String::new()));
        } else if k == Tok::QuotedIdent {
            let raw = &ddl[r.clone()];
            if let Some(pos) = raw.find(".inner_id.") {
                let tail = &raw[pos + 10..raw.len() - 1];
                if is_uuid(tail) {
                    let q = &raw[..1];
                    let to = me.clone().unwrap_or_else(|| "{uuid}".to_owned());
                    edits.push((r, format!("{q}{}.inner_id.{to}{q}", &raw[1..pos])));
                }
            }
        } else if k == Tok::String && ddl[r.clone()].starts_with("'/") {
            let masked = mask_uuids(&ddl[r.clone()]);
            if masked != ddl[r.clone()] {
                edits.push((r, masked));
            }
        }
    }
    with_newline(apply(ddl, edits))
}

fn with_newline(mut s: String) -> String {
    while s.ends_with([' ', '\t']) {
        s.pop();
    }
    if !s.ends_with('\n') {
        s.push('\n');
    }
    s
}

/// The index of `t`'s matching `)` for the `(` at `open`.
fn close_of(s: &str, t: &Toks, open: usize) -> Option<usize> {
    let mut depth = 0i32;
    for (j, _) in t.iter().enumerate().skip(open) {
        match text(s, t, j) {
            "(" if t[j].0 == Tok::Punct => depth += 1,
            ")" if t[j].0 == Tok::Punct => {
                depth -= 1;
                if depth == 0 {
                    return Some(j);
                }
            }
            _ => {}
        }
    }
    None
}

/// The argument token ranges between `open` and `close`, split at depth-0 commas.
fn args(s: &str, t: &Toks, open: usize, close: usize) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut depth = 0;
    let mut start: Option<usize> = None;
    let mut end = 0;
    for j in open + 1..close {
        let x = text(s, t, j);
        let punct = t[j].0 == Tok::Punct;
        if punct && x == "," && depth == 0 {
            if let Some(st) = start.take() {
                out.push(st..end);
            }
            continue;
        }
        if punct && (x == "(" || x == "[") {
            depth += 1;
        } else if punct && (x == ")" || x == "]") {
            depth -= 1;
        }
        if !matches!(t[j].0, Tok::Space | Tok::Comment) {
            start.get_or_insert(t[j].1.start);
            end = t[j].1.end;
        }
    }
    if let Some(st) = start {
        out.push(st..end);
    }
    out
}

fn family(engine: &str) -> Option<String> {
    for prefix in ["Replicated", "Shared"] {
        if let Some(rest) = engine.strip_prefix(prefix)
            && rest.ends_with("MergeTree")
        {
            return Some(rest.to_owned());
        }
    }
    None
}

/// Step 3.
fn engine_family(s: &str, out: &mut Vec<Expected>) -> String {
    let t = toks(s);
    let mut edits = Vec::new();
    for i in 0..t.len() {
        if !word_is(s, &t, i, "ENGINE") {
            continue;
        }
        let Some(eq) = next_solid(&t, i).filter(|&j| text(s, &t, j) == "=") else {
            continue;
        };
        let Some(n) = next_solid(&t, eq).filter(|&j| is_word(t[j].0)) else {
            continue;
        };
        let name = text(s, &t, n);
        let Some(fam) = family(name) else {
            continue;
        };
        let shared = name.starts_with("Shared");
        let mut end = t[n].1.end;
        let mut rest: Vec<&str> = Vec::new();
        if let Some(open) = next_solid(&t, n).filter(|&j| text(s, &t, j) == "(")
            && let Some(close) = close_of(s, &t, open)
        {
            end = t[close].1.end;
            let a: Vec<&str> = args(s, &t, open, close)
                .into_iter()
                .map(|r| &s[r])
                .collect();
            let lit = |x: &str| x.starts_with('\'');
            let strip = match a.as_slice() {
                [p, r, ..] if lit(p) && lit(r) => 2,
                [p, ..] if lit(p) && (!shared || p.starts_with("'/")) => 1,
                _ => 0,
            };
            rest = a[strip..].to_vec();
        }
        let rep = if rest.is_empty() {
            fam.clone()
        } else {
            format!("{fam}({})", rest.join(", "))
        };
        out.push(Expected::EngineFamily {
            left: name.to_owned(),
            right: fam,
        });
        edits.push((t[n].1.start..end, rep));
    }
    apply(s, edits)
}

/// Step 4: the table `SETTINGS` clause (depth 0, before any `AS SELECT`).
fn default_settings(s: &str, facts: &dyn SideFacts, out: &mut Vec<Expected>) -> String {
    let t = toks(s);
    let mut depth = 0i32;
    for i in 0..t.len() {
        let x = text(s, &t, i);
        if t[i].0 == Tok::Punct && x == "(" {
            depth += 1;
        } else if t[i].0 == Tok::Punct && x == ")" {
            depth -= 1;
        }
        if depth != 0 {
            continue;
        }
        if word_is(s, &t, i, "AS")
            && next_solid(&t, i).is_some_and(|j| {
                word_is(s, &t, j, "SELECT") || word_is(s, &t, j, "WITH") || text(s, &t, j) == "("
            })
        {
            break;
        }
        if !word_is(s, &t, i, "SETTINGS")
            || next_solid(&t, i).is_some_and(|j| text(s, &t, j) == "(")
        {
            continue;
        }
        // `name = value[, …]` up to the end of the line.
        let mut items: Vec<(String, Range<usize>, String)> = Vec::new();
        let mut j = i + 1;
        let mut list_end = t[i].1.end;
        loop {
            while j < t.len() && t[j].0 == Tok::Space && !s[t[j].1.clone()].contains('\n') {
                j += 1;
            }
            if j >= t.len() || !(is_word(t[j].0) || t[j].0 == Tok::QuotedIdent) {
                break;
            }
            let name = ident_name(text(s, &t, j));
            let start = t[j].1.start;
            let Some(eq) = next_solid(&t, j).filter(|&e| text(s, &t, e) == "=") else {
                break;
            };
            let mut k = eq + 1;
            let mut vdepth = 0;
            let mut vend = t[eq].1.end;
            let mut vstart = None;
            while k < t.len() {
                let y = text(s, &t, k);
                if t[k].0 == Tok::Space && y.contains('\n') && vdepth == 0 {
                    break;
                }
                if t[k].0 == Tok::Punct && y == "," && vdepth == 0 {
                    break;
                }
                if t[k].0 == Tok::Punct && y == "(" {
                    vdepth += 1;
                } else if t[k].0 == Tok::Punct && y == ")" {
                    vdepth -= 1;
                }
                if t[k].0 != Tok::Space {
                    vstart.get_or_insert(t[k].1.start);
                    vend = t[k].1.end;
                }
                k += 1;
            }
            let value = vstart.map_or("", |v| &s[v..vend]).to_owned();
            items.push((name, start..vend, value));
            list_end = vend;
            j = k;
            if j < t.len() && text(s, &t, j) == "," {
                j += 1;
            } else {
                break;
            }
        }
        if items.is_empty() {
            break;
        }
        let (dropped, kept): (Vec<_>, Vec<_>) = items.into_iter().partition(|(n, _, v)| {
            let v = if v.starts_with('\'') {
                unquote(v)
            } else {
                v.clone()
            };
            facts.merge_tree_default(n) == Some(v.as_str())
        });
        if dropped.is_empty() {
            break;
        }
        for (_, r, _) in &dropped {
            out.push(Expected::DefaultSetting(s[r.clone()].to_owned()));
        }
        let rep = kept
            .iter()
            .map(|(_, r, _)| &s[r.clone()])
            .collect::<Vec<_>>()
            .join(", ");
        let edit = if kept.is_empty() {
            let start = if i > 0 && t[i - 1].0 == Tok::Space {
                t[i - 1].1.start
            } else {
                t[i].1.start
            };
            (start..list_end, String::new())
        } else {
            let first = next_solid(&t, i).map_or(t[i].1.end, |f| t[f].1.start);
            (first..list_end, rep)
        };
        return apply(s, vec![edit]);
    }
    s.to_owned()
}

/// Step 5: `<from>.` → `<to>.` in identifiers and the two literal forms.
fn map_database(s: &str, from: &str, to: &str) -> (String, bool) {
    let t = toks(s);
    let mut edits = Vec::new();
    for i in 0..t.len() {
        let (k, r) = (t[i].0, t[i].1.clone());
        let raw = &s[r.clone()];
        if (is_word(k) || k == Tok::QuotedIdent)
            && ident_name(raw) == from
            && t.get(i + 1).is_some_and(|n| &s[n.1.clone()] == ".")
        {
            let rep = if k == Tok::QuotedIdent {
                format!("`{}`", to.replace('`', "\\`"))
            } else {
                wb_query::lex::quote_ident(to).into_owned()
            };
            edits.push((r, rep));
        } else if k == Tok::String {
            let content = unquote(raw);
            let Some(p) = prev_solid(&t, i) else {
                continue;
            };
            let after_dict_get = text(s, &t, p) == "("
                && prev_solid(&t, p).is_some_and(|f| {
                    is_word(t[f].0) && text(s, &t, f).to_ascii_lowercase().starts_with("dictget")
                });
            if after_dict_get && let Some(rest) = content.strip_prefix(&format!("{from}.")) {
                edits.push((r, wb_query::lex::quote_string(&format!("{to}.{rest}"))));
            } else if word_is(s, &t, p, "DB") && content == from {
                edits.push((r, wb_query::lex::quote_string(to)));
            }
        }
    }
    let changed = !edits.is_empty();
    (apply(s, edits), changed)
}

/// Step 6.
fn definer(s: &str, out: &mut Vec<Expected>) -> String {
    let t = toks(s);
    let mut edits = Vec::new();
    for i in 0..t.len() {
        if !word_is(s, &t, i, "DEFINER") {
            continue;
        }
        let Some(eq) = next_solid(&t, i).filter(|&j| text(s, &t, j) == "=") else {
            continue;
        };
        let Some(u) = next_solid(&t, eq)
            .filter(|&j| is_word(t[j].0) || matches!(t[j].0, Tok::QuotedIdent | Tok::String))
        else {
            continue;
        };
        let raw = text(s, &t, u);
        let user = if t[u].0 == Tok::String {
            unquote(raw)
        } else {
            ident_name(raw)
        };
        out.push(Expected::Definer(user));
        edits.push((t[u].1.clone(), "<definer>".to_owned()));
    }
    apply(s, edits)
}

/// The 1-based line of the first line of `text` that starts with `prefix` (after indentation),
/// else line 1.
fn line_of(text: &str, prefix: &str) -> usize {
    text.lines()
        .position(|l| {
            l.trim_start()
                .to_ascii_uppercase()
                .starts_with(&prefix.to_ascii_uppercase())
        })
        .map_or(1, |i| i + 1)
}

fn has_line(text: &str, prefix: &str) -> bool {
    text.lines().any(|l| {
        l.trim_start()
            .to_ascii_uppercase()
            .starts_with(&prefix.to_ascii_uppercase())
    })
}

fn line_containing(text: &str, needle: &str) -> usize {
    text.lines()
        .position(|l| l.contains(needle))
        .map_or(1, |i| i + 1)
}

/// The 1-based line of `text` an expected difference belongs on: the `SETTINGS` line for a
/// dropped default (else the engine line), the engine line for an engine family, the `DEFINER`
/// line, else line 1.
pub fn line_for(text: &str, e: &Expected) -> usize {
    match e {
        Expected::DefaultSetting(_) if has_line(text, "SETTINGS") => line_of(text, "SETTINGS"),
        Expected::EngineFamily { .. } | Expected::DefaultSetting(_) => line_of(text, "ENGINE"),
        Expected::Definer(_) => match line_containing(text, "DEFINER = <definer>") {
            1 => line_of(text, "DEFINER"),
            n => n,
        },
        Expected::DatabaseRenamed | Expected::DatabaseEngine => 1,
    }
}

/// The whole pipeline over one side's DDL. `map` is `(from, to)`: the right database name and
/// the left one it is compared as (the right side only, when they differ).
pub fn normalize(ddl: &str, facts: &dyn SideFacts, map: Option<(&str, &str)>) -> Normalized {
    let mut hidden = Vec::new();
    let s = canonical(ddl);
    let s = engine_family(&s, &mut hidden);
    let s = default_settings(&s, facts, &mut hidden);
    let (s, renamed) = match map {
        Some((from, to)) if from != to => map_database(&s, from, to),
        _ => (s, false),
    };
    let s = definer(&s, &mut hidden);
    let text = with_newline(s);
    let mut expected: Vec<(usize, Expected)> = hidden
        .into_iter()
        .map(|e| (line_for(&text, &e), e))
        .collect();
    if renamed {
        expected.push((1, Expected::DatabaseRenamed));
    }
    Normalized { text, expected }
}

/// The raw `create_table_query` with whitespace outside literals collapsed (the last fallback).
pub fn collapse_whitespace(ddl: &str) -> String {
    let d = ddl.trim();
    let t = toks(d);
    let edits = t
        .iter()
        .filter(|(k, r)| *k == Tok::Space && &d[r.clone()] != " ")
        .map(|(_, r)| (r.clone(), " ".to_owned()))
        .collect();
    with_newline(apply(d, edits))
}

#[cfg(test)]
#[path = "normalize_tests.rs"]
mod tests;
