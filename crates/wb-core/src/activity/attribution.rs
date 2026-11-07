//! Who did it (WB-046 "Attribution"): the first rule that matches wins, and every answer says
//! whether it is exact or a guess.
//!
//! 1. A command log record (`mutating`, `actor = "app:workbench"`) → **You** (app mutations are
//!    clicked by a person); exact.
//! 2. A journal entry → its `actor.id` in CHG-02's vocabulary (`agent:<p>` → Agent, `human` →
//!    You, `app:workbench` → dropped as a duplicate of 1, `ci` → Unknown "CI", `unknown` →
//!    Unknown), its `session` linked when it is a dock session; exact.
//! 3. A `query_log` row whose `query_id` this app ran (WB-028's history, `HttpDirect` only) → You
//!    (SQL editor); exact. A row starting `/* chwb:` is the app's own and never an event.
//! 4. A `log_comment` of `{"chctl": "<invocation_id>", "actor": …, "session": …}` (CHG-02's
//!    opt-in correlation) → that actor, linked to the journal entry with that invocation; exact.
//! 5. A user agent with `(agent=<id>)` → Agent(id); the session is inferred when exactly one dock
//!    session of that profile was running then.
//! 6. Cloud `actorType`: `system` → Cloud, `support` → ClickHouse support, `user` with a browser
//!    user agent → Cloud console (`actorDetails`), `api` → API key (`actorId`); exact.
//! 7. Native-protocol DDL from this machine (host name and OS user match) while exactly one dock
//!    agent session had a journal `local client` entry for that target within ±5 s → that session,
//!    inferred; while agent sessions were merely running → Unknown "this machine, during …".
//! 8. Otherwise Unknown, with `user`, `client_name` and `address` as the hint.

use uuid::Uuid;
use wb_chctl::CommandRecord;
use wb_chctl::models::activity::ActorType;

use super::sources::journal::LINK_SLACK;
use super::{
    Actor, CloudActivity, Confidence, Context, DdlRow, JournalEntry, Ts, session_label, ts_of,
};
use crate::agents::AgentSessionInfo;

/// An attribution: the actor, how sure, why (for a guess), and for DDL the journal entry it ran
/// under.
#[derive(Clone, Debug, PartialEq)]
pub struct Attribution {
    pub actor: Actor,
    pub confidence: Confidence,
    pub why: Option<String>,
    /// The journal entry (`id`) a DDL statement ran under (rules 4 and 7).
    pub link: Option<String>,
    /// Which rule matched (1–8), for tests and the inspector.
    pub rule: u8,
}

impl Attribution {
    fn exact(actor: Actor, rule: u8) -> Self {
        Attribution {
            actor,
            confidence: Confidence::Exact,
            why: None,
            link: None,
            rule,
        }
    }
}

/// Rule 1.
pub fn command(_r: &CommandRecord) -> Attribution {
    Attribution::exact(Actor::You, 1)
}

/// CHG-02's actor vocabulary. `None` for `app:workbench` (a duplicate of the command log).
pub fn vocabulary(id: &str, session: Option<&str>, ctx: &Context) -> Option<Actor> {
    let session = session
        .and_then(|s| Uuid::parse_str(s).ok())
        .filter(|s| ctx.sessions.iter().any(|x| x.session == *s));
    Some(match id {
        "human" => Actor::You,
        "app:workbench" => return None,
        "ci" => Actor::Unknown {
            hint: "CI".to_owned(),
        },
        a => match (a.strip_prefix("agent:"), a.strip_prefix("app:")) {
            (Some(p), _) if !p.is_empty() => Actor::Agent {
                id: p.to_owned(),
                session,
            },
            (_, Some(name)) if !name.is_empty() => Actor::Unknown {
                hint: format!("app {name}"),
            },
            _ => Actor::Unknown {
                hint: String::new(),
            },
        },
    })
}

/// Rule 2. `None`: dropped (`app:workbench`, which the command log already has).
pub fn journal(e: &JournalEntry, ctx: &Context) -> Option<Attribution> {
    vocabulary(&e.actor.id, e.session.as_deref(), ctx).map(|a| Attribution::exact(a, 2))
}

/// `claude-code` from a user agent ending `(agent=claude-code)`.
pub fn agent_in_user_agent(ua: &str) -> Option<&str> {
    let i = ua.find("(agent=")?;
    let rest = &ua[i + "(agent=".len()..];
    let id = &rest[..rest.find(')')?];
    (!id.is_empty()).then_some(id)
}

/// Whether `s` was running at `at`.
fn running_at(s: &AgentSessionInfo, at: Ts) -> bool {
    ts_of(s.started) <= at && s.ended.is_none_or(|e| ts_of(e) >= at)
}

/// Rule 5's session: the one dock session of `profile` running at `at`, if exactly one.
fn only_session<'a>(ctx: &'a Context, profile: &str, at: Ts) -> Option<&'a AgentSessionInfo> {
    let mut it = ctx
        .sessions
        .iter()
        .filter(|s| s.profile == profile && running_at(s, at));
    let one = it.next()?;
    it.next().is_none().then_some(one)
}

fn rule5(ua: &str, at: Ts, ctx: &Context) -> Option<Attribution> {
    let id = agent_in_user_agent(ua)?;
    Some(match only_session(ctx, id, at) {
        Some(s) => Attribution {
            actor: Actor::Agent {
                id: id.to_owned(),
                session: Some(s.session),
            },
            confidence: Confidence::Inferred,
            why: Some(format!(
                "the session is a guess: one {id} session ({}) was running then",
                session_label(s)
            )),
            link: None,
            rule: 5,
        },
        None => Attribution::exact(
            Actor::Agent {
                id: id.to_owned(),
                session: None,
            },
            5,
        ),
    })
}

/// A browser's user agent (the Cloud console).
pub fn is_browser(ua: &str) -> bool {
    ua.starts_with("Mozilla/")
}

/// Rules 5 and 6 for a Cloud activity entry.
pub fn cloud(c: &CloudActivity, ctx: &Context) -> Attribution {
    let a = &c.activity;
    let ua = a.user_agent.as_deref().unwrap_or("");
    if let Some(at) = rule5(ua, c.at(), ctx) {
        return at;
    }
    let actor = match &a.actor_type {
        Some(ActorType::System) => Actor::CloudSystem,
        Some(ActorType::Support) => Actor::CloudSupport,
        Some(ActorType::User) if is_browser(ua) => Actor::CloudConsole {
            user: a.actor_details.clone().filter(|d| !d.is_empty()),
        },
        Some(ActorType::Api) => Actor::ApiKey {
            key_id: a.actor_id.clone().unwrap_or_default(),
        },
        Some(ActorType::User) => {
            return Attribution::exact(
                Actor::Unknown {
                    hint: format!(
                        "Cloud user {}",
                        a.actor_details.as_deref().unwrap_or_default()
                    )
                    .trim()
                    .to_owned(),
                },
                8,
            );
        }
        Some(ActorType::Unknown(t)) => {
            return Attribution::exact(Actor::Unknown { hint: t.clone() }, 8);
        }
        None => {
            return Attribution::exact(
                Actor::Unknown {
                    hint: String::new(),
                },
                8,
            );
        }
    };
    Attribution::exact(actor, 6)
}

/// `{"chctl": "<invocation_id>", "actor": "...", "session": "..."}` from a `log_comment`.
pub fn correlation(log_comment: &str) -> Option<(String, String, Option<String>)> {
    let v: serde_json::Value = serde_json::from_str(log_comment.trim()).ok()?;
    let inv = v.get("chctl")?.as_str()?.to_owned();
    let actor = v
        .get("actor")
        .and_then(|a| a.as_str())
        .unwrap_or("unknown")
        .to_owned();
    let session = v.get("session").and_then(|s| s.as_str()).map(str::to_owned);
    Some((inv, actor, session))
}

/// Rules 3, 4, 5, 7, 8 for a DDL row. `journal` is every journal entry the store holds. `None`
/// for the app's own statements (never an event).
pub fn ddl(d: &DdlRow, ctx: &Context, journal: &[&JournalEntry]) -> Option<Attribution> {
    let r = &d.row;
    if r.is_app_internal() {
        return None;
    }
    // 3. The SQL editor's own run (HttpDirect sends its query_id).
    if ctx.app_query_ids.contains(&r.query_id) {
        return Some(Attribution::exact(Actor::You, 3));
    }
    // 4. chctl's correlation comment.
    if let Some((inv, actor, session)) = correlation(&r.log_comment) {
        let actor = vocabulary(&actor, session.as_deref(), ctx).unwrap_or(Actor::You);
        let link = journal
            .iter()
            .find(|j| j.invocation_id.as_deref() == Some(inv.as_str()))
            .map(|j| j.id.clone());
        return Some(Attribution {
            actor,
            confidence: Confidence::Exact,
            why: None,
            link,
            rule: 4,
        });
    }
    // 5. chctl's user agent under a detected agent.
    if let Some(a) = rule5(&r.http_user_agent, r.at(), ctx) {
        return Some(a);
    }
    // 7. Native protocol from this machine.
    let here = r.native()
        && ctx
            .host_name
            .as_deref()
            .is_some_and(|h| h == r.client_hostname)
        && ctx.os_user.as_deref().is_some_and(|u| u == r.os_user);
    if here {
        let at = r.at();
        let hits: Vec<(&JournalEntry, &AgentSessionInfo)> = journal
            .iter()
            .filter(|j| j.runs_sql() && j.target().as_ref() == Some(&d.target))
            .filter(|j| j.covers(at, LINK_SLACK))
            .filter_map(|j| {
                let sid = Uuid::parse_str(j.session.as_deref()?).ok()?;
                let s = ctx.sessions.iter().find(|s| s.session == sid)?;
                j.actor.id.starts_with("agent:").then_some((*j, s))
            })
            .collect();
        let mut sessions: Vec<Uuid> = hits.iter().map(|(_, s)| s.session).collect();
        sessions.sort();
        sessions.dedup();
        if sessions.len() == 1
            && let Some((j, s)) = hits.first()
        {
            return Some(Attribution {
                actor: Actor::Agent {
                    id: s.profile.clone(),
                    session: Some(s.session),
                },
                confidence: Confidence::Inferred,
                why: Some(format!(
                    "matched by time: {} ran `local client` on this target within 5 s, from this machine",
                    session_label(s)
                )),
                link: Some(j.id.clone()),
                rule: 7,
            });
        }
        let during: Vec<String> = ctx
            .sessions
            .iter()
            .filter(|s| !s.actor.is_empty() && running_at(s, at))
            .map(session_label)
            .collect();
        if !during.is_empty() {
            return Some(Attribution::exact(
                Actor::Unknown {
                    hint: format!("this machine, during {}", during.join(", ")),
                },
                7,
            ));
        }
    }
    // 8. Unknown, with what the row says.
    Some(Attribution::exact(
        Actor::Unknown {
            hint: unknown_hint(r),
        },
        8,
    ))
}

/// "etl · clickhouse-connect/0.8.11 · 10.0.8.3".
pub fn unknown_hint(r: &super::QueryLogRow) -> String {
    let client = if r.client_name.is_empty() {
        r.http_user_agent
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_owned()
    } else {
        r.client_name.clone()
    };
    let address = r.address.strip_prefix("::ffff:").unwrap_or(&r.address);
    [r.user.as_str(), client.as_str(), address]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}
