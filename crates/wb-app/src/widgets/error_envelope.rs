//! The one inline error envelope (02-ux "Error envelope", FU-08 8, FU-12 2): a ✕ title, a short
//! message, an expandable Details with the raw text in mono, guidance lines, and Retry. Every
//! action (Retry and any others) sits on one wrapping row aligned with the message, not indented
//! under the title's icon as `Card::action` would put it.

use rune::{El, row, text};
use rune_kit::{Card, Collapsible, Kit};

use crate::state::AppState;

/// What an envelope shows.
pub struct Envelope<'a> {
    /// The root's key; Details' text is `<key>/details`, the action row `<key>/actions`.
    pub key: &'a str,
    pub title: &'a str,
    /// One short line.
    pub message: &'a str,
    /// The raw text (API body, server exception), behind Details.
    pub details: Option<&'a str>,
    pub guidance: &'a [String],
    /// Whether Details is open.
    pub open: bool,
}

/// The envelope: `toggle` flips Details, `actions` (Retry first) sit under it.
pub fn build(
    k: &Kit,
    e: Envelope<'_>,
    toggle: impl Fn(&mut AppState) + 'static,
    actions: Vec<El>,
) -> El {
    let mut card = Card::new()
        .title(e.title.to_owned(), Some(k.glyph.close))
        .description(e.message.to_owned());
    if let Some(d) = e.details.filter(|d| !d.is_empty() && *d != e.message) {
        card = card.child(
            Collapsible::new("Details", e.open)
                .child(
                    text(d.to_owned())
                        .key(format!("{}/details", e.key))
                        .font(k.ty.mono)
                        .color(k.c.text_muted)
                        .wrap()
                        .selectable(true)
                        .selection_color(k.selection()),
                )
                .on_toggle(toggle)
                .build(k),
        );
    }
    for g in e.guidance {
        card = card.child(
            text(g.clone())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .wrap()
                .w_full(),
        );
    }
    if !actions.is_empty() {
        card = card.child(
            row()
                .key(format!("{}/actions", e.key))
                .w_full()
                .flex_wrap()
                .gap(8.0)
                .children(actions),
        );
    }
    rune::el()
        .key(e.key.to_owned())
        .role("alert")
        .label(format!("{}: {}", e.title, e.message))
        .w_full()
        .child(card.accent(k.c.danger.fg).build(k))
}

/// A server's or chctl's raw error as a short line and the rest: the first line, cut after its
/// first sentence when more follows. The whole text is the Details when it says more.
pub fn split(raw: &str) -> (String, Option<String>) {
    let first = raw.lines().next().unwrap_or_default().trim();
    let short = match first.find(". ") {
        Some(i) if i + 2 < first.len() => &first[..=i],
        _ => first,
    };
    let details = (short != raw.trim()).then(|| raw.trim().to_owned());
    (short.to_owned(), details)
}

/// A Cloud API failure as chctl words it, "API error (400 Bad Request): <reason>", as the
/// reason alone and the whole text (Details). Other text is [`split`].
pub fn split_api(raw: &str) -> (String, Option<String>) {
    match raw
        .strip_prefix("API error (")
        .and_then(|r| r.split_once("): "))
    {
        Some((_, reason)) if !reason.trim().is_empty() => {
            (reason.trim().to_owned(), Some(raw.trim().to_owned()))
        }
        _ => split(raw),
    }
}

#[cfg(test)]
mod tests {
    use super::{split, split_api};

    #[test]
    fn split_api_keeps_the_reason_and_the_raw_text() {
        let raw = "API error (400 Bad Request): Invalid size 'c6gd.huge' for region us-east-1";
        let (m, d) = split_api(raw);
        assert_eq!(m, "Invalid size 'c6gd.huge' for region us-east-1");
        assert_eq!(d.as_deref(), Some(raw));
        assert_eq!(split_api("Couldn't run clickhousectl").1, None);
    }

    #[test]
    fn split_keeps_the_first_sentence_and_the_whole_text_as_details() {
        let raw = "default: Not enough privileges. To execute this query, it's necessary to have the grant SHOW PROCESSLIST ON *.*";
        let (m, d) = split(raw);
        assert_eq!(m, "default: Not enough privileges.");
        assert_eq!(d.as_deref(), Some(raw));
        let (m, d) = split("HTTP request failed");
        assert_eq!(m, "HTTP request failed");
        assert_eq!(d, None);
        let (m, d) = split("Unknown table.\nStack trace: …");
        assert_eq!(m, "Unknown table.");
        assert!(d.is_some_and(|d| d.contains("Stack trace")));
    }
}
