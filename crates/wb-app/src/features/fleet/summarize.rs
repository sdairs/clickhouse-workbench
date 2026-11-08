//! `summarize(&CommandRecord)`: one lowercase phrase for a lifecycle command in the form its
//! outcome asks for ("started test", "couldn't start dev: port in use", "create x: outcome
//! unknown"). The phrasing is `wb_core::activity::summary`'s, the one mapper the timeline, the
//! Service page's Activity tab and this strip share (FU-17). Anything it doesn't know is the
//! command itself (`clickhousectl …`, value-redacted as the command log shows it).
//!
//! A Cloud id is the service's name when the caller's lookup knows it (the inventory,
//! [`summarize_named`]), else its first eight characters ("deleted 4b1e0c2d…").

use wb_chctl::CommandRecord;
use wb_core::activity::sources::command_log;
use wb_core::activity::summary;
use wb_core::command_log::command_text;

/// The phrase for `r` (see the module docs), Cloud ids shortened.
#[cfg(test)]
pub fn summarize(r: &CommandRecord) -> String {
    summarize_named(r, &|_| None)
}

/// The phrase for `r`, Cloud ids named by `name` (the short id when it returns `None`).
pub fn summarize_named(r: &CommandRecord, name: &dyn Fn(&str) -> Option<String>) -> String {
    match summary::of_args(&r.args, name) {
        Some(p) => summary::text(&p, &command_log::outcome(r)),
        None => command_text(r),
    }
}

/// The done form for a known command's argv, `None` for anything else.
pub fn known(args: &[String]) -> Option<String> {
    summary::of_args(args, &|_| None).map(|p| p.done)
}
