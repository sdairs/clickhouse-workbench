//! A side scanner for what `vte`/alacritty drop: OSC 7 (cwd), OSC 9 and 777 (notifications),
//! and the older alt-screen modes 47 and 1047 (alacritty only knows 1049).
//!
//! It sees the same bytes as the parser, keeps at most [`MAX_OSC`] bytes of one sequence, and
//! never alters the stream; alt-screen switches come back as byte offsets so the backend can
//! apply them at the right point.
use std::path::PathBuf;

use crate::snapshot::TermEvent;

const MAX_OSC: usize = 8 * 1024;

#[derive(Default)]
pub(crate) struct OscScanner {
    state: State,
    buf: Vec<u8>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum State {
    #[default]
    Ground,
    Esc,
    /// Collecting an OSC body we care about.
    Body,
    /// An OSC we ignore (or overflowed): skip to its terminator.
    Skip,
    /// ESC seen inside an OSC (maybe ST).
    BodyEsc,
    SkipEsc,
    /// Inside `CSI … final`.
    Csi,
}

/// The longest CSI parameter string kept.
const MAX_CSI: usize = 64;

/// An alt-screen switch (mode 47/1047) ending at byte `end` of the scanned chunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AltSwitch {
    pub(crate) end: usize,
    pub(crate) enter: bool,
}

impl OscScanner {
    pub(crate) fn scan(
        &mut self,
        bytes: &[u8],
        out: &mut Vec<TermEvent>,
        alt: &mut Vec<AltSwitch>,
    ) {
        // Fast path: nothing pending and no ESC in the chunk.
        if self.state == State::Ground && memchr_esc(bytes).is_none() {
            return;
        }
        for (i, &b) in bytes.iter().enumerate() {
            self.state = match (self.state, b) {
                (State::Esc | State::BodyEsc | State::SkipEsc, b'[') => {
                    self.buf.clear();
                    State::Csi
                }
                (State::Csi, 0x1b) => State::Esc,
                (State::Csi, 0x20..=0x3f) => {
                    if self.buf.len() < MAX_CSI {
                        self.buf.push(b);
                    }
                    State::Csi
                }
                (State::Csi, 0x40..=0x7e) => {
                    if let Some(enter) = self.alt_switch(b) {
                        alt.push(AltSwitch { end: i + 1, enter });
                    }
                    State::Ground
                }
                (State::Csi, 0x18 | 0x1a) => State::Ground,
                (State::Csi, _) => State::Csi,
                (State::Ground, 0x1b) => State::Esc,
                (State::Ground, _) => State::Ground,
                (State::Esc, b']') => {
                    self.buf.clear();
                    State::Body
                }
                (State::Esc, 0x1b) => State::Esc,
                (State::Esc, _) => State::Ground,
                (State::Body, 0x07) => {
                    self.finish(out);
                    State::Ground
                }
                (State::Body, 0x1b) => State::BodyEsc,
                (State::Body, 0x18 | 0x1a) => State::Ground,
                (State::Body, b) => {
                    self.buf.push(b);
                    if self.buf.len() > MAX_OSC || !self.interesting_prefix() {
                        State::Skip
                    } else {
                        State::Body
                    }
                }
                (State::BodyEsc, b'\\') => {
                    self.finish(out);
                    State::Ground
                }
                (State::BodyEsc, b']') => {
                    self.buf.clear();
                    State::Body
                }
                (State::BodyEsc, _) => State::Ground,
                (State::Skip, 0x07 | 0x18 | 0x1a) => State::Ground,
                (State::Skip, 0x1b) => State::SkipEsc,
                (State::Skip, _) => State::Skip,
                (State::SkipEsc, b']') => {
                    self.buf.clear();
                    State::Body
                }
                (State::SkipEsc, _) => State::Ground,
            };
        }
    }

    /// `CSI ? … 47|1047 … h/l`.
    fn alt_switch(&self, fin: u8) -> Option<bool> {
        let enter = match fin {
            b'h' => true,
            b'l' => false,
            _ => return None,
        };
        let params = self.buf.strip_prefix(b"?")?;
        params
            .split(|&c| c == b';')
            .any(|p| p == b"47" || p == b"1047")
            .then_some(enter)
    }

    /// Whether the collected bytes can still start `7;`, `9;` or `777;`.
    fn interesting_prefix(&self) -> bool {
        let b = &self.buf[..self.buf.len().min(4)];
        [&b"7;"[..], b"9;", b"777;"]
            .iter()
            .any(|p| p.starts_with(b) || b.starts_with(p))
    }

    fn finish(&mut self, out: &mut Vec<TermEvent>) {
        let body = String::from_utf8_lossy(&self.buf).into_owned();
        self.buf.clear();
        if let Some(rest) = body.strip_prefix("7;") {
            if let Some(path) = file_url_path(rest) {
                out.push(TermEvent::Cwd(path));
            }
        } else if let Some(rest) = body.strip_prefix("777;notify;") {
            let (title, body) = rest.split_once(';').unwrap_or((rest, ""));
            out.push(TermEvent::Notification {
                title: title.to_owned(),
                body: body.to_owned(),
            });
        } else if let Some(rest) = body.strip_prefix("9;") {
            // ConEmu's OSC 9;<n>;… subcommands (progress and friends) are not notifications.
            let conemu = rest
                .split_once(';')
                .is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
                || (!rest.is_empty() && rest.bytes().all(|c| c.is_ascii_digit()));
            if !conemu {
                out.push(TermEvent::Notification {
                    title: String::new(),
                    body: rest.to_owned(),
                });
            }
        }
    }
}

fn memchr_esc(bytes: &[u8]) -> Option<usize> {
    bytes.iter().position(|&b| b == 0x1b)
}

/// `file://host/path` (percent-encoded) → `/path`. A bare absolute path is accepted too.
fn file_url_path(url: &str) -> Option<PathBuf> {
    let path = if let Some(rest) = url.strip_prefix("file://") {
        &rest[rest.find('/')?..]
    } else if url.starts_with('/') {
        url
    } else {
        return None;
    };
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    Some(PathBuf::from(String::from_utf8_lossy(&out).into_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(chunks: &[&[u8]]) -> Vec<TermEvent> {
        let mut s = OscScanner::default();
        let mut out = Vec::new();
        let mut alt = Vec::new();
        for c in chunks {
            s.scan(c, &mut out, &mut alt);
        }
        out
    }

    #[test]
    fn cwd_split_across_chunks() {
        let ev = scan(&[b"ab\x1b]7;file://host/tmp/a%20b", b"/c\x1b\\x"]);
        assert_eq!(ev, vec![TermEvent::Cwd(PathBuf::from("/tmp/a b/c"))]);
    }

    #[test]
    fn notifications() {
        let ev = scan(&[b"\x1b]9;Build done\x07\x1b]777;notify;Claude;Needs input\x1b\\"]);
        assert_eq!(
            ev,
            vec![
                TermEvent::Notification {
                    title: String::new(),
                    body: "Build done".into()
                },
                TermEvent::Notification {
                    title: "Claude".into(),
                    body: "Needs input".into()
                },
            ]
        );
    }

    #[test]
    fn alt_screen_47_and_1047() {
        let mut s = OscScanner::default();
        let (mut out, mut alt) = (Vec::new(), Vec::new());
        s.scan(b"a\x1b[?47hb\x1b[?10", &mut out, &mut alt);
        s.scan(b"47l\x1b[?1049h\x1b[?25;1047h", &mut out, &mut alt);
        assert_eq!(
            alt,
            vec![
                AltSwitch {
                    end: 7,
                    enter: true
                },
                AltSwitch {
                    end: 3,
                    enter: false
                },
                AltSwitch {
                    end: 22,
                    enter: true
                },
            ]
        );
    }

    #[test]
    fn ignores_other_osc_and_conemu_progress() {
        let ev = scan(&[b"\x1b]0;title\x07\x1b]9;4;1;50\x07\x1b]8;;http://x\x1b\\"]);
        assert!(ev.is_empty());
    }
}
