//! Reading and rewriting WB-039's normalized DDL (`formatQuery` text after `normalize`): the
//! `CREATE` head, top-level clauses, the column block, the select of a view, and the objects a
//! definition depends on. Pure, token-aware where it rewrites.

use std::collections::BTreeMap;

use wb_lineage::sql::{Arg, TableRef, dictionary_source, engine_args, refs, view_header};
use wb_query::lex::{Tok, quote_ident, tokens};

/// `db.name` as the server's formatter writes it: each part bare when it is a plain word
/// (keywords too: a qualified name can't be read as one), else backquoted.
pub fn qname(db: &str, name: &str) -> String {
    format!("{}.{}", part(db), part(name))
}

fn part(name: &str) -> std::borrow::Cow<'_, str> {
    let plain = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if plain {
        std::borrow::Cow::Borrowed(name)
    } else {
        quote_ident(name)
    }
}

/// The `CREATE` words a formatted definition starts with, longest first.
const HEADS: [&str; 6] = [
    "CREATE MATERIALIZED VIEW ",
    "CREATE WINDOW VIEW ",
    "CREATE LIVE VIEW ",
    "CREATE DICTIONARY ",
    "CREATE VIEW ",
    "CREATE TABLE ",
];

/// The definition's first line split as `(head, name, rest)`: `CREATE TABLE `, `raw.events`, the
/// rest of the line (`IF NOT EXISTS` dropped).
fn head(text: &str) -> Option<(&'static str, String, String)> {
    let first = text.lines().next()?;
    let h = HEADS.iter().find(|h| first.starts_with(**h))?;
    let rest = &first[h.len()..];
    let rest = rest.strip_prefix("IF NOT EXISTS ").unwrap_or(rest);
    // The name runs to the first space outside backquotes.
    let mut quoted = false;
    let mut end = rest.len();
    let mut escaped = false;
    for (i, c) in rest.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '`' => quoted = !quoted,
            ' ' | '(' if !quoted => {
                end = i;
                break;
            }
            _ => {}
        }
    }
    Some((h, rest[..end].to_owned(), rest[end..].to_owned()))
}

/// The text after the first line.
fn tail(text: &str) -> &str {
    text.split_once('\n').map_or("", |(_, t)| t)
}

/// A runnable `CREATE` from a normalized definition: `IF NOT EXISTS` (when asked), no
/// `POPULATE`, no hidden definer user, ending in `;`.
pub fn create_statement(text: &str, if_not_exists: bool) -> String {
    let text = strip_populate(&strip_definer(text));
    let text = match head(&text) {
        Some((h, name, rest)) => {
            let ine = if if_not_exists { "IF NOT EXISTS " } else { "" };
            let body = tail(&text);
            let mut s = format!("{h}{ine}{name}{rest}");
            if !body.is_empty() {
                s.push('\n');
                s.push_str(body);
            }
            s
        }
        None => text,
    };
    format!("{};", text.trim_end().trim_end_matches(';'))
}

/// The definition under another name (`<t>_new`), as a `CREATE` without `IF NOT EXISTS`.
pub fn renamed_create(text: &str, db: &str, new_name: &str) -> String {
    let created = create_statement(text, false);
    match head(&created) {
        Some((h, _, rest)) => {
            let body = tail(&created);
            format!("{h}{}{rest}\n{body}", qname(db, new_name))
        }
        None => created,
    }
}

/// Normalization's `DEFINER = <definer>` placeholder is no user: the clause goes (the left's
/// own `SQL SECURITY DEFINER` default, the creating user, applies).
fn strip_definer(text: &str) -> String {
    text.replace("DEFINER = <definer> ", "")
        .replace(" DEFINER = <definer>", "")
        .replace("DEFINER = <definer>", "")
}

/// `POPULATE` removed (token-aware), with the space before it.
fn strip_populate(text: &str) -> String {
    let toks: Vec<(Tok, std::ops::Range<usize>)> = tokens(text).collect();
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (i, (k, r)) in toks.iter().enumerate() {
        if matches!(k, Tok::Keyword | Tok::Ident)
            && text[r.clone()].eq_ignore_ascii_case("POPULATE")
        {
            let start = match i.checked_sub(1).map(|j| &toks[j]) {
                Some((Tok::Space, sr)) => sr.start,
                _ => r.start,
            };
            out.push_str(&text[last..start.max(last)]);
            last = r.end;
        }
    }
    out.push_str(&text[last..]);
    out
}

/// The top-level clauses of a definition: `ENGINE`, `ORDER BY`, … each with its continuation
/// lines (indented), keyed by the clause word.
pub fn clauses(text: &str) -> BTreeMap<&'static str, String> {
    const WORDS: [&str; 7] = [
        "ENGINE = ",
        "PARTITION BY ",
        "PRIMARY KEY ",
        "ORDER BY ",
        "SAMPLE BY ",
        "TTL ",
        "SETTINGS ",
    ];
    let mut out: BTreeMap<&'static str, String> = BTreeMap::new();
    let mut cur: Option<&'static str> = None;
    for line in text.lines() {
        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some(c) = cur
                && let Some(v) = out.get_mut(c)
            {
                v.push('\n');
                v.push_str(line);
            }
            continue;
        }
        cur = WORDS.iter().find(|w| line.starts_with(**w)).map(|w| {
            let key = w.trim_end().trim_end_matches(" =");
            out.insert(key, line[w.len()..].to_owned());
            key
        });
    }
    out
}

/// The column block's lines that aren't columns (`INDEX`, `PROJECTION`, `CONSTRAINT`).
pub fn block_extras(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        if !inside {
            inside = line == "(";
            continue;
        }
        if line == ")" || !line.starts_with(' ') {
            break;
        }
        let t = line.trim().trim_end_matches(',');
        if ["INDEX ", "PROJECTION ", "CONSTRAINT "]
            .iter()
            .any(|w| t.starts_with(w))
        {
            out.push(t.to_owned());
        }
    }
    out
}

/// A view's select: the text after its top-level `AS ` line.
pub fn select_of(text: &str) -> Option<String> {
    let at = if text.starts_with("AS ") {
        Some(0)
    } else {
        text.find("\nAS ").map(|i| i + 1)
    }?;
    Some(text[at + 3..].trim_end().trim_end_matches(';').to_owned())
}

/// `k = v` pairs of a `SETTINGS` clause, split at top-level commas.
pub fn settings(clause: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut cur = String::new();
    let mut push = |s: &str| {
        if let Some((k, v)) = s.split_once('=') {
            out.insert(k.trim().to_owned(), v.trim().to_owned());
        }
    };
    for c in clause.chars() {
        match quote {
            Some(q) => {
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == q {
                    quote = None;
                }
            }
            None => match c {
                '\'' | '`' | '"' => quote = Some(c),
                '(' => depth += 1,
                ')' => depth -= 1,
                ',' if depth == 0 => {
                    push(&cur);
                    cur.clear();
                    continue;
                }
                _ => {}
            },
        }
        cur.push(c);
    }
    push(&cur);
    out
}

/// The names (in database `db`) a definition depends on: a Distributed's local table, a
/// Buffer's destination, a Merge's members among `names`, a dictionary's source table, a view's
/// `TO` target, `DEPENDS ON` views, tables it reads and dictionaries it looks up.
pub fn dependencies(text: &str, engine: &str, db: &str, names: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |d: Option<&str>, n: &str| {
        if d.is_none_or(|d| d == db) && !out.iter().any(|o| o == n) {
            out.push(n.to_owned());
        }
    };
    let tref = |t: &TableRef| (t.database.clone(), t.name.clone());
    if let Some(e) = clauses(text).get("ENGINE") {
        let parsed = engine_args(e);
        let args = &parsed.args;
        // A database argument: a name, else (`currentDatabase()`, `''`) this one.
        let db_at = |i: usize| match args.get(i) {
            Some(Arg::Str(t) | Arg::Ident(t)) if !t.is_empty() => t.clone(),
            _ => db.to_owned(),
        };
        let name_at = |i: usize| args.get(i).and_then(Arg::as_name).map(str::to_owned);
        match engine {
            "Distributed" => {
                if let Some(t) = name_at(2) {
                    add(Some(&db_at(1)), &t);
                }
            }
            "Buffer" => {
                if let Some(t) = name_at(1).filter(|t| !t.is_empty()) {
                    add(Some(&db_at(0)), &t);
                }
            }
            "Merge" => {
                let in_db = match args.first() {
                    Some(Arg::Call(f, inner)) if f.eq_ignore_ascii_case("REGEXP") => inner
                        .first()
                        .and_then(Arg::as_name)
                        .and_then(|r| regex::Regex::new(r).ok())
                        .is_some_and(|re| re.is_match(db)),
                    _ => db_at(0) == db,
                };
                let re = args
                    .get(1)
                    .and_then(Arg::as_str)
                    .and_then(|r| regex::Regex::new(r).ok());
                if let (true, Some(re)) = (in_db, re) {
                    for n in names.iter().filter(|n| re.is_match(n)) {
                        add(None, n);
                    }
                }
            }
            _ => {}
        }
    }
    if engine == "Dictionary"
        && let Some((kind, keys)) = dictionary_source(text)
        && kind == "CLICKHOUSE"
        && let Some(t) = keys.get("TABLE")
    {
        let d = keys.get("DB").map(String::as_str).filter(|d| !d.is_empty());
        add(d.or(Some(db)), t);
    }
    if text.starts_with("CREATE MATERIALIZED VIEW ")
        || text.starts_with("CREATE VIEW ")
        || text.starts_with("CREATE LIVE VIEW ")
        || text.starts_with("CREATE WINDOW VIEW ")
    {
        let h = view_header(text);
        for t in h.to.iter().chain(h.depends_on.iter()) {
            let (d, n) = tref(t);
            add(d.as_deref(), &n);
        }
        if let Some(sel) = select_of(text)
            && let Ok(r) = refs(&sel)
        {
            for t in &r.tables {
                let (d, n) = tref(t);
                add(d.as_deref(), &n);
            }
            for l in &r.lookups {
                match l.target.split_once('.') {
                    Some((d, n)) => add(Some(d), n),
                    None => add(None, &l.target),
                }
            }
        }
    }
    out
}

/// An MV's `TO` target, `db.name` as written.
pub fn mv_target(text: &str) -> Option<String> {
    let h = view_header(text);
    h.to.map(|t| match t.database {
        Some(d) => qname(&d, &t.name),
        None => quote_ident(&t.name).into_owned(),
    })
}

/// Whether the definition is a refreshable view (`REFRESH …`).
pub fn is_refreshable(text: &str) -> bool {
    view_header(text).refresh.is_some()
}
