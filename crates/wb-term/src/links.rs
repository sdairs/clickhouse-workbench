//! Links in a terminal row (WB-042): OSC 8 hyperlinks, URLs and file paths with an optional
//! `:line[:col]`.
//!
//! [`detect`] is pure: it reads one row and says where its links are. A relative path with no
//! `./`, `../`, `~/` or `/` prefix (`migrations/001.sql:12`) is only a *candidate*
//! ([`LinkSpan::needs_check`]): the app checks it exists under the session's cwd off the UI
//! thread and drops it otherwise ([`confirmed`]), so `a/b` in prose never underlines.
//!
//! Columns are grid columns: a wide character takes two, its spacer none.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::snapshot::Cell;

/// Where a link goes.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum LinkTarget {
    /// `http(s)://…`, `file://…`, or an OSC 8 target of any scheme.
    Url(String),
    /// A path as written (`~/x`, `./x`, `/x`, `x/y`), not yet resolved against a cwd.
    File {
        path: String,
        line: Option<u32>,
        col: Option<u32>,
    },
}

/// How a link was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LinkKind {
    /// An OSC 8 hyperlink the application set on the cells.
    Osc8,
    /// A URL in the text.
    Url,
    /// A file path in the text.
    Path,
}

/// One link in a row: columns `start..end` (exclusive end).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LinkSpan {
    pub start: u16,
    pub end: u16,
    pub kind: LinkKind,
    pub target: LinkTarget,
    /// A bare relative path: a link only if it exists under the session's cwd.
    pub needs_check: bool,
}

impl LinkSpan {
    /// Whether column `col` is inside the link.
    pub fn contains(&self, col: u16) -> bool {
        (self.start..self.end).contains(&col)
    }

    /// The target as the hover tooltip shows it: the URL, or `path:line:col`.
    pub fn label(&self) -> String {
        match &self.target {
            LinkTarget::Url(u) => u.clone(),
            LinkTarget::File { path, line, col } => match (line, col) {
                (Some(l), Some(c)) => format!("{path}:{l}:{c}"),
                (Some(l), None) => format!("{path}:{l}"),
                _ => path.clone(),
            },
        }
    }
}

/// The links in one row. `cells` (when not empty) give the columns and OSC 8 ids, and the text
/// is read from them; with no cells, `row_text`'s characters are the columns (tests, plain
/// text). `links` are the snapshot's OSC 8 targets (`Cell::link` is index + 1).
pub fn detect(row_text: &str, cells: &[Cell], links: &[Arc<str>]) -> Vec<LinkSpan> {
    // (char, column, width, osc8 id)
    let chars: Vec<(char, u16, u16, u16)> = if cells.is_empty() {
        row_text
            .chars()
            .enumerate()
            .map(|(i, c)| (c, i as u16, 1, 0))
            .collect()
    } else {
        cells
            .iter()
            .enumerate()
            .filter(|(_, c)| c.width > 0)
            .map(|(i, c)| (c.ch, i as u16, c.width as u16, c.link))
            .collect()
    };
    let mut out = Vec::new();

    // OSC 8: runs of cells with the same link id.
    let mut i = 0;
    while i < chars.len() {
        let id = chars[i].3;
        if id == 0 {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < chars.len() && chars[j].3 == id {
            j += 1;
        }
        if let Some(target) = links.get(id as usize - 1) {
            out.push(LinkSpan {
                start: chars[i].1,
                end: chars[j - 1].1 + chars[j - 1].2,
                kind: LinkKind::Osc8,
                target: LinkTarget::Url(target.to_string()),
                needs_check: false,
            });
        }
        i = j;
    }

    // Text tokens: runs of non-blank characters outside OSC 8 links.
    let mut i = 0;
    while i < chars.len() {
        if chars[i].0.is_whitespace() || chars[i].3 != 0 {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < chars.len() && !chars[j].0.is_whitespace() && chars[j].3 == 0 {
            j += 1;
        }
        let token: Vec<char> = chars[i..j].iter().map(|c| c.0).collect();
        if let Some((a, b, kind, target, needs_check)) = classify(&token) {
            out.push(LinkSpan {
                start: chars[i + a].1,
                end: chars[i + b - 1].1 + chars[i + b - 1].2,
                kind,
                target,
                needs_check,
            });
        }
        i = j;
    }
    out.sort_by_key(|s| s.start);
    out
}

/// The spans that are links: every span that needs no check, and the candidates `exists` says
/// are there.
pub fn confirmed(spans: Vec<LinkSpan>, exists: impl Fn(&str) -> bool) -> Vec<LinkSpan> {
    spans
        .into_iter()
        .filter(|s| {
            !s.needs_check
                || match &s.target {
                    LinkTarget::File { path, .. } => exists(path),
                    LinkTarget::Url(_) => true,
                }
        })
        .collect()
}

/// A written path resolved against `cwd` (`~/` against `home`).
pub fn resolve(path: &str, cwd: &Path, home: Option<&Path>) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/")
        && let Some(h) = home
    {
        return h.join(rest);
    }
    if path == "~"
        && let Some(h) = home
    {
        return h.to_path_buf();
    }
    let p = Path::new(path);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        cwd.join(p)
    }
}

const OPENERS: &[char] = &['(', '[', '{', '<', '"', '\'', '`'];
const TRAILING: &[char] = &['.', ',', ';', ':', '!', '?', '"', '\'', '`', '>'];

/// A token's link, as (start, end) indexes into it, kind, target and whether it needs a check.
fn classify(token: &[char]) -> Option<(usize, usize, LinkKind, LinkTarget, bool)> {
    let s: String = token.iter().collect();
    // URLs first: a scheme anywhere in the token (`url=https://…`, `(https://…)`).
    for scheme in ["https://", "http://", "file://"] {
        if let Some(byte) = s.find(scheme) {
            let a = s[..byte].chars().count();
            let b = trim_end(token, a, true);
            let url: String = token[a..b].iter().collect();
            if url.len() <= scheme.len() {
                return None;
            }
            return Some((a, b, LinkKind::Url, LinkTarget::Url(url), false));
        }
    }
    if s.contains("://") {
        return None;
    }
    // Paths: openers trimmed, a `key=` prefix dropped, trailing punctuation trimmed.
    let mut a = 0;
    while a < token.len() && OPENERS.contains(&token[a]) {
        a += 1;
    }
    if let Some(eq) = token[a..].iter().rposition(|&c| c == '=') {
        a += eq + 1;
    }
    let b = trim_end(token, a, false);
    if a >= b {
        return None;
    }
    let text: String = token[a..b].iter().collect();
    let (path, line, col) = split_position(&text);
    if path.is_empty() || path.ends_with(':') {
        return None;
    }
    let explicit = path.starts_with('/')
        || path.starts_with("./")
        || path.starts_with("../")
        || path.starts_with("~/");
    if explicit {
        // `/` alone, `//`, or a path of only slashes and dots is not a link.
        if !path.chars().any(|c| c.is_alphanumeric()) {
            return None;
        }
    } else {
        // A bare relative path: it needs a letter (not `25.10.1` or `1/2`), and either a `/`
        // or a `:line` after a file name with an extension (`main.rs:12`).
        let has_letter = path.chars().any(|c| c.is_ascii_alphabetic());
        let shaped = path.contains('/') || (line.is_some() && path.contains('.'));
        if !has_letter || !shaped {
            return None;
        }
    }
    // Trim the columns to what `split_position` kept.
    let kept = path.chars().count()
        + line.map_or(0, |l| 1 + l.to_string().len())
        + col.map_or(0, |c| 1 + c.to_string().len());
    let b = a + kept.min(b - a);
    Some((
        a,
        b,
        LinkKind::Path,
        LinkTarget::File {
            path: path.to_owned(),
            line,
            col,
        },
        !explicit,
    ))
}

/// The end of a token's link after trailing punctuation: `).,` and friends, keeping a `)`
/// (or `]`) that closes one opened inside the link.
fn trim_end(token: &[char], start: usize, url: bool) -> usize {
    let mut b = token.len();
    loop {
        if b <= start {
            return b;
        }
        let c = token[b - 1];
        let close = match c {
            ')' => Some('('),
            ']' => Some('['),
            '}' => Some('{'),
            _ => None,
        };
        if let Some(open) = close {
            let inner = &token[start..b - 1];
            let opens = inner.iter().filter(|&&x| x == open).count();
            let closes = inner.iter().filter(|&&x| x == c).count();
            if opens > closes {
                return b;
            }
            b -= 1;
            continue;
        }
        // A URL may end in `/` or `=`; both are fine. `:` before digits stays for paths.
        if TRAILING.contains(&c) || (url && c == '*') {
            b -= 1;
            continue;
        }
        return b;
    }
}

/// `path:12:5` → (`path`, 12, 5); `path:12` → (`path`, 12, None).
fn split_position(text: &str) -> (&str, Option<u32>, Option<u32>) {
    let num = |s: &str| -> Option<u32> {
        (!s.is_empty() && s.len() <= 9 && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse().ok())
            .flatten()
    };
    let Some((head, last)) = text.rsplit_once(':') else {
        return (text, None, None);
    };
    let Some(n) = num(last) else {
        return (text, None, None);
    };
    if let Some((path, mid)) = head.rsplit_once(':')
        && let Some(line) = num(mid)
    {
        return (path, Some(line), Some(n));
    }
    (head, Some(n), None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::{Attrs, Rgb};

    fn file(path: &str, line: Option<u32>, col: Option<u32>) -> LinkTarget {
        LinkTarget::File {
            path: path.to_owned(),
            line,
            col,
        }
    }

    fn url(u: &str) -> LinkTarget {
        LinkTarget::Url(u.to_owned())
    }

    /// Paths the fake disk has.
    fn exists(p: &str) -> bool {
        matches!(
            p,
            "migrations/001.sql" | "src/main.rs" | "main.rs" | "docs/" | "crates/wb-term/src"
        )
    }

    fn links(text: &str) -> Vec<(String, LinkTarget)> {
        confirmed(detect(text, &[], &[]), exists)
            .into_iter()
            .map(|s| {
                let shown: String = text
                    .chars()
                    .skip(s.start as usize)
                    .take((s.end - s.start) as usize)
                    .collect();
                (shown, s.target)
            })
            .collect()
    }

    #[test]
    fn the_table() {
        // (row text, the links in it as (text covered, target))
        let none: Vec<(&str, LinkTarget)> = Vec::new();
        #[rustfmt::skip]
        let table: Vec<(&str, Vec<(&str, LinkTarget)>)> = vec![
            ("see https://docs.example.com/guide for more", vec![("https://docs.example.com/guide", url("https://docs.example.com/guide"))]),
            ("http://localhost:8123/play", vec![("http://localhost:8123/play", url("http://localhost:8123/play"))]),
            ("(https://example.com/a).", vec![("https://example.com/a", url("https://example.com/a"))]),
            ("https://en.wikipedia.org/wiki/Foo_(bar))", vec![("https://en.wikipedia.org/wiki/Foo_(bar)", url("https://en.wikipedia.org/wiki/Foo_(bar)"))]),
            ("visit https://example.com/x, then", vec![("https://example.com/x", url("https://example.com/x"))]),
            ("url=https://example.com/q?a=1&b=2;", vec![("https://example.com/q?a=1&b=2", url("https://example.com/q?a=1&b=2"))]),
            ("\"https://example.com/quoted\"", vec![("https://example.com/quoted", url("https://example.com/quoted"))]),
            ("file:///tmp/report.html.", vec![("file:///tmp/report.html", url("file:///tmp/report.html"))]),
            ("https:// alone", none.clone()),
            ("ftp://example.com/file", none.clone()),
            ("ssh://host", none.clone()),
            ("error at migrations/001.sql:12", vec![("migrations/001.sql:12", file("migrations/001.sql", Some(12), None))]),
            ("src/main.rs:40:7: warning", vec![("src/main.rs:40:7", file("src/main.rs", Some(40), Some(7)))]),
            ("main.rs:3", vec![("main.rs:3", file("main.rs", Some(3), None))]),
            ("/etc/hosts", vec![("/etc/hosts", file("/etc/hosts", None, None))]),
            ("open /var/log/system.log:120.", vec![("/var/log/system.log:120", file("/var/log/system.log", Some(120), None))]),
            ("./run.sh", vec![("./run.sh", file("./run.sh", None, None))]),
            ("../up/one.txt:1:2", vec![("../up/one.txt:1:2", file("../up/one.txt", Some(1), Some(2)))]),
            ("~/acme/.env", vec![("~/acme/.env", file("~/acme/.env", None, None))]),
            ("(see docs/)", vec![("docs/", file("docs/", None, None))]),
            ("crates/wb-term/src,", vec![("crates/wb-term/src", file("crates/wb-term/src", None, None))]),
            ("--file=src/main.rs", vec![("src/main.rs", file("src/main.rs", None, None))]),
            ("a/b", none.clone()),
            ("read/write access", none.clone()),
            ("and/or", none.clone()),
            ("version 25.10.1", none.clone()),
            ("v25.10.1-stable", none.clone()),
            ("1/2 done", none.clone()),
            ("2026/11/06", none.clone()),
            ("/", none.clone()),
            ("// comment", none.clone()),
            ("foo.sql", none.clone()),
            ("ratio 3:2", none.clone()),
            ("12:30:45", none.clone()),
            ("nothing here at all", none.clone()),
            ("two: /tmp/a and https://b.example/c", vec![
                ("/tmp/a", file("/tmp/a", None, None)),
                ("https://b.example/c", url("https://b.example/c")),
            ]),
        ];
        assert!(table.len() >= 30);
        for (text, want) in table {
            let want: Vec<(String, LinkTarget)> =
                want.into_iter().map(|(t, l)| (t.to_owned(), l)).collect();
            assert_eq!(links(text), want, "{text:?}");
        }
    }

    #[test]
    fn candidates_need_a_check_and_explicit_paths_do_not() {
        let spans = detect("x/y ./x /x", &[], &[]);
        let checks: Vec<bool> = spans.iter().map(|s| s.needs_check).collect();
        assert_eq!(checks, [true, false, false]);
        assert_eq!(confirmed(spans, |_| false).len(), 2);
    }

    fn cell(ch: char, width: u8, link: u16) -> Cell {
        Cell {
            ch,
            fg: Rgb::default(),
            bg: Rgb::default(),
            attrs: Attrs::empty(),
            width,
            link,
        }
    }

    #[test]
    fn osc8_links_come_from_the_cells_and_wide_chars_take_two_columns() {
        // "日 docs https://x.example" with "docs" an OSC 8 link.
        let mut cells = vec![cell('日', 2, 0), cell(' ', 0, 0), cell(' ', 1, 0)];
        cells.extend("docs".chars().map(|c| cell(c, 1, 1)));
        cells.push(cell(' ', 1, 0));
        cells.extend("https://x.example".chars().map(|c| cell(c, 1, 0)));
        let targets: Vec<Arc<str>> = vec![Arc::from("https://docs.example.com/guide")];
        let spans = detect("", &cells, &targets);
        assert_eq!(spans.len(), 2, "{spans:?}");
        assert_eq!((spans[0].start, spans[0].end), (3, 7));
        assert_eq!(spans[0].kind, LinkKind::Osc8);
        assert_eq!(spans[0].target, url("https://docs.example.com/guide"));
        assert_eq!((spans[1].start, spans[1].end), (8, 25));
        assert!(spans[1].contains(8) && !spans[1].contains(25));
        assert_eq!(spans[1].label(), "https://x.example");
    }

    #[test]
    fn paths_resolve_against_the_cwd_and_home() {
        let cwd = Path::new("/w/acme");
        let home = Some(Path::new("/h"));
        assert_eq!(
            resolve("a/b.sql", cwd, home),
            PathBuf::from("/w/acme/a/b.sql")
        );
        assert_eq!(resolve("/x", cwd, home), PathBuf::from("/x"));
        assert_eq!(resolve("~/y", cwd, home), PathBuf::from("/h/y"));
        assert_eq!(resolve("~/y", cwd, None), PathBuf::from("/w/acme/~/y"));
        assert_eq!(
            LinkSpan {
                start: 0,
                end: 1,
                kind: LinkKind::Path,
                target: file("a.sql", Some(3), Some(4)),
                needs_check: false
            }
            .label(),
            "a.sql:3:4"
        );
    }
}
