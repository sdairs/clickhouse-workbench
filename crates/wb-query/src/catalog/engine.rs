//! Engine classification: which group an object belongs in and the short badge the schema tree
//! shows (WB-029 "Tree shape and ids").
//!
//! | Engine | Kind | Badge |
//! | --- | --- | --- |
//! | `View` | view | `V` |
//! | `MaterializedView` | materialized view | `MV`, `RMV` when its create query has `REFRESH EVERY\|AFTER` |
//! | `Dictionary` | dictionary | `D` |
//! | `MergeTree` family (`Replicated…`/`Shared…` stripped) | table | `MT`, `RMT`, `SMT`, `AMT`, `CMT`, `VCMT` |
//! | `Distributed`, `Kafka`, `S3Queue`, `Memory`, `Log` family, `Null`, `Buffer` | table | `Dist`, `Kafka`, `S3Q`, `Mem`, `Log`, `Null`, `Buf` |
//! | `System…` (the `system` database's own tables) | table | `Sys` |
//! | anything else (integration engines) | table | `Ext` |

use crate::lex::{Tok, tokens};

use super::ObjectKind;

/// The kind and badge of an object with this `engine`. `create_query` is only read for a
/// materialized view, to tell a refreshable one (`RMV`) apart.
pub fn classify_engine(engine: &str, create_query: Option<&str>) -> (ObjectKind, &'static str) {
    match engine {
        "View" | "LiveView" | "WindowView" => return (ObjectKind::View, "V"),
        "MaterializedView" => {
            let rmv = create_query.is_some_and(is_refreshable);
            return (ObjectKind::MaterializedView, if rmv { "RMV" } else { "MV" });
        }
        "Dictionary" => return (ObjectKind::Dictionary, "D"),
        _ => {}
    }
    (ObjectKind::Table, table_badge(engine))
}

/// `engine` with a `Replicated` or `Shared` prefix removed (shown in full in the inspector).
pub fn base_engine(engine: &str) -> &str {
    ["Replicated", "Shared"]
        .iter()
        .find_map(|p| {
            engine
                .strip_prefix(p)
                .filter(|rest| rest.ends_with("MergeTree"))
        })
        .unwrap_or(engine)
}

fn table_badge(engine: &str) -> &'static str {
    match base_engine(engine) {
        "MergeTree" => "MT",
        "ReplacingMergeTree" => "RMT",
        "SummingMergeTree" => "SMT",
        "AggregatingMergeTree" => "AMT",
        "CollapsingMergeTree" => "CMT",
        "VersionedCollapsingMergeTree" => "VCMT",
        e if e.ends_with("MergeTree") => "MT",
        "Distributed" => "Dist",
        "Kafka" => "Kafka",
        "S3Queue" | "AzureQueue" => "S3Q",
        "Memory" => "Mem",
        "Log" | "TinyLog" | "StripeLog" => "Log",
        "Null" => "Null",
        "Buffer" => "Buf",
        e if e.starts_with("System") => "Sys",
        _ => "Ext",
    }
}

/// Whether a materialized view's create query has a `REFRESH EVERY|AFTER` clause before its
/// `SELECT` (strings, comments and quoted names are skipped by the lexer).
fn is_refreshable(sql: &str) -> bool {
    let mut words = tokens(sql)
        .filter(|(t, _)| matches!(t, Tok::Keyword | Tok::Ident))
        .map(|(_, r)| &sql[r]);
    while let Some(w) = words.next() {
        if w.eq_ignore_ascii_case("SELECT") || w.eq_ignore_ascii_case("WITH") {
            return false;
        }
        if w.eq_ignore_ascii_case("REFRESH")
            && words
                .next()
                .is_some_and(|n| n.eq_ignore_ascii_case("EVERY") || n.eq_ignore_ascii_case("AFTER"))
        {
            return true;
        }
    }
    false
}

/// The `TO db.table` target of a materialized view's create query, when it has one.
pub fn mv_target(sql: &str, own_db: &str) -> Option<(String, String)> {
    let toks: Vec<(Tok, &str)> = tokens(sql)
        .filter(|(t, _)| !matches!(t, Tok::Space | Tok::Comment))
        .map(|(t, r)| (t, &sql[r]))
        .collect();
    let unquote = |(t, w): (Tok, &str)| -> Option<String> {
        match t {
            Tok::Ident | Tok::Keyword => Some(w.to_owned()),
            Tok::QuotedIdent if w.len() >= 2 => Some(unescape(&w[1..w.len() - 1])),
            _ => None,
        }
    };
    for (i, (t, w)) in toks.iter().enumerate() {
        if *t == Tok::Keyword && (w.eq_ignore_ascii_case("SELECT") || w.eq_ignore_ascii_case("AS"))
        {
            return None;
        }
        if matches!(t, Tok::Keyword | Tok::Ident) && w.eq_ignore_ascii_case("TO") {
            let first = unquote(*toks.get(i + 1)?)?;
            if toks.get(i + 2).is_some_and(|(_, w)| *w == ".") {
                let second = unquote(*toks.get(i + 3)?)?;
                return Some((first, second));
            }
            return Some((own_db.to_owned(), first));
        }
    }
    None
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(n) = chars.next() {
                out.push(n);
            }
        } else {
            out.push(c);
        }
    }
    out
}
