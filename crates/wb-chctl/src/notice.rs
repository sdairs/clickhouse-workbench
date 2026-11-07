//! clickhousectl's update notice, stripped from stderr before anything reads it (FU-14).
//!
//! Without `--json`, chctl ends every command with a blank line and
//! "There is a new version of clickhousectl. Update with `clickhousectl update`." on stderr when
//! its cached update check found a newer release (`update::print_cached_update_notice`, gated by
//! `should_show_update_notice` in its `main.rs`). That line is not part of the command's result:
//! left in, it becomes the last stderr line and replaces the real error. This is the only place
//! that knows its text.

use std::borrow::Cow;

/// The notice's stable prefix (clickhousectl `src/update.rs`, `print_cached_update_notice`).
pub const UPDATE_NOTICE_PREFIX: &str = "There is a new version of clickhousectl";

/// Whether `line` is the update notice.
pub fn is_notice(line: &str) -> bool {
    line.trim_start().starts_with(UPDATE_NOTICE_PREFIX)
}

/// `stderr` without the update notice line(s) and the blank line chctl prints before each.
pub fn strip(stderr: &str) -> Cow<'_, str> {
    if !stderr.contains(UPDATE_NOTICE_PREFIX) {
        return Cow::Borrowed(stderr);
    }
    let mut kept: Vec<&str> = Vec::new();
    for line in stderr.split_inclusive('\n') {
        if is_notice(line) {
            if kept.last().is_some_and(|l| l.trim().is_empty()) {
                kept.pop();
            }
            continue;
        }
        kept.push(line);
    }
    Cow::Owned(kept.concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTICE: &str =
        "\nThere is a new version of clickhousectl. Update with `clickhousectl update`.\n";

    #[test]
    fn strips_the_notice_and_its_blank_line() {
        let stderr = format!("Error: Query API returned HTTP 403\n{NOTICE}");
        assert_eq!(strip(&stderr), "Error: Query API returned HTTP 403\n");
        assert_eq!(strip(NOTICE), "");
    }

    #[test]
    fn leaves_other_stderr_alone() {
        let s = "line one\n\nline two\n";
        assert!(matches!(strip(s), Cow::Borrowed(_)));
        assert_eq!(strip(s), s);
        assert!(!is_notice("Error: new version required"));
    }
}
