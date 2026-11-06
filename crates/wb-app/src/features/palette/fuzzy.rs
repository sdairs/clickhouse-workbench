//! The palette's fuzzy ranking: a case-insensitive subsequence match, scored for where it lands.
//!
//! Every query character (spaces aside: "tog dock" is "togdock") must appear in the text in
//! order. A matched character scores [`MATCH`], plus [`BOUNDARY`] at a word start (the text's
//! start, after a space, `-`, `_`, `.`, `/` or `:`, or a camel hump) and [`CONSECUTIVE`] right
//! after the previous match. Each skipped character between matches costs [`GAP`], each before
//! the first match [`LEAD`] (capped), and a text that starts with the whole query gets
//! [`PREFIX`]. The best placement wins (a small dynamic programme over query × text), so "sd"
//! prefers the word starts of "Start default" to the gap in "Settings: dock".

/// A matched character.
pub const MATCH: i32 = 16;
/// A match at a word start.
pub const BOUNDARY: i32 = 10;
/// A match right after the previous one.
pub const CONSECUTIVE: i32 = 8;
/// The text starts with the whole query.
pub const PREFIX: i32 = 24;
/// Per skipped character between two matches.
pub const GAP: i32 = 1;
/// Per character before the first match, up to [`LEAD_CAP`].
pub const LEAD: i32 = 1;
pub const LEAD_CAP: i32 = 12;

const NONE: i32 = i32::MIN / 4;

/// Texts longer than this are scored on their first `MAX_TEXT` characters.
const MAX_TEXT: usize = 128;
const MAX_QUERY: usize = 32;

/// The query's characters, lowercased, without whitespace.
fn query_chars(query: &str, out: &mut Vec<char>) {
    out.clear();
    out.extend(
        query
            .chars()
            .filter(|c| !c.is_whitespace())
            .flat_map(char::to_lowercase)
            .take(MAX_QUERY),
    );
}

fn boundary(prev: Option<char>, cur: char) -> bool {
    match prev {
        None => true,
        Some(p) => {
            matches!(p, ' ' | '-' | '_' | '.' | '/' | ':' | '(' | '·')
                || (p.is_lowercase() && cur.is_uppercase())
                || (!p.is_ascii_digit() && cur.is_ascii_digit())
        }
    }
}

/// The score of `query` against `text`, `None` when it isn't a subsequence. An empty query
/// scores 0.
pub fn score(query: &str, text: &str) -> Option<i32> {
    best(query, text, false).map(|(s, _)| s)
}

/// The text character indices (not bytes) the best match uses, for highlighting; empty when
/// there is no match.
#[allow(dead_code, reason = "match highlighting in rows is a follow-up")]
pub fn positions(query: &str, text: &str) -> Vec<usize> {
    best(query, text, true).map(|(_, p)| p).unwrap_or_default()
}

fn best(query: &str, text: &str, want_positions: bool) -> Option<(i32, Vec<usize>)> {
    let mut q = Vec::new();
    query_chars(query, &mut q);
    if q.is_empty() {
        return Some((0, Vec::new()));
    }
    let t: Vec<char> = text.chars().take(MAX_TEXT).collect();
    let tl: Vec<char> = t
        .iter()
        .map(|c| c.to_lowercase().next().unwrap_or(*c))
        .collect();
    let (m, n) = (q.len(), t.len());
    if m > n {
        return None;
    }
    // Quick reject: is it a subsequence at all?
    let mut qi = 0;
    for &c in &tl {
        if qi < m && c == q[qi] {
            qi += 1;
        }
    }
    if qi < m {
        return None;
    }
    let bonus: Vec<i32> = (0..n)
        .map(|j| {
            if boundary(j.checked_sub(1).map(|p| t[p]), t[j]) {
                BOUNDARY
            } else {
                0
            }
        })
        .collect();
    // dp[i][j]: the best score with q[i] matched at t[j]. `from[i][j]`: where q[i-1] was.
    let mut dp = vec![NONE; m * n];
    let mut from = if want_positions {
        vec![usize::MAX; m * n]
    } else {
        Vec::new()
    };
    for j in 0..n {
        if tl[j] == q[0] {
            dp[j] = MATCH + bonus[j] - (LEAD * j as i32).min(LEAD_CAP);
        }
    }
    for i in 1..m {
        let (prev, cur) = dp.split_at_mut(i * n);
        let prev = &prev[(i - 1) * n..];
        let cur = &mut cur[..n];
        // `carry`: the best prev[k] - GAP * (j - 1 - k) over k <= j - 2, and its k.
        let mut carry = (NONE, usize::MAX);
        for j in i..n {
            if j >= 2 {
                let k = j - 2;
                let decayed = carry.0.saturating_sub(GAP);
                carry = if prev[k] - GAP > decayed {
                    (prev[k] - GAP, k)
                } else {
                    (decayed, carry.1)
                };
            }
            if tl[j] != q[i] {
                continue;
            }
            let consec = prev[j - 1].saturating_add(CONSECUTIVE);
            let (base, k) = if consec >= carry.0 {
                (consec, j - 1)
            } else {
                carry
            };
            if base <= NONE / 2 {
                continue;
            }
            cur[j] = base + MATCH + bonus[j];
            if want_positions {
                from[i * n + j] = k;
            }
        }
    }
    let last = &dp[(m - 1) * n..];
    let (mut end, mut top) = (usize::MAX, NONE);
    for (j, &v) in last.iter().enumerate() {
        if v > top {
            (end, top) = (j, v);
        }
    }
    if top <= NONE / 2 {
        return None;
    }
    let prefix = tl.len() >= m && tl[..m] == q[..];
    let total = top + if prefix { PREFIX } else { 0 };
    let mut pos = Vec::new();
    if want_positions {
        let mut j = end;
        for i in (0..m).rev() {
            pos.push(j);
            if i > 0 {
                j = from[i * n + j];
            }
        }
        pos.reverse();
    }
    Some((total, pos))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(q: &str, t: &str) -> i32 {
        score(q, t).unwrap_or_else(|| panic!("{q:?} doesn't match {t:?}"))
    }

    #[test]
    fn word_starts_beat_gaps() {
        assert!(s("sd", "Start default") > s("sd", "Settings: dock"));
        assert!(s("dock", "Toggle dock") > s("dock", "Haddocks"));
        assert!(s("tg", "Toggle grid") > s("tg", "Settings"));
    }

    #[test]
    fn an_exact_prefix_wins() {
        assert!(s("sta", "Start server") > s("sta", "Restart status"));
        assert!(s("tog", "Toggle dock") > s("tog", "Show tab on grid"));
        assert!(s("Start", "Start server") > s("Start", "Stop all, restart"));
    }

    #[test]
    fn spaces_split_words_and_case_is_ignored() {
        assert!(score("tog dock", "Toggle dock").is_some());
        assert!(score("TOG DOCK", "toggle dock").is_some());
        assert!(s("tog dock", "Toggle dock") > s("tog dock", "Toggle sidebar dock-free"));
        assert_eq!(score("", "anything"), Some(0));
    }

    #[test]
    fn no_subsequence_is_none() {
        assert_eq!(score("xyz", "Toggle dock"), None);
        assert_eq!(score("kcod", "dock"), None);
        assert_eq!(score("toggle dock now", "Toggle dock"), None);
    }

    #[test]
    fn camel_humps_and_separators_are_word_starts() {
        assert!(s("cs", "createService") > s("cs", "counts"));
        assert!(s("ct", "commandlog.copy-script") < s("cs", "commandlog.copy-script"));
        assert!(s("ev", "analytics.events") > s("ev", "analytics.levels"));
    }

    #[test]
    fn positions_follow_the_best_match() {
        assert_eq!(positions("sd", "Start default"), [0, 6]);
        assert_eq!(positions("tdock", "Toggle dock"), [0, 7, 8, 9, 10]);
        assert!(positions("q", "dock").is_empty());
    }

    /// 1 000 items in under 1 ms (release; `cargo test --release -- --ignored`).
    #[test]
    #[cfg_attr(debug_assertions, ignore = "timing is only meaningful in release")]
    fn a_thousand_items_score_in_under_a_millisecond() {
        let items: Vec<String> = (0..1000)
            .map(|i| format!("Start server analytics-{i} · local · acme"))
            .collect();
        // Warm up, then take the best of five.
        let run = || {
            let t = std::time::Instant::now();
            let hits = items.iter().filter_map(|i| score("sta an", i)).count();
            (t.elapsed(), hits)
        };
        let _ = run();
        let best = (0..5).map(|_| run()).min().unwrap_or_default();
        assert_eq!(best.1, 1000);
        assert!(
            best.0 < std::time::Duration::from_millis(1),
            "1 000 items took {:?}",
            best.0
        );
    }
}
