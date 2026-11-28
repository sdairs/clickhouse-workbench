//! Shared helpers for `--tree` integration tests.

/// Decodes Rune's percent-encoded `#!` path segments back to raw `/`-separated keys.
///
/// In Rune, an element key containing `/` (or starting with `#!`) is stored in `e["path"]` as
/// `#!<percent-encoded key>` so path segments remain unambiguous when split on `/`.
pub fn decode_path(path: &str) -> String {
    path.split('/')
        .map(|seg| match seg.strip_prefix("#!") {
            Some(enc) => percent_decode(enc),
            None => seg.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if let Some(decoded) = decode_escape(bytes, i) {
            out.push(decoded);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_owned())
}

fn decode_escape(bytes: &[u8], i: usize) -> Option<u8> {
    if bytes.get(i) != Some(&b'%') {
        return None;
    }
    let hi = hex(*bytes.get(i + 1)?)?;
    let lo = hex(*bytes.get(i + 2)?)?;
    Some((hi << 4) | lo)
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
