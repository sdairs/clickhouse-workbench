//! Matching a typed fragment against a candidate name, case-insensitively, in four tiers:
//! exact prefix > camel-hump / word-boundary (`tSOH` → `toStartOfHour`, `qte` →
//! `quantileTDigestExact`) > substring > subsequence. No allocation: completion scores every
//! table of a 50 000-table database on each keystroke.

/// The query is a prefix of the candidate.
pub const PREFIX: u32 = 4;
/// The query's letters start words of the candidate, in order (`tSOH`, `to_s_o_h`).
pub const HUMP: u32 = 3;
/// The query occurs inside the candidate.
pub const SUBSTRING: u32 = 2;
/// The query's letters occur in the candidate, in order.
pub const SUBSEQUENCE: u32 = 1;

/// The tier `query` matches `candidate` in (higher is better), or `None`. An empty query is a
/// prefix of everything.
pub fn score(query: &str, candidate: &str) -> Option<u32> {
    let q = query.as_bytes();
    let c = candidate.as_bytes();
    if q.len() > c.len() {
        return None;
    }
    if c[..q.len()].eq_ignore_ascii_case(q) {
        return Some(PREFIX);
    }
    if hump(q, c) {
        return Some(HUMP);
    }
    if contains(c, q) {
        return Some(SUBSTRING);
    }
    subsequence(q, c).then_some(SUBSEQUENCE)
}

/// Word starts of `c`: the first byte, an upper-case letter after a lower-case one or a digit,
/// the upper-case letter that starts a word after an upper-case run (`TDigest` → `T`, `D`), a
/// digit after a letter, and anything after `_` or a space (`ORDER BY`). At most 32.
fn word_starts(c: &[u8], out: &mut [usize; 32]) -> usize {
    let mut n = 0;
    for i in 0..c.len() {
        let b = c[i];
        let start = if i == 0 {
            b != b'_' && b != b' '
        } else {
            let p = c[i - 1];
            b != b'_'
                && b != b' '
                && (p == b'_'
                    || p == b' '
                    || (b.is_ascii_uppercase() && (p.is_ascii_lowercase() || p.is_ascii_digit()))
                    || (b.is_ascii_uppercase()
                        && p.is_ascii_uppercase()
                        && c.get(i + 1).is_some_and(u8::is_ascii_lowercase))
                    || (b.is_ascii_digit() && p.is_ascii_alphabetic()))
        };
        if start {
            if n == out.len() {
                break;
            }
            out[n] = i;
            n += 1;
        }
    }
    n
}

/// Whether `q` can be cut into pieces that each start a word of `c`, in order.
fn hump(q: &[u8], c: &[u8]) -> bool {
    if q.is_empty() {
        return true;
    }
    let mut starts = [0usize; 32];
    let n = word_starts(c, &mut starts);
    hump_from(q, c, &starts[..n], 0)
}

fn hump_from(q: &[u8], c: &[u8], starts: &[usize], from: usize) -> bool {
    if q.is_empty() {
        return true;
    }
    for (w, &s) in starts.iter().enumerate().skip(from) {
        // Characters of `q` matched from this word start, running on as far as they match.
        let run = q
            .iter()
            .zip(&c[s..])
            .take_while(|(a, b)| a.eq_ignore_ascii_case(b))
            .count();
        for k in (1..=run).rev() {
            let next = starts[w + 1..]
                .iter()
                .position(|&x| x >= s + k)
                .map_or(starts.len(), |p| w + 1 + p);
            if hump_from(&q[k..], c, starts, next) {
                return true;
            }
        }
    }
    false
}

fn contains(c: &[u8], q: &[u8]) -> bool {
    q.is_empty() || c.windows(q.len()).any(|w| w.eq_ignore_ascii_case(q))
}

fn subsequence(q: &[u8], c: &[u8]) -> bool {
    let mut it = c.iter();
    q.iter()
        .all(|a| it.by_ref().any(|b| a.eq_ignore_ascii_case(b)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiers() {
        assert_eq!(score("toSt", "toStartOfHour"), Some(PREFIX));
        assert_eq!(score("TOST", "toStartOfHour"), Some(PREFIX));
        assert_eq!(score("", "x"), Some(PREFIX));
        assert_eq!(score("tSOH", "toStartOfHour"), Some(HUMP));
        assert_eq!(score("tsoh", "toStartOfHour"), Some(HUMP));
        assert_eq!(score("qte", "quantileTDigestExact"), Some(HUMP));
        assert_eq!(score("ui", "user_id"), Some(HUMP));
        assert_eq!(score("ob", "ORDER BY"), Some(HUMP));
        assert_eq!(score("Hour", "toStartOfHour"), Some(HUMP));
        assert_eq!(score("tartOf", "toStartOfHour"), Some(SUBSTRING));
        assert_eq!(score("tsr", "toStartOfHour"), Some(SUBSEQUENCE));
        assert_eq!(score("xyz", "toStartOfHour"), None);
        assert_eq!(score("toStartOfHourX", "toStartOfHour"), None);
    }

    #[test]
    fn word_starts_split_camel_snake_and_runs() {
        let mut s = [0; 32];
        let n = word_starts(b"quantileTDigestExact", &mut s);
        assert_eq!(&s[..n], &[0, 8, 9, 15]);
        let n = word_starts(b"user_id2", &mut s);
        assert_eq!(&s[..n], &[0, 5, 7]);
    }
}
