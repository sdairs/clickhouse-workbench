//! ClickHouse SQL highlighting (WB-025): WB-024's `lex::tokens` mapped to `rune_kit::syntax`
//! kinds, so `#` comments, nested comments, heredocs, `{p:Type}` and ClickHouse keywords colour
//! as ClickHouse reads them (the kit's built-in `sql` scanner is generic SQL).
//!
//! - Keyword, String (quoted strings and heredocs), Number, Comment, Property (`{p:Type}`),
//!   Punctuation (operators, brackets, `;`).
//! - Type: the type after `::` or inside `CAST(… AS T)`, and the type names nested in its
//!   parentheses (`::Nullable(String)`).
//! - Function: an identifier followed by `(`.
//!
//! Output goes through a keyed [`Highlighter`], so it is cached per text; Rune's highlighter
//! colours a text's first 32 KiB (cut at a line end) and draws the rest plain.

use rune::Span;
use rune_kit::Kit;
use rune_kit::syntax::{Highlight, Highlighter, Paint, Syntax, SyntaxTheme};
use wb_query::lex::{Tok, tokens};

/// The cache key of this highlighter's output.
const KEY: &str = "clickhouse-sql";

/// `sql`'s highlights, uncached, in order and not overlapping.
pub fn ranges(sql: &str) -> Vec<Highlight> {
    let toks: Vec<(Tok, std::ops::Range<usize>)> = tokens(sql).collect();
    let mut out = Vec::with_capacity(toks.len());
    // Open parentheses: whether each one opened a `CAST(`, and whether it is inside a type.
    let mut parens: Vec<(bool, bool)> = Vec::new();
    // The next word is a type name (after `::` or `CAST(… AS`).
    let mut type_next = false;
    let next_solid = |i: usize| {
        toks[i + 1..]
            .iter()
            .find(|(t, _)| !matches!(t, Tok::Space | Tok::Comment))
            .map(|(t, r)| (*t, &sql[r.clone()]))
    };
    let mut prev_word: Option<&str> = None;
    for (i, (tok, r)) in toks.iter().enumerate() {
        let text = &sql[r.clone()];
        let in_type = parens.last().is_some_and(|p| p.1);
        let kind = match tok {
            Tok::Keyword | Tok::Ident if type_next || in_type => {
                type_next = false;
                Some(Syntax::Type)
            }
            Tok::Keyword => {
                if text.eq_ignore_ascii_case("AS") && parens.last().is_some_and(|p| p.0) {
                    type_next = true;
                }
                Some(Syntax::Keyword)
            }
            Tok::Ident => match next_solid(i) {
                Some((Tok::Punct, "(")) => Some(Syntax::Function),
                _ => None,
            },
            Tok::String | Tok::Heredoc => Some(Syntax::String),
            Tok::Number => Some(Syntax::Number),
            Tok::Comment => Some(Syntax::Comment),
            Tok::Param => Some(Syntax::Property),
            Tok::Op => {
                if text == "::" {
                    type_next = true;
                }
                Some(Syntax::Punctuation)
            }
            Tok::Punct | Tok::Semicolon => {
                match text {
                    "(" => {
                        let cast = prev_word.is_some_and(|w| w.eq_ignore_ascii_case("CAST"));
                        // A type's own parentheses keep the type going: `DateTime64(3)`.
                        let typed = out.last().is_some_and(|(pr, p): &Highlight| {
                            *p == Paint::Kind(Syntax::Type) && pr.end == r.start
                        }) || in_type;
                        parens.push((cast, typed));
                    }
                    ")" => {
                        parens.pop();
                    }
                    _ => {}
                }
                Some(Syntax::Punctuation)
            }
            // An unterminated string or comment runs to the end of the text.
            Tok::Error if text.starts_with(['\'', '"', '`']) => Some(Syntax::String),
            Tok::Error if text.starts_with("/*") => Some(Syntax::Comment),
            Tok::QuotedIdent | Tok::Space | Tok::Error => None,
        };
        if !matches!(tok, Tok::Space | Tok::Comment) {
            prev_word = matches!(tok, Tok::Keyword | Tok::Ident).then_some(text);
        }
        if let Some(k) = kind {
            out.push((r.clone(), Paint::Kind(k)));
        }
    }
    out
}

/// The cached highlighter.
pub fn highlighter() -> Highlighter {
    Highlighter::new(|_lang, code| ranges(code)).key(KEY)
}

/// Colour spans for read-only SQL anywhere in the app (DDL views, history).
#[allow(
    dead_code,
    reason = "read-only SQL views (WB-029's DDL, WB-028's history) call it"
)]
pub fn spans(text: &str, k: &Kit) -> Vec<Span> {
    let found = highlighter().highlight(None, text);
    SyntaxTheme::from_kit(k).spans(&found, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `(text, kind)` of every highlighted range.
    fn golden(sql: &str) -> Vec<(&str, Syntax)> {
        ranges(sql)
            .into_iter()
            .map(|(r, p)| {
                let Paint::Kind(k) = p else {
                    panic!("a colour, not a kind")
                };
                (&sql[r], k)
            })
            .collect()
    }

    fn kind_of(g: &[(&str, Syntax)], text: &str) -> Vec<Syntax> {
        g.iter()
            .filter(|(t, _)| *t == text)
            .map(|(_, k)| *k)
            .collect()
    }

    #[test]
    fn clickhouse_tokens_colour_by_kind() {
        let sql = "SELECT count() FROM t FINAL PREWHERE id = {id:UInt64} # note\n\
                   AND ts > $$x$$::DateTime64(3) -- end";
        let g = golden(sql);
        assert_eq!(kind_of(&g, "SELECT"), [Syntax::Keyword]);
        assert_eq!(kind_of(&g, "FINAL"), [Syntax::Keyword]);
        assert_eq!(kind_of(&g, "PREWHERE"), [Syntax::Keyword]);
        assert_eq!(kind_of(&g, "count"), [Syntax::Function]);
        assert_eq!(kind_of(&g, "{id:UInt64}"), [Syntax::Property]);
        assert_eq!(kind_of(&g, "# note"), [Syntax::Comment]);
        assert_eq!(kind_of(&g, "$$x$$"), [Syntax::String]);
        assert_eq!(kind_of(&g, "::"), [Syntax::Punctuation]);
        assert_eq!(kind_of(&g, "DateTime64"), [Syntax::Type]);
        assert_eq!(kind_of(&g, "3"), [Syntax::Number]);
        assert_eq!(kind_of(&g, "-- end"), [Syntax::Comment]);
        // `t` and `id` are plain identifiers.
        assert!(kind_of(&g, "t").is_empty() && kind_of(&g, "id").is_empty());
    }

    #[test]
    fn golden_ranges() {
        let sql = "SELECT a FROM t FINAL PREWHERE x::DateTime64(3) # c\n$$x$$ {id:UInt64}";
        let got: Vec<_> = ranges(sql).into_iter().collect();
        let k = |a: usize, b: usize, s: Syntax| (a..b, Paint::Kind(s));
        assert_eq!(
            got,
            vec![
                k(0, 6, Syntax::Keyword),
                k(9, 13, Syntax::Keyword),
                k(16, 21, Syntax::Keyword),
                k(22, 30, Syntax::Keyword),
                k(32, 34, Syntax::Punctuation),
                k(34, 44, Syntax::Type),
                k(44, 45, Syntax::Punctuation),
                k(45, 46, Syntax::Number),
                k(46, 47, Syntax::Punctuation),
                k(48, 51, Syntax::Comment),
                k(52, 57, Syntax::String),
                k(58, 69, Syntax::Property),
            ]
        );
    }

    #[test]
    fn nested_types_and_cast() {
        let g = golden("SELECT x::Nullable(String), CAST(y AS LowCardinality(String)), f(z)");
        assert_eq!(kind_of(&g, "Nullable"), [Syntax::Type]);
        assert_eq!(kind_of(&g, "String"), [Syntax::Type, Syntax::Type]);
        assert_eq!(kind_of(&g, "LowCardinality"), [Syntax::Type]);
        assert_eq!(kind_of(&g, "CAST"), [Syntax::Keyword]);
        assert_eq!(kind_of(&g, "AS"), [Syntax::Keyword]);
        assert_eq!(kind_of(&g, "f"), [Syntax::Function]);
        // The type ends with its parentheses: `z` after it is plain.
        assert!(kind_of(&g, "z").is_empty() && kind_of(&g, "y").is_empty());
    }

    #[test]
    fn unterminated_and_spans() {
        let g = golden("SELECT 'abc");
        assert_eq!(kind_of(&g, "'abc"), [Syntax::String]);
        let k = crate::theme::kit();
        let s = spans("SELECT 1", k);
        assert_eq!(s.len(), 2);
        assert!(s.iter().all(|s| s.color.is_some()));
    }
}
