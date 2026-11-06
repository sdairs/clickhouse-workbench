//! The completion index: what a target can complete, as an immutable snapshot. The
//! version-level parts ([`Parts`]: keywords, functions, combinators, table functions, formats,
//! engines, settings, types) are shared behind an `Arc` and loaded once per (target, server
//! version); the schema part is WB-029's [`CatalogSnapshot`], swapped in with
//! [`Index::with_catalog`] whenever the catalog changes.

use std::sync::Arc;

use crate::catalog::CatalogSnapshot;

use super::builtin_keywords;

/// One function of `system.functions`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FunctionInfo {
    pub name: String,
    pub is_aggregate: bool,
    pub case_insensitive: bool,
    /// The function this name is an alias of (empty when none).
    pub alias_to: String,
    /// `syntax` as the server documents it (empty on older servers).
    pub syntax: String,
    /// The first sentence of `description`, Markdown stripped.
    pub doc: String,
    pub categories: String,
    /// Takes parameters before its arguments: `quantile(level)(expr)`.
    pub parametric: bool,
}

impl FunctionInfo {
    /// The signature shown beside the name: `syntax` when the server has it, else `name(…)`.
    pub fn signature(&self) -> String {
        let s = self.syntax.lines().next().unwrap_or("").trim();
        if s.is_empty() {
            format!("{}(…)", self.name)
        } else {
            s.to_owned()
        }
    }
}

/// A name with a one-line description (table functions, settings).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Named {
    pub name: String,
    pub doc: String,
}

/// A data type family, and what an alias resolves to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TypeInfo {
    pub name: String,
    pub alias_to: String,
}

/// The version-level parts of an index.
#[derive(Clone, Debug, Default)]
pub struct Parts {
    /// `version()` of the server they were read from (empty for the built-in index).
    pub version: String,
    pub keywords: Vec<String>,
    /// The keywords are the compiled-in list (`system.keywords` absent or not loaded).
    pub builtin_keywords: bool,
    pub functions: Vec<FunctionInfo>,
    pub combinators: Vec<String>,
    pub table_functions: Vec<Named>,
    pub formats: Vec<String>,
    pub engines: Vec<String>,
    pub settings: Vec<Named>,
    pub types: Vec<TypeInfo>,
    /// Indexes into `functions` of the aggregates that are not aliases (combinator bases).
    pub(crate) aggregates: Vec<usize>,
}

impl Parts {
    /// The compiled-in keywords and nothing else.
    pub fn builtin() -> Parts {
        Parts {
            keywords: builtin_keywords::KEYWORDS
                .iter()
                .map(|k| (*k).to_owned())
                .collect(),
            builtin_keywords: true,
            ..Parts::default()
        }
    }

    /// Derived lookups; call after filling the fields.
    fn prepare(mut self) -> Parts {
        self.aggregates = self
            .functions
            .iter()
            .enumerate()
            .filter(|(_, f)| f.is_aggregate && f.alias_to.is_empty())
            .map(|(i, _)| i)
            .collect();
        self
    }

    /// The function named `name` (exactly).
    pub fn function(&self, name: &str) -> Option<&FunctionInfo> {
        self.functions.iter().find(|f| f.name == name)
    }
}

/// What one target can complete. Cloning is cheap.
#[derive(Clone, Debug)]
pub struct Index {
    parts: Arc<Parts>,
    catalog: CatalogSnapshot,
}

impl Default for Index {
    fn default() -> Self {
        Index::builtin()
    }
}

impl Index {
    /// Compiled-in keywords only: what a tab completes before its target's index loads.
    pub fn builtin() -> Self {
        Index::from_parts(Parts::builtin())
    }

    /// An index of `parts` with no schema.
    pub fn from_parts(parts: Parts) -> Self {
        Index {
            parts: Arc::new(parts.prepare()),
            catalog: CatalogSnapshot::default(),
        }
    }

    /// The same version-level parts over catalog `c`.
    pub fn with_catalog(&self, c: CatalogSnapshot) -> Self {
        Index {
            parts: self.parts.clone(),
            catalog: c,
        }
    }

    pub fn parts(&self) -> &Parts {
        &self.parts
    }

    /// The shared parts, to build other indexes from.
    pub fn parts_arc(&self) -> &Arc<Parts> {
        &self.parts
    }

    /// An index over shared `parts` and `catalog`.
    pub fn from_shared(parts: Arc<Parts>, catalog: CatalogSnapshot) -> Self {
        Index { parts, catalog }
    }

    pub fn catalog(&self) -> &CatalogSnapshot {
        &self.catalog
    }
}

/// The first sentence of a Markdown description, as plain text: links keep their text, code
/// spans their content, emphasis and HTML-like tags go, and it ends at the first `. ` (or the
/// paragraph's end), at most 160 characters.
pub fn first_sentence(md: &str) -> String {
    let para = md
        .trim_start()
        .split("\n\n")
        .find(|p| {
            let p = p.trim();
            !p.is_empty() && !p.starts_with('<')
        })
        .unwrap_or("");
    let mut out = String::new();
    let mut chars = para.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '`' | '*' => {}
            '[' => {
                // `[text](link)` → `text`
                let mut label = String::new();
                for d in chars.by_ref() {
                    if d == ']' {
                        break;
                    }
                    label.push(d);
                }
                if chars.peek() == Some(&'(') {
                    for d in chars.by_ref() {
                        if d == ')' {
                            break;
                        }
                    }
                }
                out.push_str(&label.replace(['`', '*'], ""));
            }
            '<' => {
                for d in chars.by_ref() {
                    if d == '>' {
                        break;
                    }
                }
            }
            '\n' | '\r' | '\t' => {
                if !out.ends_with(' ') {
                    out.push(' ');
                }
            }
            c => out.push(c),
        }
        if out.ends_with(". ") {
            out.pop();
            break;
        }
    }
    let out = out.trim();
    if out.chars().count() > 160 {
        let cut: String = out.chars().take(159).collect();
        return format!("{}…", cut.trim_end());
    }
    out.to_owned()
}

/// Whether `syntax` describes a parametric aggregate: `name(params)(args)`.
pub fn is_parametric(name: &str, syntax: &str) -> bool {
    let s = syntax.trim();
    let Some(rest) = s.strip_prefix(name) else {
        return false;
    };
    let mut depth = 0usize;
    for (i, c) in rest.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return rest[i + 1..].trim_start().starts_with('(');
                }
            }
            _ if depth == 0 => return false,
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_sentences() {
        assert_eq!(
            first_sentence(
                "\nRounds down a date with time to the start of the hour.\n\n<Note>x</Note>"
            ),
            "Rounds down a date with time to the start of the hour."
        );
        assert_eq!(
            first_sentence(
                "Computes an approximate [`quantile`](https://example.com/q) of a numeric data sequence.\n\nMore."
            ),
            "Computes an approximate quantile of a numeric data sequence."
        );
        assert_eq!(first_sentence("Returns `x`. Then more."), "Returns x.");
        assert_eq!(first_sentence(""), "");
    }

    #[test]
    fn parametric_syntax() {
        assert!(is_parametric("quantile", "quantile(level)(expr)"));
        assert!(!is_parametric("count", "count([expr])"));
        assert!(!is_parametric("uniqExact", "uniqExact(x[, ...])"));
        assert!(!is_parametric("quantile", ""));
    }
}
