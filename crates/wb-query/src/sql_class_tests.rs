use proptest::prelude::*;
use wb_core::safety::query::{StatementClass, WriteKind};

use super::*;

use StatementClass::*;
const DATA: StatementClass = Write(WriteKind::Data);
const DDL: StatementClass = Write(WriteKind::Ddl);

fn check(cases: &[(&str, StatementClass)]) {
    for (sql, want) in cases {
        assert_eq!(classify(sql), *want, "{sql:?}");
    }
}

#[test]
fn read_row() {
    check(&[
        ("SELECT 1", Read),
        ("select count() from t", Read),
        ("WITH x AS (SELECT 1) SELECT * FROM x", Read),
        ("WITH 1 AS a SELECT a", Read),
        ("SHOW TABLES", Read),
        ("DESCRIBE TABLE t", Read),
        ("desc t", Read),
        ("EXPLAIN SELECT 1", Read),
        ("EXPLAIN PIPELINE INSERT INTO t SELECT 1", Read),
        ("EXISTS TABLE t", Read),
        ("USE analytics", Read),
        ("VALUES (1, 2)", Read),
        ("(SELECT 1) UNION ALL (SELECT 2)", Read),
    ]);
}

#[test]
fn data_write_row() {
    check(&[
        ("INSERT INTO t VALUES (1)", DATA),
        ("insert into t select * from s", DATA),
        ("UPDATE t SET x = 1 WHERE id = 2", DATA),
        ("DELETE FROM t WHERE id = 1", DATA),
        ("ALTER TABLE t UPDATE x = 1 WHERE id IN (SELECT 1)", DATA),
        ("OPTIMIZE TABLE t FINAL", DATA),
    ]);
}

#[test]
fn ddl_row() {
    check(&[
        ("CREATE TABLE t (x UInt8) ENGINE = Memory", DDL),
        ("ALTER TABLE t ADD COLUMN y String", DDL),
        // `replace(…)` is a function here, not ALTER … REPLACE.
        (
            "ALTER TABLE t MODIFY COLUMN y String DEFAULT replace(z, 'a', 'b')",
            DDL,
        ),
        ("RENAME TABLE a TO b", DDL),
        ("EXCHANGE TABLES a AND b", DDL),
        ("ATTACH TABLE t", DDL),
        ("MOVE USER u TO disk", DDL),
    ]);
}

#[test]
fn destructive_row() {
    check(&[
        ("DROP TABLE events_old", Destructive("DROP TABLE")),
        ("drop table if exists t", Destructive("DROP TABLE")),
        ("DROP TEMPORARY TABLE t", Destructive("DROP TABLE")),
        ("DROP DATABASE d", Destructive("DROP DATABASE")),
        ("DROP VIEW v", Destructive("DROP VIEW")),
        ("DROP DICTIONARY g", Destructive("DROP DICTIONARY")),
        ("DROP USER u", Destructive("DROP")),
        ("TRUNCATE TABLE t", Destructive("TRUNCATE")),
        ("DETACH TABLE t", Destructive("DETACH")),
        (
            "ALTER TABLE t DELETE WHERE x = 1",
            Destructive("ALTER … DELETE"),
        ),
        ("ALTER TABLE t DROP COLUMN c", Destructive("ALTER … DROP")),
        (
            "ALTER TABLE t CLEAR COLUMN c IN PARTITION 1",
            Destructive("ALTER … CLEAR"),
        ),
        (
            "ALTER TABLE t DETACH PARTITION 1",
            Destructive("ALTER … DETACH"),
        ),
        (
            "ALTER TABLE t REPLACE PARTITION 1 FROM s",
            Destructive("ALTER … REPLACE"),
        ),
        ("DELETE FROM t", Destructive("DELETE without WHERE")),
        // A WHERE inside a subquery doesn't scope the DELETE.
        (
            "DELETE FROM t SETTINGS x = (SELECT 1 WHERE 1)",
            Destructive("DELETE without WHERE"),
        ),
        (
            "CREATE OR REPLACE TABLE t (x UInt8) ENGINE = Memory",
            Destructive("CREATE OR REPLACE"),
        ),
        (
            "REPLACE TABLE t (x UInt8) ENGINE = Memory",
            Destructive("REPLACE"),
        ),
    ]);
}

#[test]
fn admin_row() {
    check(&[
        ("SYSTEM FLUSH LOGS", Admin("SYSTEM")),
        ("KILL QUERY WHERE query_id = 'x'", Admin("KILL")),
        ("GRANT SELECT ON *.* TO u", Admin("GRANT")),
        ("REVOKE SELECT ON *.* FROM u", Admin("REVOKE")),
        ("SET max_threads = 1", Admin("SET")),
        ("BACKUP TABLE t TO Disk('b', 'x')", Admin("BACKUP")),
        ("RESTORE TABLE t FROM Disk('b', 'x')", Admin("RESTORE")),
        ("UNDROP TABLE t", Admin("UNDROP")),
    ]);
}

#[test]
fn unknown_row_and_readonly_overrides() {
    check(&[
        ("CHECK TABLE t", Unknown),
        ("frobnicate", Unknown),
        ("42", Unknown),
        ("SELECT 1 SETTINGS readonly = 0", Unknown),
        ("SELECT 1 settings READONLY=0", Unknown),
        ("SET readonly = 0", Unknown),
        // `readonly` as a string or a quoted name is no override.
        ("SELECT getSetting('readonly')", Read),
        ("SELECT `readonly` FROM t", Read),
    ]);
}

#[test]
fn with_insert_is_a_write() {
    check(&[
        ("WITH x AS (SELECT 1) INSERT INTO t SELECT * FROM x", DATA),
        (
            "WITH (SELECT max(id) FROM s) AS m DELETE FROM t",
            Destructive("DELETE without WHERE"),
        ),
        ("WITH 1 AS x", Unknown),
    ]);
}

#[test]
fn keywords_in_strings_comments_and_backticks_are_ignored() {
    check(&[
        ("SELECT 'DROP TABLE t'", Read),
        ("SELECT \"DROP\" FROM t", Read),
        ("SELECT `drop` FROM t", Read),
        ("-- DROP TABLE t\nSELECT 1", Read),
        ("/* INSERT INTO t */ SELECT 1", Read),
        ("/* nested /* DROP */ */ SELECT 1", Read),
        ("# DROP TABLE t\nSELECT 1", Read),
        ("SELECT $$DELETE FROM t$$", Read),
        ("-- SELECT 1\nDROP TABLE t", Destructive("DROP TABLE")),
        ("ALTER TABLE t MODIFY COMMENT 'DELETE everything'", DDL),
    ]);
}

#[test]
fn empty_is_read() {
    check(&[
        ("", Read),
        ("   \n\t", Read),
        ("-- just a comment\n", Read),
        ("/* x */", Read),
    ]);
}

#[test]
fn classify_takes_the_first_statement_and_classify_all_the_worst() {
    assert_eq!(classify("SELECT 1; DROP TABLE t"), Read);
    let (worst, each) = classify_all("SELECT 1;\nINSERT INTO t VALUES (1);\nDROP TABLE t;\n");
    assert_eq!(worst, Destructive("DROP TABLE"));
    assert_eq!(each, [Read, DATA, Destructive("DROP TABLE")]);
    assert_eq!(classify_all("").0, Read);
    assert_eq!(classify_all("SELECT 1; SHOW TABLES").0, Read);
}

#[test]
fn classify_ranges_names_the_worst_statement() {
    let text = "SELECT 1;\nTRUNCATE TABLE t;\nINSERT INTO t VALUES (1)";
    let ranges: Vec<_> = split(text).into_iter().map(|s| s.range).collect();
    let (c, r) = classify_ranges(text, &ranges);
    assert_eq!(c, Destructive("TRUNCATE"));
    assert_eq!(r.map(|r| &text[r]), Some("TRUNCATE TABLE t"));
    assert_eq!(classify_ranges(text, &[]), (Read, None));
}

#[test]
fn verb_names_the_leading_keyword() {
    assert_eq!(
        verb("-- x\n insert into t values (1)").as_deref(),
        Some("INSERT")
    );
    assert_eq!(verb("(SELECT 1)").as_deref(), Some("SELECT"));
    assert_eq!(verb("42"), None);
    assert_eq!(verb(""), None);
}

const WRITE_WORDS: &[&str] = &[
    "INSERT", "UPDATE", "DELETE", "ALTER", "OPTIMIZE", "CREATE", "RENAME", "EXCHANGE", "ATTACH",
    "MOVE", "DROP", "TRUNCATE", "DETACH", "REPLACE", "SYSTEM", "KILL", "GRANT", "REVOKE", "SET",
    "BACKUP", "RESTORE", "UNDROP",
];

fn leading() -> impl Strategy<Value = String> {
    let piece = prop_oneof![
        "[ \t\r\n]{1,4}",
        "--[^\n]{0,12}\n",
        "# [^\n]{0,12}\n",
        "/\\*[^*/]{0,12}\\*/",
    ];
    proptest::collection::vec(piece, 0..5).prop_map(|v| v.concat())
}

fn mixed_case(word: &str, mask: u32) -> String {
    word.chars()
        .enumerate()
        .map(|(i, c)| {
            if mask & (1 << (i % 32)) != 0 {
                c.to_ascii_lowercase()
            } else {
                c
            }
        })
        .collect()
}

proptest! {
    #[test]
    fn classify_never_panics(sql in "\\PC{0,80}") {
        let _ = classify(&sql);
        let _ = classify_all(&sql);
        let _ = verb(&sql);
    }

    #[test]
    fn a_leading_write_keyword_is_never_read(
        lead in leading(),
        word in proptest::sample::select(WRITE_WORDS),
        mask in any::<u32>(),
        sep in "[ \t\n(]",
        rest in "\\PC{0,40}",
    ) {
        let sql = format!("{lead}{}{sep}{rest}", mixed_case(word, mask));
        prop_assert_ne!(classify(&sql), Read, "{:?}", sql);
    }
}
