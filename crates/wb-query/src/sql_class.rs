//! The write classifier (WB-049): what a statement does, from its first significant keyword, on
//! top of [`crate::lex`] so strings, quoted identifiers and comments never count.
//!
//! Per statement: skip leading comments and `(`, look through a `WITH …` prefix to the
//! statement keyword at its depth (a `WITH` followed by `INSERT` is a write), then:
//!
//! | Class | First keyword(s) |
//! | --- | --- |
//! | `Read` | `SELECT`, `WITH…SELECT`, `SHOW`, `DESCRIBE`/`DESC`, `EXPLAIN` (any), `EXISTS`, `USE`, `VALUES` |
//! | `Write(Data)` | `INSERT`, `UPDATE`, `DELETE FROM … WHERE …`, `ALTER … UPDATE`, `OPTIMIZE` |
//! | `Write(Ddl)` | `CREATE`, `ALTER` (other), `RENAME`, `EXCHANGE`, `ATTACH`, `MOVE` |
//! | `Destructive` | `DROP`, `TRUNCATE`, `DETACH`, `REPLACE`/`CREATE OR REPLACE`, `ALTER … DELETE / DROP / CLEAR / DETACH / REPLACE …`, `DELETE FROM` without `WHERE` |
//! | `Admin` | `SYSTEM`, `KILL`, `GRANT`, `REVOKE`, `SET`, `BACKUP`, `RESTORE`, `UNDROP` |
//! | `Unknown` | anything else, and any statement that sets `readonly` (`SETTINGS readonly = 0`, `SET readonly = 0`) |
//!
//! Empty input (only comments and whitespace) is `Read`. This is a warning aid, not a security
//! boundary: the server's `readonly=2` is.

use std::ops::Range;

use wb_core::safety::query::{StatementClass, WriteKind};

use crate::lex::{Tok, tokens};
use crate::split::split;

/// One significant token: its kind, text and paren depth.
struct Word<'a> {
    tok: Tok,
    text: &'a str,
    depth: usize,
}

fn significant(sql: &str) -> Vec<Word<'_>> {
    let mut depth = 0usize;
    let mut out = Vec::new();
    for (tok, r) in tokens(sql) {
        if matches!(tok, Tok::Space | Tok::Comment) {
            continue;
        }
        let text = &sql[r];
        if tok == Tok::Semicolon && depth == 0 {
            // One statement: the first one.
            break;
        }
        let close = tok == Tok::Punct && text == ")";
        if close {
            depth = depth.saturating_sub(1);
        }
        out.push(Word { tok, text, depth });
        if tok == Tok::Punct && text == "(" {
            depth += 1;
        }
    }
    out
}

fn is_word(w: &Word<'_>) -> bool {
    matches!(w.tok, Tok::Keyword | Tok::Ident)
}

fn is(w: &Word<'_>, kw: &str) -> bool {
    is_word(w) && w.text.eq_ignore_ascii_case(kw)
}

/// Words that start a statement (what a `WITH …` prefix leads to).
const STATEMENT_WORDS: &[&str] = &[
    "SELECT", "INSERT", "UPDATE", "DELETE", "ALTER", "CREATE", "DROP", "TRUNCATE", "OPTIMIZE",
];

/// Whether any word sets the `readonly` setting (`readonly = …`).
fn overrides_readonly(words: &[Word<'_>]) -> bool {
    words
        .windows(2)
        .any(|w| is(&w[0], "readonly") && w[1].tok == Tok::Op && w[1].text == "=")
}

/// The class of one statement (the first, if `sql` holds several).
pub fn classify(sql: &str) -> StatementClass {
    let words = significant(sql);
    if overrides_readonly(&words) {
        return StatementClass::Unknown;
    }
    // Leading parentheses: `(SELECT 1) UNION ALL (SELECT 2)`.
    let mut i = 0;
    while words
        .get(i)
        .is_some_and(|w| w.tok == Tok::Punct && w.text == "(")
    {
        i += 1;
    }
    let Some(first) = words.get(i) else {
        return if words.is_empty() {
            StatementClass::Read
        } else {
            StatementClass::Unknown
        };
    };
    if !is_word(first) {
        return StatementClass::Unknown;
    }
    if first.text.eq_ignore_ascii_case("WITH") {
        let depth = first.depth;
        let next = words[i + 1..].iter().position(|w| {
            w.depth == depth
                && w.tok == Tok::Keyword
                && STATEMENT_WORDS
                    .iter()
                    .any(|k| w.text.eq_ignore_ascii_case(k))
        });
        return match next {
            Some(j) => by_keyword(&words, i + 1 + j),
            None => StatementClass::Unknown,
        };
    }
    by_keyword(&words, i)
}

/// The class from the statement keyword at `words[at]`.
fn by_keyword(words: &[Word<'_>], at: usize) -> StatementClass {
    use StatementClass::*;
    let w = &words[at];
    let rest = &words[at + 1..];
    let depth = w.depth;
    // A keyword at the statement's own depth, not a function call (`replace(…)`).
    let top = |kw: &str| {
        rest.iter().enumerate().any(|(j, x)| {
            x.depth == depth
                && is(x, kw)
                && !rest
                    .get(j + 1)
                    .is_some_and(|n| n.tok == Tok::Punct && n.text == "(")
        })
    };
    match w.text.to_ascii_uppercase().as_str() {
        "SELECT" | "SHOW" | "DESCRIBE" | "DESC" | "EXPLAIN" | "EXISTS" | "USE" | "VALUES" => Read,
        "INSERT" | "UPDATE" | "OPTIMIZE" => Write(WriteKind::Data),
        "DELETE" if top("WHERE") => Write(WriteKind::Data),
        "DELETE" => Destructive("DELETE without WHERE"),
        "ALTER" => {
            for (kw, label) in [
                ("DELETE", "ALTER … DELETE"),
                ("DROP", "ALTER … DROP"),
                ("CLEAR", "ALTER … CLEAR"),
                ("DETACH", "ALTER … DETACH"),
                ("REPLACE", "ALTER … REPLACE"),
            ] {
                if top(kw) {
                    return Destructive(label);
                }
            }
            if top("UPDATE") {
                Write(WriteKind::Data)
            } else {
                Write(WriteKind::Ddl)
            }
        }
        "CREATE"
            if rest.first().is_some_and(|x| is(x, "OR"))
                && rest.get(1).is_some_and(|x| is(x, "REPLACE")) =>
        {
            Destructive("CREATE OR REPLACE")
        }
        "REPLACE" => Destructive("REPLACE"),
        "CREATE" | "RENAME" | "EXCHANGE" | "ATTACH" | "MOVE" => Write(WriteKind::Ddl),
        "DROP" => Destructive(match rest.first().map(|x| x.text.to_ascii_uppercase()) {
            Some(o) if o == "TABLE" => "DROP TABLE",
            Some(o) if o == "TEMPORARY" => "DROP TABLE",
            Some(o) if o == "DATABASE" => "DROP DATABASE",
            Some(o) if o == "VIEW" => "DROP VIEW",
            Some(o) if o == "DICTIONARY" => "DROP DICTIONARY",
            _ => "DROP",
        }),
        "TRUNCATE" => Destructive("TRUNCATE"),
        "DETACH" => Destructive("DETACH"),
        "SYSTEM" => Admin("SYSTEM"),
        "KILL" => Admin("KILL"),
        "GRANT" => Admin("GRANT"),
        "REVOKE" => Admin("REVOKE"),
        "SET" => Admin("SET"),
        "BACKUP" => Admin("BACKUP"),
        "RESTORE" => Admin("RESTORE"),
        "UNDROP" => Admin("UNDROP"),
        _ => Unknown,
    }
}

/// Every statement of `sql` (split as `clickhouse-client` does), classified, and the most severe
/// of them (`Read` for none).
pub fn classify_all(sql: &str) -> (StatementClass, Vec<StatementClass>) {
    let each: Vec<StatementClass> = split(sql)
        .iter()
        .map(|s| classify(&sql[s.range.clone()]))
        .collect();
    let worst = each.iter().fold(StatementClass::Read, |a, b| a.max(*b));
    (worst, each)
}

/// The most severe class over `ranges` of `text` (a run's planned statements), with the range
/// it came from (the first on a tie).
pub fn classify_ranges(
    text: &str,
    ranges: &[Range<usize>],
) -> (StatementClass, Option<Range<usize>>) {
    let mut worst = (StatementClass::Read, None);
    for r in ranges {
        let c = text
            .get(r.clone())
            .map_or(StatementClass::Unknown, classify);
        if worst.1.is_none() || c.severity() > worst.0.severity() {
            worst = (c, Some(r.clone()));
        }
    }
    worst
}

/// The statement's leading keyword, upper-cased (`"INSERT"`), for messages; `None` when it does
/// not start with a word.
pub fn verb(sql: &str) -> Option<String> {
    significant(sql)
        .into_iter()
        .find(|w| !(w.tok == Tok::Punct && w.text == "("))
        .filter(is_word)
        .map(|w| w.text.to_ascii_uppercase())
}

#[cfg(test)]
#[path = "sql_class_tests.rs"]
mod tests;
