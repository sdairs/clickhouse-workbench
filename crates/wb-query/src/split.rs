//! The statement splitter: cut a buffer into statements at top-level `;`, the way
//! `clickhouse-client --multiquery` does, on top of [`crate::lex`].
//!
//! `INSERT … FORMAT <name>` with inline data owns the rest of the buffer as its data (a later
//! `; SELECT` becomes data, as in the client). Each [`Statement`]'s range is trimmed: leading
//! comments and whitespace and the trailing `;` are excluded.

use std::ops::Range;

use crate::lex::{Tok, tokens};

/// One statement of a buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Statement {
    /// Byte range in the buffer.
    pub range: Range<usize>,
    pub kind: StatementKind,
    /// An explicit top-level `FORMAT <name>`, if any.
    pub format: Option<String>,
    /// `INSERT … FORMAT <name>` followed by data to the end of the buffer.
    pub inline_data: bool,
}

/// A statement's first keyword (looking through leading `(` and `WITH … SELECT`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StatementKind {
    Select,
    Insert,
    Create,
    Alter,
    Drop,
    Truncate,
    Rename,
    Exchange,
    Attach,
    Detach,
    Optimize,
    Delete,
    Update,
    Set,
    Use,
    Show,
    Describe,
    Exists,
    Explain,
    System,
    Kill,
    Grant,
    Revoke,
    Check,
    Other,
}

impl StatementKind {
    fn from_word(w: &str) -> StatementKind {
        use StatementKind::*;
        match w.to_ascii_uppercase().as_str() {
            "SELECT" => Select,
            "INSERT" => Insert,
            "CREATE" | "REPLACE" => Create,
            "ALTER" => Alter,
            "DROP" => Drop,
            "TRUNCATE" => Truncate,
            "RENAME" => Rename,
            "EXCHANGE" => Exchange,
            "ATTACH" => Attach,
            "DETACH" => Detach,
            "OPTIMIZE" => Optimize,
            "DELETE" => Delete,
            "UPDATE" => Update,
            "SET" => Set,
            "USE" => Use,
            "SHOW" => Show,
            "DESCRIBE" | "DESC" => Describe,
            "EXISTS" => Exists,
            "EXPLAIN" => Explain,
            "SYSTEM" => System,
            "KILL" => Kill,
            "GRANT" => Grant,
            "REVOKE" => Revoke,
            "CHECK" => Check,
            _ => Other,
        }
    }

    /// Whether the statement returns a result set. Unknown statements are assumed to (so they
    /// are never buffered server-side with `wait_end_of_query`).
    pub fn returns_rows(self) -> bool {
        use StatementKind::*;
        matches!(
            self,
            Select | Show | Describe | Exists | Explain | Check | Kill | Other
        )
    }

    /// Whether the statement changes the catalog (the schema browser refreshes after it).
    pub fn changes_schema(self) -> bool {
        use StatementKind::*;
        matches!(
            self,
            Create | Alter | Drop | Rename | Exchange | Attach | Detach
        )
    }

    /// Whether the statement may write (data, schema, grants or server state). Unknown
    /// statements are assumed to, for prod safety.
    pub fn writes(self) -> bool {
        use StatementKind::*;
        !matches!(
            self,
            Select | Set | Use | Show | Describe | Exists | Explain | Check
        )
    }
}

fn is_word(t: Tok) -> bool {
    matches!(t, Tok::Keyword | Tok::Ident)
}

/// Format names that lex as keywords.
fn is_format_name(t: Tok, text: &str) -> bool {
    t == Tok::Ident
        || (t == Tok::Keyword
            && ["VALUES", "NULL"]
                .iter()
                .any(|k| text.eq_ignore_ascii_case(k)))
}

#[derive(Default)]
struct Builder {
    start: Option<usize>,
    end: usize,
    depth: usize,
    kind: Option<StatementKind>,
    /// Inside `WITH …`: the depth its statement keyword appears at.
    with_depth: Option<usize>,
    /// The previous significant token, for `FORMAT` detection.
    prev: Option<(Tok, Range<usize>)>,
    /// A top-level `FORMAT` was just seen.
    after_format: bool,
    format: Option<String>,
    /// A top-level SELECT/WITH followed the INSERT (so FORMAT is not inline data).
    insert_select: bool,
}

impl Builder {
    fn finish(self) -> Option<Statement> {
        let start = self.start?;
        Some(Statement {
            range: start..self.end,
            kind: self.kind.unwrap_or(StatementKind::Other),
            format: self.format,
            inline_data: false,
        })
    }
}

/// Split a buffer into statements. Never panics; ranges are in order and do not overlap.
pub fn split(sql: &str) -> Vec<Statement> {
    let mut out = Vec::new();
    let mut b = Builder::default();
    for (tok, r) in tokens(sql) {
        let text = &sql[r.clone()];
        match tok {
            Tok::Space | Tok::Comment => continue,
            Tok::Semicolon if b.depth == 0 => {
                out.extend(std::mem::take(&mut b).finish());
                continue;
            }
            _ => {}
        }
        if b.start.is_none() {
            b.start = Some(r.start);
        }
        b.end = r.end;

        // Statement kind: the first word, through leading `(` and `WITH …`.
        if b.kind.is_none() && is_word(tok) {
            let k = StatementKind::from_word(text);
            if text.eq_ignore_ascii_case("WITH") && b.with_depth.is_none() {
                b.with_depth = Some(b.depth);
            } else if let Some(d) = b.with_depth {
                if d == b.depth && k != StatementKind::Other {
                    b.kind = Some(k);
                }
            } else {
                b.kind = Some(k);
            }
        }

        let top = b.depth == 0;
        if b.after_format {
            b.after_format = false;
            if is_format_name(tok, text) {
                b.format = Some(text.to_string());
                if b.kind == Some(StatementKind::Insert) && !b.insert_select {
                    let end = sql.trim_end().len().max(b.end);
                    out.push(Statement {
                        range: b.start.unwrap_or(r.start)..end,
                        kind: StatementKind::Insert,
                        format: b.format,
                        inline_data: true,
                    });
                    return out;
                }
            }
        }
        if top && tok == Tok::Keyword {
            if text.eq_ignore_ascii_case("FORMAT") {
                let after_dot_or_as = b.prev.as_ref().is_some_and(|(pt, pr)| {
                    let p = &sql[pr.clone()];
                    p == "." || (*pt == Tok::Keyword && p.eq_ignore_ascii_case("AS"))
                });
                b.after_format = !after_dot_or_as;
            } else if b.kind == Some(StatementKind::Insert)
                && (text.eq_ignore_ascii_case("SELECT") || text.eq_ignore_ascii_case("WITH"))
            {
                b.insert_select = true;
            }
        }
        if tok == Tok::Punct {
            match text {
                "(" | "[" | "{" => b.depth += 1,
                ")" | "]" | "}" => b.depth = b.depth.saturating_sub(1),
                _ => {}
            }
        }
        b.prev = Some((tok, r));
    }
    out.extend(b.finish());
    out
}

fn line_of(sql: &str, at: usize) -> usize {
    let at = at.min(sql.len());
    sql.as_bytes()[..at].iter().filter(|&&b| b == b'\n').count()
}

/// The statement to run for a caret at byte `caret` of `sql`: the one containing it (ends
/// inclusive); else one ending on the caret's line; else the next one below; else the last one
/// above.
pub fn statement_at(sql: &str, stmts: &[Statement], caret: usize) -> Option<usize> {
    if let Some(i) = stmts
        .iter()
        .position(|s| s.range.start <= caret && caret <= s.range.end)
    {
        return Some(i);
    }
    let line = line_of(sql, caret);
    if let Some(i) = stmts
        .iter()
        .rposition(|s| s.range.end <= caret && line_of(sql, s.range.end) == line)
    {
        return Some(i);
    }
    if let Some(i) = stmts.iter().position(|s| s.range.start > caret) {
        return Some(i);
    }
    stmts.len().checked_sub(1)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design
mod tests {
    use super::*;

    fn texts(sql: &str) -> Vec<&str> {
        split(sql).into_iter().map(|s| &sql[s.range]).collect()
    }

    #[test]
    fn basic_and_trimming() {
        assert_eq!(
            texts("  -- lead\n SELECT 1 ;\n/* c */ SELECT 2;;  \n"),
            vec!["SELECT 1", "SELECT 2"]
        );
        assert_eq!(texts(""), Vec::<&str>::new());
        assert_eq!(texts(" ; -- only\n ;"), Vec::<&str>::new());
    }

    #[test]
    fn semicolons_inside_tokens() {
        assert_eq!(
            texts(
                "SELECT ';', `a;b`, \"c;d\" # x;\n, 1; SELECT /* /* ; */ ; */ 2; SELECT $$;$$, $t$;$t$, 'it\\'s;'"
            ),
            vec![
                "SELECT ';', `a;b`, \"c;d\" # x;\n, 1",
                "SELECT /* /* ; */ ; */ 2",
                "SELECT $$;$$, $t$;$t$, 'it\\'s;'"
            ]
        );
        assert_eq!(
            texts("SELECT {p:String}; SELECT 2"),
            vec!["SELECT {p:String}", "SELECT 2"]
        );
        assert_eq!(
            texts("SELECT 'abc; SELECT 2"),
            vec!["SELECT 'abc; SELECT 2"]
        );
    }

    #[test]
    fn inline_insert_data() {
        let sql = "SELECT 1;\nINSERT INTO t FORMAT CSV\n1,\"a;b\"\n2,x; SELECT 3\n";
        let s = split(sql);
        assert_eq!(s.len(), 2);
        assert_eq!(
            &sql[s[1].range.clone()],
            "INSERT INTO t FORMAT CSV\n1,\"a;b\"\n2,x; SELECT 3"
        );
        assert!(s[1].inline_data);
        assert_eq!(s[1].format.as_deref(), Some("CSV"));
        assert_eq!(s[1].kind, StatementKind::Insert);
        let s = split("INSERT INTO t SELECT * FROM u FORMAT Null; SELECT 1");
        assert_eq!(s.len(), 2);
        assert!(!s[0].inline_data);
        let s = split("INSERT INTO t VALUES (1), (2); SELECT 1");
        assert_eq!(s.len(), 2);
        assert!(!s[0].inline_data);
        assert!(split("insert into t format Values (1); select 2")[0].inline_data);
    }

    #[test]
    fn kinds_and_formats() {
        let k = |sql: &str| split(sql)[0].kind;
        assert_eq!(k("select 1"), StatementKind::Select);
        assert_eq!(k("((SELECT 1))"), StatementKind::Select);
        assert_eq!(
            k("WITH x AS (SELECT 1) SELECT * FROM x"),
            StatementKind::Select
        );
        assert_eq!(k("WITH 1 AS a SELECT a"), StatementKind::Select);
        assert_eq!(k("desc t"), StatementKind::Describe);
        assert_eq!(k("REPLACE TABLE t AS u"), StatementKind::Create);
        assert_eq!(k("-- c\nSET a = 1"), StatementKind::Set);
        assert_eq!(k("BACKUP TABLE t TO Disk('d', 'x')"), StatementKind::Other);
        let f = |sql: &str| split(sql)[0].format.clone();
        assert_eq!(f("SELECT 1 FORMAT CSV"), Some("CSV".into()));
        assert_eq!(
            f("SELECT 1 FORMAT JSONEachRow SETTINGS a = 1"),
            Some("JSONEachRow".into())
        );
        assert_eq!(f("SELECT format FROM t"), None);
        assert_eq!(f("SELECT t.format, x AS format FROM t"), None);
        assert_eq!(f("SELECT (SELECT 1 FORMAT CSV)"), None);
        assert!(StatementKind::Select.returns_rows() && !StatementKind::Insert.returns_rows());
        assert!(StatementKind::Alter.changes_schema() && StatementKind::Alter.writes());
        assert!(!StatementKind::Set.writes() && StatementKind::Other.writes());
    }

    #[test]
    fn caret() {
        let sql = "SELECT 1;\n\nSELECT 2; SELECT 3;\n\n\nSELECT 4";
        let s = split(sql);
        assert_eq!(s.len(), 4);
        assert_eq!(statement_at(sql, &s, 3), Some(0));
        assert_eq!(statement_at(sql, &s, 8), Some(0)); // end of `SELECT 1`
        assert_eq!(statement_at(sql, &s, 9), Some(0)); // after `;`, same line
        assert_eq!(statement_at(sql, &s, 10), Some(1)); // blank line: the next one below
        assert_eq!(statement_at(sql, &s, 30), Some(2)); // after `SELECT 3;`
        assert_eq!(statement_at(sql, &s, sql.len()), Some(3));
        assert_eq!(
            statement_at("SELECT 1;\n\n", &split("SELECT 1;\n\n"), 11),
            Some(0)
        );
        assert_eq!(statement_at("", &[], 0), None);
    }

    proptest::proptest! {
        #[test]
        fn split_properties(s in "(SELECT|INSERT INTO t|FORMAT|CSV|WITH|[a-z]{1,3}|[0-9]|[ \n;;,()'\"`#!$*/{}:-]|--|/\\*|\\*/|\\$\\$|é){0,40}") {
            let stmts = split(&s);
            let mut last = 0;
            for st in &stmts {
                proptest::prop_assert!(st.range.start >= last);
                proptest::prop_assert!(st.range.end > st.range.start);
                proptest::prop_assert!(s.is_char_boundary(st.range.start) && s.is_char_boundary(st.range.end));
                last = st.range.end;
            }
            let texts: Vec<&str> = stmts.iter().map(|st| &s[st.range.clone()]).collect();
            let joined = texts.join(";");
            let again: Vec<String> = split(&joined).iter().map(|st| joined[st.range.clone()].to_string()).collect();
            proptest::prop_assert_eq!(again, texts);
            let again_kinds: Vec<_> = split(&joined).iter().map(|st| (st.kind, st.inline_data)).collect();
            let kinds: Vec<_> = stmts.iter().map(|st| (st.kind, st.inline_data)).collect();
            proptest::prop_assert_eq!(again_kinds, kinds);
        }

        #[test]
        fn never_panics(s in "\\PC{0,100}", caret in 0usize..120) {
            let stmts = split(&s);
            let _ = statement_at(&s, &stmts, caret);
        }
    }
}
