//! Paste: normal clipboard paste and non-submitting draft paste (D-22).
use crate::snapshot::Modes;

const START: &str = "\x1b[200~";
const END: &str = "\x1b[201~";

/// Removes embedded bracketed-paste delimiters, including nested smuggling sequences like
/// `\x1b[20\x1b[201~1~`, so pasted text can never escape the bracket and run as typed input.
fn strip_bracket_markers(input: &str) -> String {
    let mut body = input.to_owned();
    while body.contains(END) || body.contains(START) {
        body = body.replace(END, "").replace(START, "");
    }
    body
}

/// The bytes to write for pasting `text`. The writer thread sends large pastes in 64 KiB chunks.
pub fn paste(text: &str, m: &Modes) -> Vec<u8> {
    let normalised = text.replace("\r\n", "\r").replace('\n', "\r");
    if !m.bracketed_paste {
        return normalised.into_bytes();
    }
    // A pasted end marker would let the text escape the bracket and run as typed input.
    let body = strip_bracket_markers(&normalised);
    let mut out = Vec::with_capacity(body.len() + START.len() + END.len());
    out.extend_from_slice(START.as_bytes());
    out.extend_from_slice(body.as_bytes());
    out.extend_from_slice(END.as_bytes());
    out
}

/// Encodes `text` for draft injection into a terminal without auto-submitting (D-22).
///
/// - Strips embedded `\x1b[200~` and `\x1b[201~` sequences to prevent bracketed-paste breakout.
/// - Collapses `\r\n` and `\r` to `\n`, then strips all trailing `\r` / `\n` so the draft never
///   auto-submits.
/// - Returns an empty `Vec` when nothing remains after sanitization and trimming.
/// - When `bracketed_paste_mode` is `true`, wraps the payload in `\x1b[200~` … `\x1b[201~`.
/// - When `bracketed_paste_mode` is `false`, flattens internal newlines into single spaces so an
///   unbracketed shell or prompt cannot execute intermediate lines.
pub fn encode_draft_paste(text: &str, bracketed_paste_mode: bool) -> Vec<u8> {
    let sanitized = strip_bracket_markers(text);
    let normalised = sanitized.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalised.trim_end_matches('\n');
    if trimmed.is_empty() {
        return Vec::new();
    }
    if bracketed_paste_mode {
        let mut out = Vec::with_capacity(trimmed.len() + START.len() + END.len());
        out.extend_from_slice(START.as_bytes());
        out.extend_from_slice(trimmed.as_bytes());
        out.extend_from_slice(END.as_bytes());
        return out;
    }
    let mut flattened = String::with_capacity(trimmed.len());
    let mut prev_newline = false;
    for ch in trimmed.chars() {
        if ch == '\n' {
            if !prev_newline {
                flattened.push(' ');
                prev_newline = true;
            }
        } else {
            flattened.push(ch);
            prev_newline = false;
        }
    }
    flattened.into_bytes()
}
