//! Paste: newlines normalised to `\r`, bracketed when mode 2004 is set.
use crate::snapshot::Modes;

const START: &str = "\x1b[200~";
const END: &str = "\x1b[201~";

/// The bytes to write for pasting `text`. The writer thread sends large pastes in 64 KiB chunks.
pub fn paste(text: &str, m: &Modes) -> Vec<u8> {
    let normalised = text.replace("\r\n", "\r").replace('\n', "\r");
    if !m.bracketed_paste {
        return normalised.into_bytes();
    }
    // A pasted end marker would let the text escape the bracket and run as typed input.
    let mut body = normalised;
    while body.contains(END) || body.contains(START) {
        body = body.replace(END, "").replace(START, "");
    }
    let mut out = Vec::with_capacity(body.len() + 12);
    out.extend_from_slice(START.as_bytes());
    out.extend_from_slice(body.as_bytes());
    out.extend_from_slice(END.as_bytes());
    out
}
