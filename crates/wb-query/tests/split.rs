//! The splitter's acceptance cases (WB-024-a), one per lexical feature that can hide a `;`.

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design

use wb_query::split::{StatementKind, split, statement_at};

fn texts(sql: &str) -> Vec<&str> {
    split(sql).into_iter().map(|s| &sql[s.range]).collect()
}

#[test]
fn acceptance_cases() {
    let cases: &[(&str, &[&str])] = &[
        ("SELECT 1 # a; b\n; SELECT 2", &["SELECT 1", "SELECT 2"]),
        ("SELECT 1 #! a; b\n; SELECT 2", &["SELECT 1", "SELECT 2"]),
        (
            "SELECT /* a /* ; */ ; */ 1; SELECT 2",
            &["SELECT /* a /* ; */ ; */ 1", "SELECT 2"],
        ),
        (
            "SELECT $$;$$; SELECT $q$ $$; $q$",
            &["SELECT $$;$$", "SELECT $q$ $$; $q$"],
        ),
        (
            "SELECT 'it\\'s; x'; SELECT ''';'",
            &["SELECT 'it\\'s; x'", "SELECT ''';'"],
        ),
        (
            "SELECT `a;b` FROM `t``;`; SELECT 2",
            &["SELECT `a;b` FROM `t``;`", "SELECT 2"],
        ),
        (
            "SELECT {p:String}; SELECT {q: Array(UInt8)}",
            &["SELECT {p:String}", "SELECT {q: Array(UInt8)}"],
        ),
        (
            "SELECT 'never closed; SELECT 2",
            &["SELECT 'never closed; SELECT 2"],
        ),
        ("SELECT 1 -- trailing; comment", &["SELECT 1"]),
    ];
    for (sql, want) in cases {
        assert_eq!(texts(sql), *want, "{sql}");
    }
}

#[test]
fn insert_format_csv_owns_the_rest() {
    let sql = "INSERT INTO t FORMAT CSV\n1,a\n2,b; SELECT 1\n";
    let s = split(sql);
    assert_eq!(s.len(), 1);
    assert!(s[0].inline_data);
    assert_eq!(s[0].kind, StatementKind::Insert);
    assert_eq!(s[0].format.as_deref(), Some("CSV"));
    assert_eq!(&sql[s[0].range.clone()], sql.trim_end());
}

#[test]
fn caret_picks_a_statement() {
    let sql = "SELECT 1;\nSELECT 2;\n\nSELECT 3";
    let s = split(sql);
    assert_eq!(statement_at(sql, &s, 0), Some(0));
    assert_eq!(statement_at(sql, &s, 12), Some(1));
    assert_eq!(statement_at(sql, &s, 19), Some(1)); // after `SELECT 2;`, same line
    assert_eq!(statement_at(sql, &s, 20), Some(2)); // blank line: the next one below
    assert_eq!(statement_at(sql, &s, sql.len()), Some(2));
}
