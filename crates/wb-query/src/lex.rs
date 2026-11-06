//! A linear, allocation-free ClickHouse lexer, shared by the splitter, highlighting (WB-025)
//! and completion (WB-030).
//!
//! Follows ClickHouse's own lexer where it matters for splitting (checked with
//! `clickhouse local` 26.9): `'…'` strings with `\` escapes and `''`; `"…"` and `` `…` ``
//! identifiers with `\` escapes and doubled quotes; `--` comments and `#` comments when `#` is
//! followed by a space or `!` (`#x` is an error); nested `/* /* */ */` comments; heredocs
//! `$$…$$` and `$tag$…$tag$`; `{name:Type}` parameters; numbers incl. `1_000`, `1e-3`, `.5`,
//! `0x1F`, `0b101`, `inf` and `nan`. Unterminated strings and comments run to the end of input as
//! one [`Tok::Error`]. Every range lies on `char` boundaries, and the ranges cover the input.

use std::borrow::Cow;
use std::ops::Range;

/// A token's kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tok {
    Keyword,
    Ident,
    QuotedIdent,
    String,
    Heredoc,
    Number,
    Param,
    Comment,
    Op,
    Punct,
    Semicolon,
    Space,
    Error,
}

/// ClickHouse keywords (upper case, sorted). A word in this list lexes as [`Tok::Keyword`].
pub const KEYWORDS: &[&str] = &[
    "ADD",
    "AFTER",
    "ALIAS",
    "ALL",
    "ALTER",
    "AND",
    "ANTI",
    "ANY",
    "APPLY",
    "ARRAY",
    "AS",
    "ASC",
    "ASOF",
    "ASYNC",
    "ATTACH",
    "BACKUP",
    "BETWEEN",
    "BOTH",
    "BY",
    "CASE",
    "CAST",
    "CHECK",
    "CLEAR",
    "CLUSTER",
    "CODEC",
    "COLLATE",
    "COLUMN",
    "COMMENT",
    "CONSTRAINT",
    "CREATE",
    "CROSS",
    "CUBE",
    "DATABASE",
    "DATABASES",
    "DEDUPLICATE",
    "DEFAULT",
    "DELETE",
    "DESC",
    "DESCRIBE",
    "DETACH",
    "DICTIONARY",
    "DISTINCT",
    "DIV",
    "DROP",
    "ELSE",
    "END",
    "ENGINE",
    "EPHEMERAL",
    "EVENTS",
    "EXCEPT",
    "EXCHANGE",
    "EXISTS",
    "EXPLAIN",
    "EXPRESSION",
    "FETCH",
    "FILL",
    "FINAL",
    "FIRST",
    "FOR",
    "FORMAT",
    "FREEZE",
    "FROM",
    "FULL",
    "FUNCTION",
    "GLOBAL",
    "GRANT",
    "GROUP",
    "GROUPING",
    "HAVING",
    "IF",
    "ILIKE",
    "IN",
    "INDEX",
    "INNER",
    "INSERT",
    "INTERPOLATE",
    "INTERSECT",
    "INTERVAL",
    "INTO",
    "IS",
    "JOIN",
    "KEY",
    "KILL",
    "LAST",
    "LEADING",
    "LEFT",
    "LIKE",
    "LIMIT",
    "LIVE",
    "LOCAL",
    "MATERIALIZED",
    "MOD",
    "MODIFY",
    "MOVE",
    "NOT",
    "NULL",
    "NULLS",
    "OFFSET",
    "ON",
    "OPTIMIZE",
    "OR",
    "ORDER",
    "OUTER",
    "OUTFILE",
    "OVER",
    "PARTITION",
    "PASTE",
    "POPULATE",
    "PREWHERE",
    "PRIMARY",
    "PROJECTION",
    "QUALIFY",
    "QUERY",
    "RANGE",
    "REFRESH",
    "RENAME",
    "REPLACE",
    "RESTORE",
    "REVOKE",
    "RIGHT",
    "ROLLUP",
    "ROW",
    "ROWS",
    "SAMPLE",
    "SELECT",
    "SEMI",
    "SET",
    "SETTINGS",
    "SHOW",
    "STEP",
    "SYNC",
    "SYSTEM",
    "TABLE",
    "TABLES",
    "TEMPORARY",
    "THEN",
    "TIES",
    "TO",
    "TOP",
    "TOTALS",
    "TRAILING",
    "TRUNCATE",
    "TTL",
    "TYPE",
    "UNDROP",
    "UNION",
    "UPDATE",
    "USE",
    "USING",
    "UUID",
    "VALUES",
    "VIEW",
    "WATCH",
    "WHEN",
    "WHERE",
    "WINDOW",
    "WITH",
];

/// Whether `word` is a keyword (ASCII case-insensitive).
pub fn is_keyword(word: &str) -> bool {
    KEYWORDS
        .binary_search_by(|k| {
            let a = k.bytes();
            let b = word.bytes().map(|c| c.to_ascii_uppercase());
            a.cmp(b)
        })
        .is_ok()
}

/// Lex `sql` into `(kind, byte range)` tokens, covering the whole input.
pub fn tokens(sql: &str) -> impl Iterator<Item = (Tok, Range<usize>)> + '_ {
    Lexer { s: sql, pos: 0 }
}

struct Lexer<'a> {
    s: &'a str,
    pos: usize,
}

fn is_word_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

impl<'a> Lexer<'a> {
    fn bytes(&self) -> &'a [u8] {
        self.s.as_bytes()
    }

    fn at(&self, i: usize) -> Option<u8> {
        self.bytes().get(i).copied()
    }

    /// The end of a quoted run starting at `start` (the opening quote), or `None` if unterminated.
    fn quoted_end(&self, start: usize, q: u8) -> Option<usize> {
        let b = self.bytes();
        let mut i = start + 1;
        while i < b.len() {
            match b[i] {
                b'\\' => i += 2,
                c if c == q => {
                    if b.get(i + 1) == Some(&q) {
                        i += 2;
                    } else {
                        return Some(i + 1);
                    }
                }
                _ => i += 1,
            }
        }
        None
    }

    fn line_end(&self, from: usize) -> usize {
        self.s[from..].find('\n').map_or(self.s.len(), |i| from + i)
    }

    fn block_comment_end(&self, start: usize) -> Option<usize> {
        let b = self.bytes();
        let mut depth = 0usize;
        let mut i = start;
        while i + 1 < b.len() {
            if b[i] == b'/' && b[i + 1] == b'*' {
                depth += 1;
                i += 2;
            } else if b[i] == b'*' && b[i + 1] == b'/' {
                depth -= 1;
                i += 2;
                if depth == 0 {
                    return Some(i);
                }
            } else {
                i += 1;
            }
        }
        None
    }

    /// `$tag$…$tag$` starting at `start`; `None` when this is not a terminated heredoc.
    fn heredoc_end(&self, start: usize) -> Option<usize> {
        let b = self.bytes();
        let mut i = start + 1;
        while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
            i += 1;
        }
        if b.get(i) != Some(&b'$') {
            return None;
        }
        let delim = &self.s[start..=i];
        self.s[i + 1..].find(delim).map(|j| i + 1 + j + delim.len())
    }

    /// `{name:Type}` starting at `start`.
    fn param_end(&self, start: usize) -> Option<usize> {
        let b = self.bytes();
        let mut i = start + 1;
        while b.get(i).is_some_and(|c| c.is_ascii_whitespace()) {
            i += 1;
        }
        if !b.get(i).copied().is_some_and(is_word_start) {
            return None;
        }
        while b.get(i).copied().is_some_and(is_word) {
            i += 1;
        }
        while b.get(i).is_some_and(|c| c.is_ascii_whitespace()) {
            i += 1;
        }
        if b.get(i) != Some(&b':') || b.get(i + 1) == Some(&b':') {
            return None;
        }
        let close = self.s[i..].find(['}', '{', ';', '\n'])?;
        (b[i + close] == b'}').then_some(i + close + 1)
    }

    fn number_end(&self, start: usize) -> usize {
        let b = self.bytes();
        let mut i = start;
        let digits = |i: &mut usize, ok: fn(u8) -> bool| {
            while b
                .get(*i)
                .is_some_and(|&c| ok(c) || (c == b'_' && b.get(*i + 1).is_some_and(|&d| ok(d))))
            {
                *i += 1;
            }
        };
        if b[i] == b'0' && matches!(b.get(i + 1), Some(b'x' | b'X')) {
            i += 2;
            digits(&mut i, |c| c.is_ascii_hexdigit());
            return i;
        }
        if b[i] == b'0'
            && matches!(b.get(i + 1), Some(b'b' | b'B'))
            && b.get(i + 2).is_some_and(|c| *c == b'0' || *c == b'1')
        {
            i += 2;
            digits(&mut i, |c| c == b'0' || c == b'1');
            return i;
        }
        digits(&mut i, |c| c.is_ascii_digit());
        if b.get(i) == Some(&b'.') && b.get(i + 1) != Some(&b'.') {
            i += 1;
            digits(&mut i, |c| c.is_ascii_digit());
        }
        if matches!(b.get(i), Some(b'e' | b'E')) {
            let mut j = i + 1;
            if matches!(b.get(j), Some(b'+' | b'-')) {
                j += 1;
            }
            if b.get(j).is_some_and(u8::is_ascii_digit) {
                i = j;
                digits(&mut i, |c| c.is_ascii_digit());
            }
        }
        i
    }

    fn op_len(&self, i: usize) -> usize {
        let two = self.s.get(i..i + 2).unwrap_or("");
        match two {
            "==" | "!=" | "<>" | "<=" | ">=" | "||" | "->" | "::" => 2,
            _ => 1,
        }
    }
}

impl Iterator for Lexer<'_> {
    type Item = (Tok, Range<usize>);

    fn next(&mut self) -> Option<Self::Item> {
        let start = self.pos;
        let b = *self.bytes().get(start)?;
        let len = self.s.len();
        let (tok, end) = match b {
            c if c.is_ascii_whitespace() => {
                let n = self.s[start..]
                    .bytes()
                    .take_while(u8::is_ascii_whitespace)
                    .count();
                (Tok::Space, start + n)
            }
            b'-' if self.at(start + 1) == Some(b'-') => (Tok::Comment, self.line_end(start)),
            b'#' if matches!(self.at(start + 1), Some(b' ' | b'!')) => {
                (Tok::Comment, self.line_end(start))
            }
            b'/' if self.at(start + 1) == Some(b'*') => match self.block_comment_end(start) {
                Some(e) => (Tok::Comment, e),
                None => (Tok::Error, len),
            },
            b'\'' => match self.quoted_end(start, b'\'') {
                Some(e) => (Tok::String, e),
                None => (Tok::Error, len),
            },
            b'"' | b'`' => match self.quoted_end(start, b) {
                Some(e) => (Tok::QuotedIdent, e),
                None => (Tok::Error, len),
            },
            b'$' => match self.heredoc_end(start) {
                Some(e) => (Tok::Heredoc, e),
                None => {
                    let n = self.s[start..].bytes().take_while(|c| is_word(*c)).count();
                    (Tok::Ident, start + n.max(1))
                }
            },
            b'{' => match self.param_end(start) {
                Some(e) => (Tok::Param, e),
                None => (Tok::Punct, start + 1),
            },
            c if c.is_ascii_digit() => (Tok::Number, self.number_end(start)),
            b'.' if self.at(start + 1).is_some_and(|c| c.is_ascii_digit())
                && !self.prev_is_word_or_close(start) =>
            {
                (Tok::Number, self.number_end(start))
            }
            c if is_word_start(c) => {
                let n = self.s[start..].bytes().take_while(|c| is_word(*c)).count();
                let w = &self.s[start..start + n];
                let tok = if w.eq_ignore_ascii_case("inf")
                    || w.eq_ignore_ascii_case("nan")
                    || w.eq_ignore_ascii_case("infinity")
                {
                    Tok::Number
                } else if is_keyword(w) {
                    Tok::Keyword
                } else {
                    Tok::Ident
                };
                (tok, start + n)
            }
            b';' => (Tok::Semicolon, start + 1),
            b'(' | b')' | b'[' | b']' | b'}' | b',' | b'.' => (Tok::Punct, start + 1),
            b'+' | b'-' | b'*' | b'/' | b'%' | b'=' | b'!' | b'<' | b'>' | b'|' | b'?' | b':'
            | b'^' | b'@' | b'&' | b'~' => (Tok::Op, start + self.op_len(start)),
            _ => {
                let c = self.s[start..].chars().next()?;
                (Tok::Error, start + c.len_utf8())
            }
        };
        // Escapes like `\é` can step into a multi-byte char; keep ranges on char boundaries.
        let mut end = end.min(len);
        while !self.s.is_char_boundary(end) {
            end += 1;
        }
        self.pos = end;
        Some((tok, start..end))
    }
}

impl Lexer<'_> {
    /// `t.5` is not a number after a word or `)`: it is tuple access (`.` then `5`).
    fn prev_is_word_or_close(&self, i: usize) -> bool {
        i > 0
            && self
                .at(i - 1)
                .is_some_and(|c| is_word(c) || c == b')' || c == b']' || c == b'`' || c == b'"')
    }
}

/// `name` as a ClickHouse identifier: bare when it is a plain word and not a keyword, else
/// backquoted with `\` escapes.
pub fn quote_ident(name: &str) -> Cow<'_, str> {
    let plain = name.as_bytes().first().copied().is_some_and(is_word_start)
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !is_keyword(name);
    if plain {
        return Cow::Borrowed(name);
    }
    let mut out = String::with_capacity(name.len() + 2);
    out.push('`');
    for c in name.chars() {
        if c == '`' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('`');
    Cow::Owned(out)
}

/// `s` as a ClickHouse string literal.
pub fn quote_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for c in s.chars() {
        match c {
            '\'' => out.push_str("\\'"),
            '\\' => out.push_str("\\\\"),
            '\0' => out.push_str("\\0"),
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design
mod tests {
    use super::*;

    fn toks(sql: &str) -> Vec<(Tok, &str)> {
        tokens(sql)
            .filter(|(t, _)| *t != Tok::Space)
            .map(|(t, r)| (t, &sql[r]))
            .collect()
    }

    #[test]
    fn keywords_sorted() {
        assert!(KEYWORDS.windows(2).all(|w| w[0] < w[1]));
        assert!(is_keyword("select") && is_keyword("SeLeCt") && !is_keyword("selector"));
    }

    #[test]
    fn basic() {
        assert_eq!(
            toks("SELECT a, 1.5e-3 FROM t WHERE x = 'it\\'s' AND y != ''''"),
            vec![
                (Tok::Keyword, "SELECT"),
                (Tok::Ident, "a"),
                (Tok::Punct, ","),
                (Tok::Number, "1.5e-3"),
                (Tok::Keyword, "FROM"),
                (Tok::Ident, "t"),
                (Tok::Keyword, "WHERE"),
                (Tok::Ident, "x"),
                (Tok::Op, "="),
                (Tok::String, "'it\\'s'"),
                (Tok::Keyword, "AND"),
                (Tok::Ident, "y"),
                (Tok::Op, "!="),
                (Tok::String, "''''"),
            ]
        );
    }

    #[test]
    fn comments_and_quotes() {
        assert_eq!(
            toks("a -- c;\n# d;\n#!e\n/* x /* y; */ z; */ b `q``;` \"r\\\";\""),
            vec![
                (Tok::Ident, "a"),
                (Tok::Comment, "-- c;"),
                (Tok::Comment, "# d;"),
                (Tok::Comment, "#!e"),
                (Tok::Comment, "/* x /* y; */ z; */"),
                (Tok::Ident, "b"),
                (Tok::QuotedIdent, "`q``;`"),
                (Tok::QuotedIdent, "\"r\\\";\""),
            ]
        );
        assert_eq!(toks("#x")[0], (Tok::Error, "#"));
    }

    #[test]
    fn heredocs_params_numbers() {
        assert_eq!(
            toks("$$a;b$$ $t$x$$y;$t$ {p:String} {'k':1} 0x1F 0b101 1_000 .5 inf t.1"),
            vec![
                (Tok::Heredoc, "$$a;b$$"),
                (Tok::Heredoc, "$t$x$$y;$t$"),
                (Tok::Param, "{p:String}"),
                (Tok::Punct, "{"),
                (Tok::String, "'k'"),
                (Tok::Op, ":"),
                (Tok::Number, "1"),
                (Tok::Punct, "}"),
                (Tok::Number, "0x1F"),
                (Tok::Number, "0b101"),
                (Tok::Number, "1_000"),
                (Tok::Number, ".5"),
                (Tok::Number, "inf"),
                (Tok::Ident, "t"),
                (Tok::Punct, "."),
                (Tok::Number, "1"),
            ]
        );
        assert_eq!(
            toks("a::Int8"),
            vec![(Tok::Ident, "a"), (Tok::Op, "::"), (Tok::Ident, "Int8")]
        );
    }

    #[test]
    fn unterminated_runs_to_end() {
        for sql in [
            "SELECT 'abc; SELECT 2",
            "SELECT /* a /* b */ ; 2",
            "SELECT `x; 2",
            "SELECT 'é\\",
        ] {
            let t: Vec<_> = tokens(sql).collect();
            let last = t.last().unwrap();
            assert_eq!(last.0, Tok::Error, "{sql}");
            assert_eq!(last.1.end, sql.len());
        }
    }

    #[test]
    fn quoting() {
        assert_eq!(quote_ident("visits"), "visits");
        assert_eq!(quote_ident("select"), "`select`");
        assert_eq!(quote_ident("my col`\\"), "`my col\\`\\\\`");
        assert_eq!(quote_ident("1a"), "`1a`");
        assert_eq!(quote_string("it's \\ \0"), "'it\\'s \\\\ \\0'");
        let q = quote_string("a'b");
        assert_eq!(toks(&q), vec![(Tok::String, q.as_str())]);
    }

    proptest::proptest! {
        #[test]
        fn covers_input(s in "\\PC{0,80}") {
            let mut at = 0;
            for (_, r) in tokens(&s) {
                proptest::prop_assert_eq!(r.start, at);
                proptest::prop_assert!(r.end > r.start);
                proptest::prop_assert!(s.is_char_boundary(r.end));
                at = r.end;
            }
            proptest::prop_assert_eq!(at, s.len());
        }
    }
}
