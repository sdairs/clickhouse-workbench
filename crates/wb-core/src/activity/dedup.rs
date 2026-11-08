//! From records to events (WB-046 "Dedup and linking"). Identity is `(source, key)`, so the same
//! DDL read from three replicas, or a record read twice, is one record before this runs. Then:
//!
//! - (a) a command log record and a journal entry of one invocation (same `invocation_id`, else
//!   an `app:workbench` entry with the same command path starting within 1 s) are one event; the
//!   command log's actor wins.
//! - (b) a chctl mutation on a Cloud service (command log or journal) and a Cloud activity entry
//!   of the type it produces for the same service within 120 s are one event with both records:
//!   the chctl actor is kept, Cloud adds the server-side time.
//! - (c) DDL rows linked to a journal `local client` / `cloud service query` entry (rules 4 and 7)
//!   are children of that entry's event, which exists only for them.
//!
//! [`derive`] is a pure function of the records, so the result never depends on arrival order.

use std::collections::HashMap;

use wb_chctl::CommandRecord;

use super::attribution::{self, Attribution};
use super::sources::{command_kind, command_path, command_target, produces};
use super::summary;
use super::{
    ActivityEvent, ActivityKind, Actor, CloudActivity, Confidence, Context, DdlRow, EventId,
    JournalEntry, SECOND, SourceKind, SourceRecord, Ts, short_id, sources, ts_of,
};
use crate::TargetId;

/// How far apart a chctl mutation and its Cloud activity entry may be.
pub const CLOUD_WINDOW: Ts = 120 * SECOND;
/// How far apart a command record and an unlinked `app:workbench` journal entry may start.
pub const ARGV_WINDOW: Ts = SECOND;

/// A command record's one-line summary in the form its outcome asks for (FU-17: "started dev",
/// "couldn't start dev: port in use"); a command the mapper doesn't know is the command itself.
pub fn command_summary(r: &CommandRecord, ctx: &Context) -> String {
    match summary::of_args(&r.args, &|id| ctx.names.get(id).cloned()) {
        Some(p) => summary::text(&p, &sources::command_log::outcome(r)),
        None => crate::command_log::command_text(r),
    }
}

/// A target's name for summaries: a Cloud id's name from `ctx.names` (else its short id), a
/// local server's name.
pub fn target_name(t: &TargetId, ctx: &Context) -> String {
    match t {
        TargetId::CloudService { id, .. } | TargetId::CloudPostgres { id, .. } => {
            ctx.names.get(id).cloned().unwrap_or_else(|| short_id(id))
        }
        TargetId::LocalClickHouse { name, .. } => name.clone(),
        TargetId::LocalPostgres { key, .. } => key.clone(),
        TargetId::Remote { id } => short_id(&id.to_string()),
    }
}

fn event(
    rec: SourceRecord,
    at: Ts,
    a: Attribution,
    target: Option<TargetId>,
    kind: ActivityKind,
    summary: String,
    outcome: super::Outcome,
) -> ActivityEvent {
    ActivityEvent {
        id: rec.event_id(),
        at,
        session: a.actor.session(),
        actor: a.actor,
        confidence: a.confidence,
        why: a.why,
        target,
        kind,
        summary,
        outcome,
        sources: vec![rec],
        children: Vec::new(),
        parent: None,
    }
}

/// A journal entry through the same mapper as command records ("started test", "scaled
/// prod-eu"); a command it doesn't know is "clickhousectl <command> <target>".
pub fn journal_summary(j: &JournalEntry, ctx: &Context) -> String {
    let target = j.target().map(|t| target_name(&t, ctx));
    let words: Vec<&str> = j.command.split_whitespace().collect();
    match summary::of_path(&words, target.as_deref()) {
        Some(p) => summary::text(&p, &j.outcome()),
        None => match target {
            Some(t) => format!("clickhousectl {} {t}", j.command),
            None => format!("clickhousectl {}", j.command),
        },
    }
}

fn journal_event(j: &JournalEntry, a: Attribution, ctx: &Context) -> ActivityEvent {
    event(
        SourceRecord::Journal(j.clone()),
        j.started_at(),
        a,
        j.target(),
        command_kind(&j.command),
        journal_summary(j, ctx),
        j.outcome(),
    )
}

fn cloud_summary(c: &CloudActivity, ctx: &Context) -> String {
    let verb = sources::cloud::verb(c.activity.kind());
    match c.target() {
        Some(t) => format!("{verb} {}", target_name(&t, ctx)),
        None => verb,
    }
}

/// Every event from `records`, newest first, at most `capacity` (the oldest dropped).
pub fn derive(records: &[&SourceRecord], ctx: &Context, capacity: usize) -> Vec<ActivityEvent> {
    let mut commands: Vec<&CommandRecord> = Vec::new();
    let mut journal: Vec<&JournalEntry> = Vec::new();
    let mut cloud: Vec<&CloudActivity> = Vec::new();
    let mut ddl: Vec<&DdlRow> = Vec::new();
    for r in records {
        match r {
            // A command is logged when it ends (FU-17): a running one isn't an event yet.
            SourceRecord::Command(c) if c.mutating && c.outcome.is_finished() => commands.push(c),
            SourceRecord::Command(_) => {}
            SourceRecord::Journal(j) => journal.push(j),
            SourceRecord::Cloud(c) => cloud.push(c),
            SourceRecord::Ddl(d) => ddl.push(d),
        }
    }
    commands.sort_by_key(|c| (c.started_at, c.invocation_id));
    journal.sort_by(|a, b| (a.started_at(), &a.id).cmp(&(b.started_at(), &b.id)));
    cloud.sort_by_key(|c| (c.at(), c.activity.id.clone()));
    ddl.sort_by_key(|d| (d.row.at(), d.target.key()));

    let mut events: Vec<ActivityEvent> = Vec::new();
    let mut by_invocation: HashMap<String, usize> = HashMap::new();

    // Rule 1: the command log.
    for c in &commands {
        let path = command_path(&c.args);
        by_invocation.insert(c.invocation_id.to_string(), events.len());
        events.push(event(
            SourceRecord::Command((*c).clone()),
            ts_of(c.started_at),
            attribution::command(c),
            command_target(&c.args, c.cwd.as_deref()),
            command_kind(&path),
            command_summary(c, ctx),
            sources::command_log::outcome(c),
        ));
    }

    // Rule 2 and dedup (a): the journal.
    let mut journal_events: HashMap<String, usize> = HashMap::new();
    for j in &journal {
        if let Some(inv) = &j.invocation_id
            && let Some(&i) = by_invocation.get(inv)
        {
            events[i].sources.push(SourceRecord::Journal((*j).clone()));
            continue;
        }
        let Some(a) = attribution::journal(j, ctx) else {
            // `app:workbench` without its invocation id: the same command path within 1 s.
            let at = j.started_at();
            if let Some(i) = events.iter().position(|e| {
                matches!(e.sources.first(), Some(SourceRecord::Command(c))
                    if command_path(&c.args) == j.command && (ts_of(c.started_at) - at).abs() <= ARGV_WINDOW)
                    && !e.has(SourceKind::Journal)
            }) {
                events[i].sources.push(SourceRecord::Journal((*j).clone()));
            }
            continue;
        };
        if j.mutating && !j.running() {
            journal_events.insert(j.id.clone(), events.len());
            events.push(journal_event(j, a, ctx));
        }
    }

    // Dedup (b): Cloud activity.
    for c in &cloud {
        let kind = c.activity.kind();
        let at = c.at();
        let service = c.activity.service_id.as_deref();
        let best = events
            .iter()
            .enumerate()
            .filter(|(_, e)| !e.has(SourceKind::Cloud))
            .filter(|(_, e)| match (&e.target, service) {
                (
                    Some(TargetId::CloudService { id, .. } | TargetId::CloudPostgres { id, .. }),
                    Some(s),
                ) => id == s,
                _ => false,
            })
            .filter(|(_, e)| {
                let path = match e.sources.first() {
                    Some(SourceRecord::Command(r)) => command_path(&r.args),
                    Some(SourceRecord::Journal(j)) => j.command.clone(),
                    _ => return false,
                };
                produces(&path, kind)
            })
            .map(|(i, e)| (i, (at - e.at).abs()))
            .filter(|(_, d)| *d <= CLOUD_WINDOW)
            .min_by_key(|(_, d)| *d)
            .map(|(i, _)| i);
        match best {
            Some(i) => events[i].sources.push(SourceRecord::Cloud((*c).clone())),
            None => events.push(event(
                SourceRecord::Cloud((*c).clone()),
                at,
                attribution::cloud(c, ctx),
                c.target(),
                c.kind(),
                cloud_summary(c, ctx),
                super::Outcome::Ok,
            )),
        }
    }

    // DDL, and dedup (c): children of the journal entry they ran under.
    for d in &ddl {
        let Some(a) = attribution::ddl(d, ctx, &journal) else {
            continue;
        };
        let link = a.link.clone();
        let inferred = a.confidence == Confidence::Inferred;
        let mut ev = event(
            SourceRecord::Ddl((*d).clone()),
            d.row.at(),
            a,
            Some(d.target.clone()),
            d.row.kind(),
            d.row.summary_text(),
            d.row.outcome(),
        );
        if let Some(entry) = link.and_then(|id| journal.iter().find(|j| j.id == id).copied()) {
            let parent = match journal_events.get(&entry.id) {
                Some(&i) => i,
                None => {
                    let a = attribution::journal(entry, ctx).unwrap_or(Attribution {
                        actor: Actor::Workbench,
                        confidence: Confidence::Exact,
                        why: None,
                        link: None,
                        rule: 2,
                    });
                    journal_events.insert(entry.id.clone(), events.len());
                    let mut p = journal_event(entry, a, ctx);
                    p.kind = ev.kind;
                    events.push(p);
                    events.len() - 1
                }
            };
            let p = &mut events[parent];
            ev.parent = Some(p.id.clone());
            p.children.push(ev.id.clone());
            if inferred {
                p.confidence = Confidence::Inferred;
                p.why.clone_from(&ev.why);
            }
            if p.children.len() == 1 {
                p.summary = ev.summary.clone();
                if ev.outcome.failed() {
                    p.outcome = ev.outcome.clone();
                }
            } else {
                p.summary = format!(
                    "{} (+{} more)",
                    p.summary.split(" (+").next().unwrap_or_default(),
                    p.children.len() - 1
                );
            }
        }
        events.push(ev);
    }

    events.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| b.id.cmp(&a.id)));
    if events.len() > capacity {
        events.truncate(capacity);
        // A child whose parent fell off keeps no dangling link (and the reverse).
        let ids: std::collections::HashSet<EventId> = events.iter().map(|e| e.id.clone()).collect();
        for e in &mut events {
            if e.parent.as_ref().is_some_and(|p| !ids.contains(p)) {
                e.parent = None;
            }
            e.children.retain(|c| ids.contains(c));
        }
    }
    events
}
