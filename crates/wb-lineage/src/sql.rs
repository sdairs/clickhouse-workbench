//! A lightweight ClickHouse-aware tokenizer (D-13): no parser, no `EXPLAIN`. It finds the tables, table
//! functions, CTE names and dictionary/join lookups a stored `as_select` refers to, the arguments and
//! `SETTINGS` of an `engine_full`, and the few clauses of a `create_table_query` lineage needs.
//!
//! Own lexer: `wb-lineage` can't depend on `wb-query`.

use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Token {
    /// A bare word: keyword or identifier, case kept.
    Word(String),
    /// A backtick- or double-quoted identifier, unescaped.
    Quoted(String),
    /// A single-quoted string literal, unescaped.
    Str(String),
    Number(String),
    Punct(char),
    /// An unterminated string, quoted identifier or block comment (the rest of the input).
    Unterminated,
}

impl Token {
    fn is_word(&self, keyword: &str) -> bool {
        matches!(self, Token::Word(word) if word.eq_ignore_ascii_case(keyword))
    }

    fn is_punct(&self, c: char) -> bool {
        matches!(self, Token::Punct(p) if *p == c)
    }

    /// An identifier usable as a name part (any bare word or a quoted identifier).
    fn ident(&self) -> Option<&str> {
        match self {
            Token::Word(word) | Token::Quoted(word) => Some(word),
            _ => None,
        }
    }
}

/// Lexes `sql`, dropping whitespace and `--`, `#!`/`# ` and `/* */` comments.
pub fn tokenize(sql: &str) -> Vec<Token> {
    let chars: Vec<char> = sql.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while let Some(&c) = chars.get(i) {
        let next = chars.get(i + 1).copied();
        if c.is_whitespace() {
            i += 1;
        } else if (c == '-' && next == Some('-')) || (c == '#' && matches!(next, Some('!' | ' '))) {
            while chars.get(i).is_some_and(|&c| c != '\n') {
                i += 1;
            }
        } else if c == '/' && next == Some('*') {
            match find_block_end(&chars, i + 2) {
                Some(end) => i = end,
                None => {
                    tokens.push(Token::Unterminated);
                    break;
                }
            }
        } else if c == '\'' || c == '`' || c == '"' {
            let (text, end) = quoted(&chars, i + 1, c);
            match end {
                Some(end) => {
                    tokens.push(if c == '\'' {
                        Token::Str(text)
                    } else {
                        Token::Quoted(text)
                    });
                    i = end;
                }
                None => {
                    tokens.push(Token::Unterminated);
                    break;
                }
            }
        } else if c.is_alphabetic() || c == '_' || c == '$' {
            let start = i;
            while chars
                .get(i)
                .is_some_and(|&c| c.is_alphanumeric() || c == '_' || c == '$')
            {
                i += 1;
            }
            tokens.push(Token::Word(chars[start..i].iter().collect()));
        } else if c.is_ascii_digit() {
            let start = i;
            while chars
                .get(i)
                .is_some_and(|&c| c.is_alphanumeric() || c == '_' || c == '.')
            {
                i += 1;
            }
            tokens.push(Token::Number(chars[start..i].iter().collect()));
        } else {
            tokens.push(Token::Punct(c));
            i += 1;
        }
    }
    tokens
}

/// ClickHouse block comments nest.
fn find_block_end(chars: &[char], mut i: usize) -> Option<usize> {
    let mut depth = 1usize;
    while i + 1 < chars.len() {
        match (chars[i], chars[i + 1]) {
            ('/', '*') => {
                depth += 1;
                i += 2;
            }
            ('*', '/') => {
                depth -= 1;
                i += 2;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => i += 1,
        }
    }
    None
}

/// Reads a quoted token body starting after the opening `quote`: backslash escapes and doubled quotes.
fn quoted(chars: &[char], mut i: usize, quote: char) -> (String, Option<usize>) {
    let mut text = String::new();
    while let Some(&c) = chars.get(i) {
        if c == '\\' {
            if let Some(&escaped) = chars.get(i + 1) {
                text.push(match escaped {
                    'n' => '\n',
                    't' => '\t',
                    '0' => '\0',
                    other => other,
                });
                i += 2;
                continue;
            }
            return (text, None);
        }
        if c == quote {
            if chars.get(i + 1) == Some(&quote) {
                text.push(quote);
                i += 2;
                continue;
            }
            return (text, Some(i + 1));
        }
        text.push(c);
        i += 1;
    }
    (text, None)
}

/// A table named in a select. `database` is `None` for a bare name.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TableRef {
    pub database: Option<String>,
    pub name: String,
}

/// A table function call in a `FROM`/`JOIN` position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FunctionRef {
    pub name: String,
    pub args: Vec<Arg>,
}

/// A `dictGet*`/`dictHas`/`joinGet`-style call with a string-literal first argument.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct LookupRef {
    pub function: String,
    /// The literal first argument, as written (`'db.dict'` or `'dict'`).
    pub target: String,
}

/// One argument of a function or engine call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Arg {
    Str(String),
    /// A bare or dotted identifier (`raw`, `raw.events`, `NOSIGN`, a named collection).
    Ident(String),
    Number(String),
    /// A nested call such as `currentDatabase()` or `REGEXP('…')`.
    Call(String, Vec<Arg>),
    /// `key = value` (named-collection overrides).
    Pair(String, Box<Arg>),
    Other,
}

impl Arg {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Arg::Str(text) => Some(text),
            _ => None,
        }
    }

    /// A string literal or identifier.
    pub fn as_name(&self) -> Option<&str> {
        match self {
            Arg::Str(text) | Arg::Ident(text) => Some(text),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SelectRefs {
    /// Tables in order of first appearance, CTE names excluded.
    pub tables: Vec<TableRef>,
    /// The first table after the outermost `FROM`, when it is a table (the insert trigger of an MV).
    pub first_from: Option<TableRef>,
    pub functions: Vec<FunctionRef>,
    pub lookups: Vec<LookupRef>,
    pub ctes: BTreeSet<String>,
}

/// The select's parentheses don't balance, or a string, quoted name or comment never ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unbalanced;

const LOOKUP_FUNCTIONS: [&str; 7] = [
    "dictHas",
    "dictGetHierarchy",
    "dictIsIn",
    "dictGetChildren",
    "dictGetDescendants",
    "joinGet",
    "joinGetOrNull",
];

fn is_lookup(name: &str) -> bool {
    name.to_ascii_lowercase().starts_with("dictget")
        || LOOKUP_FUNCTIONS
            .iter()
            .any(|f| f.eq_ignore_ascii_case(name))
}

/// Words that end a table expression instead of being its alias.
const CLAUSE_WORDS: [&str; 30] = [
    "WHERE",
    "GROUP",
    "ORDER",
    "LIMIT",
    "HAVING",
    "UNION",
    "EXCEPT",
    "INTERSECT",
    "SETTINGS",
    "FORMAT",
    "JOIN",
    "INNER",
    "LEFT",
    "RIGHT",
    "FULL",
    "CROSS",
    "OUTER",
    "ANY",
    "ALL",
    "ASOF",
    "SEMI",
    "ANTI",
    "ARRAY",
    "GLOBAL",
    "ON",
    "USING",
    "PREWHERE",
    "FINAL",
    "SAMPLE",
    "WINDOW",
];

fn is_clause(token: &Token) -> bool {
    match token {
        Token::Word(word) => CLAUSE_WORDS
            .iter()
            .any(|clause| clause.eq_ignore_ascii_case(word)),
        _ => false,
    }
}

pub fn refs(select: &str) -> Result<SelectRefs, Unbalanced> {
    let tokens = tokenize(select);
    if tokens.contains(&Token::Unterminated) || !balanced(&tokens) {
        return Err(Unbalanced);
    }
    let mut out = SelectRefs {
        ctes: cte_names(&tokens),
        ..SelectRefs::default()
    };
    // One entry per open parenthesis: true when it holds a query (`(SELECT …`, `(WITH …`).
    let mut stack: Vec<bool> = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let token = &tokens[i];
        let in_query = stack.last().copied().unwrap_or(true);
        if token.is_punct('(') {
            let next = tokens.get(i + 1);
            stack.push(next.is_some_and(|t| t.is_word("SELECT") || t.is_word("WITH")));
            i += 1;
        } else if token.is_punct(')') {
            stack.pop();
            i += 1;
        } else if in_query && token.is_word("FROM") {
            i = table_list(&tokens, i + 1, stack.len(), &mut out);
        } else if in_query && token.is_word("JOIN") && !(i > 0 && tokens[i - 1].is_word("ARRAY")) {
            i = table_expr(&tokens, i + 1, &mut out);
        } else if token.is_word("IN") && !tokens.get(i + 1).is_some_and(|t| t.is_punct('(')) {
            let (name, end) = qualified(&tokens, i + 1);
            if let Some(name) = name
                && !tokens.get(end).is_some_and(|t| t.is_punct('('))
            {
                push_table(&mut out, name);
            }
            i = end.max(i + 1);
        } else if let Some(name) = token.ident()
            && matches!(token, Token::Word(_))
            && is_lookup(name)
            && tokens.get(i + 1).is_some_and(|t| t.is_punct('('))
        {
            if let Some(Token::Str(target)) = tokens.get(i + 2) {
                let lookup = LookupRef {
                    function: name.to_string(),
                    target: target.clone(),
                };
                if !out.lookups.contains(&lookup) {
                    out.lookups.push(lookup);
                }
            }
            i += 1;
        } else {
            i += 1;
        }
    }
    Ok(out)
}

fn balanced(tokens: &[Token]) -> bool {
    let mut depth = 0i64;
    for token in tokens {
        if token.is_punct('(') {
            depth += 1;
        } else if token.is_punct(')') {
            depth -= 1;
            if depth < 0 {
                return false;
            }
        }
    }
    depth == 0
}

/// `WITH a AS (…), b AS (…)`: names of query CTEs.
fn cte_names(tokens: &[Token]) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for (i, token) in tokens.iter().enumerate() {
        let Some(name) = token.ident() else { continue };
        let preceded = i > 0 && (tokens[i - 1].is_word("WITH") || tokens[i - 1].is_punct(','));
        let shaped = tokens.get(i + 1).is_some_and(|t| t.is_word("AS"))
            && tokens.get(i + 2).is_some_and(|t| t.is_punct('('))
            && tokens
                .get(i + 3)
                .is_some_and(|t| t.is_word("SELECT") || t.is_word("WITH"));
        if preceded && shaped {
            names.insert(name.to_string());
        }
    }
    names
}

/// `FROM a [alias], b [alias], …`: comma joins at the same depth.
fn table_list(tokens: &[Token], mut i: usize, depth: usize, out: &mut SelectRefs) -> usize {
    let first = out.first_from.is_none() && depth == 0;
    let before = out.tables.len();
    i = table_expr(tokens, i, out);
    if first && out.tables.len() > before {
        out.first_from = out.tables.last().cloned();
    }
    while tokens.get(i).is_some_and(|t| t.is_punct(',')) {
        i = table_expr(tokens, i + 1, out);
    }
    i
}

/// One table expression: a subquery (left for the main walk), a table function, or a name; then its alias.
fn table_expr(tokens: &[Token], i: usize, out: &mut SelectRefs) -> usize {
    match tokens.get(i) {
        None => i,
        Some(Token::Punct('(')) => i,
        Some(_) => {
            let (name, end) = qualified(tokens, i);
            let Some(name) = name else { return i };
            if tokens.get(end).is_some_and(|t| t.is_punct('(')) {
                let (args, after) = call_args(tokens, end);
                out.functions.push(FunctionRef {
                    name: name.name,
                    args,
                });
                if tokens[end..after].iter().any(|t| t.is_word("SELECT")) {
                    // `view(SELECT …)`: let the main walk see the inner query.
                    return end;
                }
                skip_alias(tokens, after)
            } else {
                let is_cte = name.database.is_none() && out.ctes.contains(&name.name);
                if !is_cte {
                    push_table(out, name);
                }
                skip_alias(tokens, end)
            }
        }
    }
}

fn push_table(out: &mut SelectRefs, name: TableRef) {
    if !out.tables.contains(&name) {
        out.tables.push(name);
    }
}

fn skip_alias(tokens: &[Token], mut i: usize) -> usize {
    if tokens.get(i).is_some_and(|t| t.is_word("FINAL")) {
        i += 1;
    }
    if tokens.get(i).is_some_and(|t| t.is_word("AS")) {
        i += 1;
    }
    match tokens.get(i) {
        Some(token @ (Token::Word(_) | Token::Quoted(_))) if !is_clause(token) => i + 1,
        _ => i,
    }
}

/// `name` or `db.name` (also `db.\`na.me\``). Keywords that cannot be names return `None`.
fn qualified(tokens: &[Token], i: usize) -> (Option<TableRef>, usize) {
    let Some(first) = tokens.get(i).and_then(Token::ident) else {
        return (None, i);
    };
    if matches!(tokens.get(i), Some(Token::Word(_)))
        && (is_clause(&tokens[i]) || tokens[i].is_word("SELECT"))
    {
        return (None, i);
    }
    if tokens.get(i + 1).is_some_and(|t| t.is_punct('.'))
        && let Some(second) = tokens.get(i + 2).and_then(Token::ident)
    {
        return (
            Some(TableRef {
                database: Some(first.to_string()),
                name: second.to_string(),
            }),
            i + 3,
        );
    }
    (
        Some(TableRef {
            database: None,
            name: first.to_string(),
        }),
        i + 1,
    )
}

/// Arguments of the call whose `(` is at `open`; returns them and the index after the matching `)`.
fn call_args(tokens: &[Token], open: usize) -> (Vec<Arg>, usize) {
    let mut args = Vec::new();
    let mut depth = 0usize;
    let mut start = open + 1;
    let mut i = open;
    while i < tokens.len() {
        let token = &tokens[i];
        if token.is_punct('(') {
            depth += 1;
        } else if token.is_punct(')') {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                if i > start || !args.is_empty() {
                    args.push(parse_arg(&tokens[start..i]));
                }
                return (args, i + 1);
            }
        } else if depth == 1 && token.is_punct(',') {
            args.push(parse_arg(&tokens[start..i]));
            start = i + 1;
        }
        i += 1;
    }
    (args, tokens.len())
}

fn parse_arg(tokens: &[Token]) -> Arg {
    match tokens {
        [Token::Str(text)] => Arg::Str(text.clone()),
        [Token::Number(number)] => Arg::Number(number.clone()),
        [Token::Punct('-'), Token::Number(number)] => Arg::Number(format!("-{number}")),
        [key, Token::Punct('='), rest @ ..] if key.ident().is_some() && !rest.is_empty() => {
            Arg::Pair(
                key.ident().unwrap_or_default().to_string(),
                Box::new(parse_arg(rest)),
            )
        }
        [name, Token::Punct('('), .., Token::Punct(')')] if name.ident().is_some() => {
            let (args, end) = call_args(tokens, 1);
            if end == tokens.len() {
                Arg::Call(name.ident().unwrap_or_default().to_string(), args)
            } else {
                Arg::Other
            }
        }
        _ => {
            let dotted = !tokens.is_empty()
                && tokens.iter().enumerate().all(|(index, token)| {
                    if index % 2 == 0 {
                        token.ident().is_some()
                    } else {
                        token.is_punct('.')
                    }
                })
                && tokens.len() % 2 == 1;
            if dotted {
                Arg::Ident(
                    tokens
                        .iter()
                        .filter_map(Token::ident)
                        .collect::<Vec<_>>()
                        .join("."),
                )
            } else {
                Arg::Other
            }
        }
    }
}

/// An engine call from `engine_full`: `Name(args…) … SETTINGS k = v, …`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EngineArgs {
    pub name: String,
    pub args: Vec<Arg>,
    /// `SETTINGS` values that are literals or identifiers.
    pub settings: BTreeMap<String, String>,
}

pub fn engine_args(engine_full: &str) -> EngineArgs {
    let tokens = tokenize(engine_full);
    let mut out = EngineArgs::default();
    let Some(name) = tokens.first().and_then(Token::ident) else {
        return out;
    };
    out.name = name.to_string();
    let mut i = 1;
    if tokens.get(1).is_some_and(|t| t.is_punct('(')) {
        let (args, end) = call_args(&tokens, 1);
        out.args = args;
        i = end;
    }
    let mut depth = 0usize;
    while i < tokens.len() {
        let token = &tokens[i];
        if token.is_punct('(') {
            depth += 1;
        } else if token.is_punct(')') {
            depth = depth.saturating_sub(1);
        } else if depth == 0 && token.is_word("SETTINGS") {
            out.settings = settings(&tokens[i + 1..]);
            break;
        }
        i += 1;
    }
    out
}

/// `k = v, k2 = v2` pairs, stopping at the first thing that isn't one.
fn settings(tokens: &[Token]) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let mut i = 0;
    while let (Some(key), Some(eq), Some(value)) =
        (tokens.get(i), tokens.get(i + 1), tokens.get(i + 2))
    {
        let Some(key) = key.ident() else { break };
        if !eq.is_punct('=') {
            break;
        }
        let value = match value {
            Token::Str(text) | Token::Word(text) | Token::Quoted(text) | Token::Number(text) => {
                text.clone()
            }
            _ => break,
        };
        map.entry(key.to_string()).or_insert(value);
        i += 3;
        if !tokens.get(i).is_some_and(|t| t.is_punct(',')) {
            break;
        }
        i += 1;
    }
    map
}

/// The clauses of a `CREATE … VIEW` that sit before its select.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ViewHeader {
    /// `REFRESH EVERY …`/`REFRESH AFTER …`, as written (`EVERY 1 HOUR`).
    pub refresh: Option<String>,
    pub depends_on: Vec<TableRef>,
    /// `TO db.t`.
    pub to: Option<TableRef>,
}

/// Reads a `create_table_query` up to its top-level `AS SELECT`/`AS WITH`/`AS (`.
pub fn view_header(create: &str) -> ViewHeader {
    let tokens = tokenize(create);
    let mut out = ViewHeader::default();
    let mut depth = 0usize;
    let mut seen_engine = false;
    let mut i = 0;
    // Skip `CREATE [OR REPLACE] MATERIALIZED VIEW [IF NOT EXISTS] name [ON CLUSTER c]`.
    while i < tokens.len() && !tokens[i].is_word("VIEW") {
        i += 1;
    }
    i += 1;
    if tokens.get(i).is_some_and(|t| t.is_word("IF")) {
        i += 3;
    }
    let (_, after_name) = qualified(&tokens, i);
    i = after_name;
    while i < tokens.len() {
        let token = &tokens[i];
        if token.is_punct('(') {
            depth += 1;
        } else if token.is_punct(')') {
            depth = depth.saturating_sub(1);
        } else if depth == 0 {
            if token.is_word("AS")
                && tokens
                    .get(i + 1)
                    .is_some_and(|t| t.is_word("SELECT") || t.is_word("WITH") || t.is_punct('('))
            {
                break;
            }
            if token.is_word("REFRESH") {
                let mut words = Vec::new();
                let mut j = i + 1;
                while let Some(t) = tokens.get(j) {
                    let stop = [
                        "TO", "DEPENDS", "SETTINGS", "APPEND", "EMPTY", "DEFINER", "SQL", "AS",
                        "ENGINE",
                    ]
                    .iter()
                    .any(|w| t.is_word(w));
                    if stop || t.is_punct('(') {
                        break;
                    }
                    match t {
                        Token::Word(w) | Token::Number(w) => words.push(w.clone()),
                        Token::Punct(p) => words.push(p.to_string()),
                        _ => {}
                    }
                    j += 1;
                }
                out.refresh = Some(words.join(" "));
                i = j;
                continue;
            }
            if token.is_word("DEPENDS") && tokens.get(i + 1).is_some_and(|t| t.is_word("ON")) {
                let mut j = i + 2;
                loop {
                    let (name, end) = qualified(&tokens, j);
                    let Some(name) = name else { break };
                    out.depends_on.push(name);
                    j = end;
                    if !tokens.get(j).is_some_and(|t| t.is_punct(',')) {
                        break;
                    }
                    j += 1;
                }
                i = j;
                continue;
            }
            if token.is_word("ENGINE") {
                seen_engine = true;
            }
            if token.is_word("TO")
                && out.to.is_none()
                && !seen_engine
                && !tokens
                    .get(i + 1)
                    .is_some_and(|t| t.is_word("VOLUME") || t.is_word("DISK"))
            {
                let (name, end) = qualified(&tokens, i + 1);
                out.to = name;
                i = end.max(i + 1);
                continue;
            }
        }
        i += 1;
    }
    out
}

/// `SOURCE(KIND(KEY value KEY value …))` of a `CREATE DICTIONARY`: the kind (upper case) and its keys
/// (upper case) with literal values.
pub fn dictionary_source(create: &str) -> Option<(String, BTreeMap<String, String>)> {
    let tokens = tokenize(create);
    let start = tokens.iter().enumerate().position(|(i, t)| {
        t.is_word("SOURCE") && tokens.get(i + 1).is_some_and(|t| t.is_punct('('))
    })?;
    let kind = tokens.get(start + 2)?.ident()?.to_ascii_uppercase();
    if !tokens.get(start + 3).is_some_and(|t| t.is_punct('(')) {
        return Some((kind, BTreeMap::new()));
    }
    let mut keys = BTreeMap::new();
    let mut i = start + 4;
    let mut depth = 0usize;
    while let Some(token) = tokens.get(i) {
        if token.is_punct('(') {
            depth += 1;
        } else if token.is_punct(')') {
            if depth == 0 {
                break;
            }
            depth -= 1;
        } else if depth == 0
            && let (Token::Word(key), Some(value)) = (token, tokens.get(i + 1))
        {
            let value = match value {
                Token::Str(text) | Token::Number(text) | Token::Quoted(text) => Some(text.clone()),
                Token::Word(text) if !text.chars().all(|c| c.is_ascii_uppercase() || c == '_') => {
                    Some(text.clone())
                }
                _ => None,
            };
            if let Some(value) = value {
                keys.entry(key.to_ascii_uppercase()).or_insert(value);
                i += 2;
                continue;
            }
        }
        i += 1;
    }
    Some((kind, keys))
}
