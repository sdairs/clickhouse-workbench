//! The Stats pane: what `system.query_log` recorded for a finished statement, looked up by its
//! query id (`wb_query::query_log::lookup`), with honest handling of the log's flush delay.
//!
//! A local, non-`prod` target flushes the log first; every other target polls 1 s, 2 s, 4 s and
//! 8 s after the statement finished, showing "Waiting for the server's query log…". Not found by
//! then: "Not in query_log yet" and Retry, or, when `log_queries = 0`, that this server does not
//! log queries. A server with no `system.query_log` at all says so. A Query API run has no
//! ClickHouse query id: the pane offers "Find by text" (the newest `QueryFinish` of this user
//! with the statement's normalized hash), labelled "matched by query text".
//!
//! When the row lands, WB-027's final status line switches to the server's numbers (no `~`).

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use rune::{El, col, row, text};
use rune_kit::{Badge, Button, ButtonVariant, Cell, Collapsible, ControlSize, Table, TableColumn};
use wb_query::progress::StatsSource;
use wb_query::query_log::{
    EventUnit, QueryLogRow, event_descriptions, event_unit, flush_policy, is_missing_table,
    log_queries, lookup, lookup_by_text, order_events,
};
use wb_query::transport::Route;

use super::{EntryKey, Msg, current, current_key, current_mut, events_key, run_ctx};
use crate::feature::ViewCtx;
use crate::features::query::state::ResultEntry;
use crate::features::query::status::{fmt_bytes, fmt_elapsed, fmt_rows};
use crate::features::results::entries::spaced;
use crate::shell::TabId;
use crate::state::AppState;

pub const TABLE_KEY: &str = "explain-events";
/// Chips shown per list before "+N".
const CHIPS: usize = 4;
/// Event rows the table shows before it scrolls (the pane scrolls around it).
const EVENT_ROWS: usize = 12;

/// Where the Stats lookup stands.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum StatsLoad {
    #[default]
    Idle,
    /// The flush or the first lookup is out.
    Looking,
    /// Polling: the next lookup goes after `wait`.
    Waiting {
        wait: Duration,
    },
    Ready {
        row: Arc<QueryLogRow>,
        /// Found by the statement's text (a Query API run), not its query id.
        by_text: bool,
        /// ProfileEvents in display order.
        events: Arc<Vec<(String, u64)>>,
    },
    /// Not in the log after the whole schedule.
    NotYet {
        by_text: bool,
    },
    /// `log_queries = 0`.
    NotLogged,
    /// The server has no `system.query_log`.
    NoQueryLog,
    /// A Query API run: no ClickHouse query id to look up.
    NeedsText,
    Failed(String),
}

impl StatsLoad {
    pub fn pending(&self) -> bool {
        matches!(self, StatsLoad::Looking | StatsLoad::Waiting { .. })
    }
}

/// How a lookup ended, from the worker.
#[derive(Debug)]
pub enum Outcome {
    Found(Box<QueryLogRow>),
    NotYet,
    NotLogged,
    NoQueryLog,
    Failed(String),
}

pub enum StatsMsg {
    Waiting {
        key: EntryKey,
        generation: u64,
        wait: Duration,
    },
    Done {
        key: EntryKey,
        generation: u64,
        by_text: bool,
        outcome: Outcome,
    },
    Events {
        cache: String,
        result: Result<Vec<(String, String)>, String>,
    },
}

/// The pane is offered once the statement ended in a way the server logs.
pub fn available(e: &ResultEntry) -> bool {
    e.query_id.is_some() && super::logged_end(e)
}

/// Starts the active entry's lookup (`by_text`: the Query API's text match). True when the
/// state changed.
pub fn start(s: &mut AppState, key: &EntryKey, by_text: bool) -> bool {
    let Some((tab, e)) = super::active(s) else {
        return false;
    };
    let Some(ctx) = run_ctx(s, tab, e) else {
        return false;
    };
    let (qid, sql) = (e.query_id.clone().unwrap_or_default(), e.sql.to_string());
    let x = s.explain.entries.entry(key.clone()).or_default();
    if ctx.route == Route::QueryApi && !by_text {
        x.stats = StatsLoad::NeedsText;
        return true;
    }
    let generation = x.generation;
    let Some(h) = super::handle(s) else {
        return false;
    };
    let cache = events_key(&ctx.target.id, ctx.target.version.as_deref());
    let need_events =
        !s.explain.events.contains_key(&cache) && s.explain.events_loading.insert(cache.clone());
    let policy = flush_policy(&ctx.target.id, s.env_tags.tags.get(&ctx.target.id));
    let resolver = s.query.resolver.clone();
    let tx = s.explain.tx.clone();
    let wake = crate::services::wake(&s.services);
    if let Some(x) = s.explain.entries.get_mut(key) {
        x.stats = StatsLoad::Looking;
    }
    let key = key.clone();
    h.spawn(async move {
        let send = |m: StatsMsg| {
            let _ = tx.send(Msg::Stats(m));
            wake();
        };
        let t = match resolver(&ctx.target) {
            Ok(r) => r.transport,
            Err(e) => {
                send(StatsMsg::Done {
                    key,
                    generation,
                    by_text,
                    outcome: Outcome::Failed(e.to_string()),
                });
                return;
            }
        };
        let t = t.as_ref();
        let found = if by_text {
            let to = ctx.started + ctx.elapsed;
            lookup_by_text(t, &sql, ctx.started, to, ctx.cluster).await
        } else {
            let k = key.clone();
            let on_wait = |wait| {
                send(StatsMsg::Waiting {
                    key: k.clone(),
                    generation,
                    wait,
                })
            };
            lookup(t, &qid, ctx.started, ctx.cluster, policy, on_wait).await
        };
        let outcome = match found {
            Ok(Some(row)) => Outcome::Found(Box::new(row)),
            Ok(None) => match log_queries(t).await {
                Ok(false) => Outcome::NotLogged,
                _ => Outcome::NotYet,
            },
            Err(e) if is_missing_table(&e) => Outcome::NoQueryLog,
            Err(e) => Outcome::Failed(crate::features::schema::load::message(&e)),
        };
        let found = matches!(outcome, Outcome::Found(_));
        send(StatsMsg::Done {
            key,
            generation,
            by_text,
            outcome,
        });
        if need_events {
            let result = if found {
                event_descriptions(t)
                    .await
                    .map_err(|e| crate::features::schema::load::message(&e))
            } else {
                Err(String::new())
            };
            send(StatsMsg::Events { cache, result });
        }
    });
    true
}

/// Lands a worker message.
pub fn land(s: &mut AppState, m: StatsMsg) {
    match m {
        StatsMsg::Waiting {
            key,
            generation,
            wait,
        } => {
            if let Some(x) = s.explain.entries.get_mut(&key)
                && x.generation == generation
            {
                x.stats = StatsLoad::Waiting { wait };
            }
        }
        StatsMsg::Done {
            key,
            generation,
            by_text,
            outcome,
        } => {
            if s.explain
                .entries
                .get(&key)
                .is_none_or(|x| x.generation != generation)
            {
                return;
            }
            let load = match outcome {
                Outcome::Found(row) => {
                    status_from_log(s, &key, &row);
                    StatsLoad::Ready {
                        events: Arc::new(order_events(&row.profile_events)),
                        row: Arc::new(*row),
                        by_text,
                    }
                }
                Outcome::NotYet => StatsLoad::NotYet { by_text },
                Outcome::NotLogged => StatsLoad::NotLogged,
                Outcome::NoQueryLog => StatsLoad::NoQueryLog,
                Outcome::Failed(e) => StatsLoad::Failed(e),
            };
            if let Some(x) = s.explain.entries.get_mut(&key) {
                x.stats = load;
            }
        }
        StatsMsg::Events { cache, result } => {
            s.explain.events_loading.remove(&cache);
            if let Ok(v) = result {
                s.explain
                    .events
                    .insert(cache, Arc::new(v.into_iter().collect()));
            }
        }
    }
}

/// WB-027's final line shows the server's own numbers once the row is in (no `~`).
pub fn status_from_log(s: &mut AppState, key: &EntryKey, row: &QueryLogRow) {
    let Some(t) = s.query.tabs.get_mut(&key.tab) else {
        return;
    };
    let Some(e) = t
        .results
        .entries
        .iter_mut()
        .find(|e| EntryKey::of(key.tab, e) == *key)
    else {
        return;
    };
    let st = &mut e.status.stats;
    st.read_rows = row.read_rows;
    st.read_bytes = row.read_bytes;
    st.written_rows = row.written_rows;
    st.result_rows = row.result_rows;
    st.memory = row.memory;
    st.peak_memory = row.memory;
    st.server_elapsed = Some(Duration::from_millis(row.duration_ms));
    st.source = st.source.max(StatsSource::Summary);
}

fn retry(s: &mut AppState, by_text: bool) {
    let Some(key) = current_key(s) else {
        return;
    };
    if let Some(x) = s.explain.entries.get_mut(&key) {
        x.stats = StatsLoad::Idle;
    }
    if by_text {
        start(s, &key, true);
    }
}

fn note(k: &rune_kit::Kit, words: &str) -> El {
    text(words.to_owned())
        .key("explain/stats/note")
        .font(k.ty.small)
        .color(k.c.text_muted)
        .wrap()
        .w_full()
}

/// The pane's empty state: [`crate::shell::empty_state`] with the body and an optional action.
fn empty(k: &'static rune_kit::Kit, title: &str, body: &str, action: Option<El>) -> El {
    let mut detail = col()
        .gap(10.0)
        .center()
        .child(crate::shell::empty_detail(k, body));
    if let Some(a) = action {
        detail = detail.child(a);
    }
    col()
        .key("explain/stats/empty")
        .w_full()
        .h(180.0)
        .child(crate::shell::empty_state(
            k,
            "explain/stats/empty/state",
            title,
            detail,
        ))
}

fn button(k: &rune_kit::Kit, label: &str, key: &str, by_text: bool) -> El {
    Button::new(label.to_owned())
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Neutral)
        .on_press(move |s: &mut AppState| retry(s, by_text))
        .build(k)
        .key(key.to_owned())
}

/// The Stats pane for the active entry.
pub fn view(s: &AppState, _tab: TabId, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let x = current(s);
    let body = match &x.stats {
        StatsLoad::Idle | StatsLoad::Looking => {
            super::loading(vcx, "Reading the server's query log…", "explain/stats/waiting")
        }
        StatsLoad::Waiting { .. } => super::loading(
            vcx,
            "Waiting for the server's query log (written every few seconds)…",
            "explain/stats/waiting",
        ),
        // The shared empty state: title, body, action (FU-11 item 13).
        StatsLoad::NotYet { by_text } => empty(
            k,
            "Not in query_log yet",
            "The server writes its query log in the background; it may take a few more seconds.",
            Some(button(k, "Retry", "explain/stats/retry", *by_text)),
        ),
        StatsLoad::NotLogged => empty(
            k,
            "Queries aren't logged",
            "log_queries = 0 on this server, so system.query_log has no row for this run.",
            Some(button(k, "Re-run", "explain/stats/retry", false)),
        ),
        StatsLoad::NoQueryLog => empty(
            k,
            "This server keeps no query log",
            "system.query_log is not configured, so there are no stats to show.",
            None,
        ),
        StatsLoad::NeedsText => col()
            .gap(8.0)
            .padding(12.0)
            .child(note(
                k,
                "Query API runs carry no ClickHouse query id. Find the newest run of this statement in the query log by its text instead.",
            ))
            .child(row().child(button(k, "Find by text", "explain/stats/find-by-text", true))),
        StatsLoad::Failed(e) => col()
            .gap(8.0)
            .padding(12.0)
            .radius(k.radius.md)
            .fill(k.c.danger.bg)
            .child(
                text("Couldn't read the query log")
                    .font(k.ty.small_medium)
                    .color(k.c.danger.fg),
            )
            .child(note(k, e))
            .child(row().child(button(k, "Retry", "explain/stats/retry", false))),
        StatsLoad::Ready {
            row,
            by_text,
            events,
        } => ready(s, row, *by_text, events, vcx),
    };
    col()
        .key("explain/stats")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(10.0)
        .child(body)
}

fn fact(k: &rune_kit::Kit, key: &str, label: &str, value: String, ink: rune::Color) -> El {
    col()
        .key(key.to_owned())
        .gap(2.0)
        .child(
            text(label.to_owned())
                .font(k.ty.text_xsmall)
                .color(k.c.text_faint),
        )
        .child(
            text(value)
                .font(k.ty.small_medium.features("'tnum' 1"))
                .color(ink),
        )
}

fn facts(row_: &QueryLogRow, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let (outcome, ink) = if row_.finished() {
        ("✓ QueryFinish".to_owned(), k.c.success.fg)
    } else {
        (
            format!("✕ Code {} · {}", row_.exception_code, row_.kind),
            k.c.danger.fg,
        )
    };
    let base = k.c.text_base;
    let one = |n: u64| if n == 1 { "row" } else { "rows" };
    let top = row()
        .gap(20.0)
        .child(fact(k, "outcome", "Outcome", outcome, ink))
        .child(fact(
            k,
            "duration",
            "Duration",
            fmt_elapsed(Duration::from_millis(row_.duration_ms)),
            base,
        ))
        .child(fact(
            k,
            "memory",
            "Peak memory",
            fmt_bytes(row_.memory),
            base,
        ))
        .child(fact(
            k,
            "threads",
            "Threads",
            row_.peak_threads
                .map_or_else(|| "—".into(), |n| n.to_string()),
            base,
        ));
    let bottom = row()
        .gap(20.0)
        .child(fact(
            k,
            "read",
            "Read",
            format!(
                "{} {} · {}",
                fmt_rows(row_.read_rows),
                one(row_.read_rows),
                fmt_bytes(row_.read_bytes)
            ),
            base,
        ))
        .child(fact(
            k,
            "written",
            "Written",
            format!(
                "{} {} · {}",
                fmt_rows(row_.written_rows),
                one(row_.written_rows),
                fmt_bytes(row_.written_bytes)
            ),
            base,
        ))
        .child(fact(
            k,
            "result",
            "Result",
            format!(
                "{} {} · {}",
                fmt_rows(row_.result_rows),
                one(row_.result_rows),
                fmt_bytes(row_.result_bytes)
            ),
            base,
        ));
    col()
        .key("explain/stats/facts")
        .w_full()
        .gap(10.0)
        .padding(12.0)
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .child(top)
        .child(bottom)
}

fn chips(k: &rune_kit::Kit, key: &str, label: &str, items: &[String]) -> El {
    let mut r = row().key(key.to_owned()).gap(6.0).center_y().child(
        text(label.to_owned())
            .font(k.ty.text_xsmall)
            .color(k.c.text_faint)
            .w(64.0),
    );
    if items.is_empty() {
        return r.child(text("—").font(k.ty.small).color(k.c.text_faint));
    }
    for i in items.iter().take(CHIPS) {
        r = r.child(Badge::new(i.clone()).build(k));
    }
    if items.len() > CHIPS {
        r = r.child(
            Badge::new(format!("+{}", items.len() - CHIPS))
                .build(k)
                .help(items[CHIPS..].join(", ")),
        );
    }
    r
}

/// An event's value with its unit.
pub fn event_value(name: &str, v: u64) -> String {
    match event_unit(name) {
        EventUnit::Bytes => fmt_bytes(v),
        EventUnit::Microseconds => fmt_elapsed(Duration::from_micros(v)),
        EventUnit::Count => spaced(v),
    }
}

fn events_len(s: &AppState) -> usize {
    match &current(s).stats {
        StatsLoad::Ready { events, .. } => events.len(),
        _ => 0,
    }
}

fn events_table(
    s: &AppState,
    events: &Arc<Vec<(String, u64)>>,
    desc: Option<Arc<HashMap<String, String>>>,
    vcx: &mut ViewCtx<'_>,
) -> El {
    let k = vcx.th.kit;
    let data = events.clone();
    let pinned = wb_query::query_log::PINNED_EVENTS;
    let t = Table::new(
        |s: &AppState| &current(s).ev_table,
        |s: &mut AppState| &mut current_mut(s).ev_table,
        events_len,
        |s: &AppState, i| match &current(s).stats {
            StatsLoad::Ready { events, .. } => events
                .get(i)
                .map_or(Cow::Borrowed(""), |e| Cow::Owned(e.0.clone())),
            _ => Cow::Borrowed(""),
        },
    )
    .name("ProfileEvents")
    .column(TableColumn::new("name", "Event").width(190.0).min(120.0))
    .column(
        TableColumn::new("value", "Value")
            .width(84.0)
            .align(rune::Align::End),
    )
    .column(
        TableColumn::new("description", "Description")
            .flex(1.0)
            .min(120.0),
    )
    .cell(move |_: &AppState, r: usize, c: &str| {
        let Some((name, v)) = data.get(r) else {
            return Cell::text("");
        };
        match c {
            "name" if pinned.contains(&name.as_str()) => Cell::text(name.clone()),
            "name" => Cell::text(name.clone()).muted(),
            "value" => Cell::text(event_value(name, *v)).mono(),
            "description" => Cell::text(
                desc.as_ref()
                    .and_then(|d| d.get(name))
                    .cloned()
                    .unwrap_or_default(),
            )
            .muted(),
            _ => Cell::text(""),
        }
    })
    .build(s, k)
    .h(events_height(events.len()))
    .w_full();
    let more = events.len() > EVENT_ROWS;
    let caption = if more {
        format!("ProfileEvents · {} · scroll for all", events.len())
    } else {
        format!("ProfileEvents · {}", events.len())
    };
    col()
        .w_full()
        .gap(4.0)
        .child(
            text(caption)
                .key("explain/stats/events-caption")
                .font(k.ty.text_xsmall)
                .color(k.c.text_faint),
        )
        .child(
            col()
                .key("explain/stats/events")
                .w_full()
                .radius(k.radius.md)
                .border(1.0, k.c.border_muted)
                .clip_rounded(k.radius.md)
                .child(t),
        )
}

/// The events table's height: every row up to [`EVENT_ROWS`]; past that the last row shows
/// half, so the table reads as one that scrolls (FU-11 item 13).
pub fn events_height(n: usize) -> f32 {
    let rows = if n > EVENT_ROWS {
        EVENT_ROWS as f32 - 0.5
    } else {
        n.max(1) as f32
    };
    30.0 + 28.0 * rows + 2.0
}

fn ready(
    s: &AppState,
    r: &Arc<QueryLogRow>,
    by_text: bool,
    events: &Arc<Vec<(String, u64)>>,
    vcx: &mut ViewCtx<'_>,
) -> El {
    let k = vcx.th.kit;
    let desc = super::active(s)
        .and_then(|(tab, e)| run_ctx(s, tab, e))
        .and_then(|c| {
            s.explain
                .events
                .get(&events_key(&c.target.id, c.target.version.as_deref()))
                .cloned()
        });
    let mut c = col().w_full().gap(10.0).pb(8.0).child(
        row()
            .w_full()
            .center_y()
            .child(
                text("From system.query_log")
                    .font(k.ty.small)
                    .color(k.c.text_muted),
            )
            .child(rune::el().grow(1.0))
            .child(
                Button::new("Re-run")
                    .control_size(ControlSize::Small)
                    .variant(ButtonVariant::Ghost)
                    .on_press(super::rerun)
                    .build(k)
                    .key("explain/stats/rerun"),
            ),
    );
    if by_text {
        c = c.child(
            row().key("explain/stats/matched").child(
                Badge::new("matched by query text")
                    .variant(rune_kit::BadgeVariant::Subtle)
                    .build(k),
            ),
        );
    }
    c = c
        .child(facts(r, vcx))
        .child(chips(k, "explain/stats/tables", "Tables", &r.tables))
        .child(chips(
            k,
            "explain/stats/functions",
            "Functions",
            &r.functions,
        ));
    if !r.exception.is_empty() {
        c = c.child(
            text(r.exception.clone())
                .key("explain/stats/exception")
                .font(k.ty.small)
                .color(k.c.danger.fg)
                .wrap()
                .selectable(true)
                .selection_color(k.selection()),
        );
    }
    let open = current(s).settings_open;
    let mut settings = Collapsible::new(format!("Changed settings · {}", r.settings.len()), open)
        .ghost()
        .on_toggle(|s: &mut AppState| {
            let x = current_mut(s);
            x.settings_open = !x.settings_open;
        });
    if open {
        let mut lines = col().gap(2.0).pl(24.0);
        for (name, v) in &r.settings {
            lines = lines.child(
                text(format!("{name} = {v}"))
                    .font(k.ty.mono)
                    .color(k.c.text_muted)
                    .selectable(true)
                    .selection_color(k.selection()),
            );
        }
        settings = settings.child(lines);
    }
    c = c
        .child(events_table(s, events, desc, vcx))
        .child(settings.build(k).key("explain/stats/settings"));
    // The pane is short beside the editor: everything scrolls together.
    col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .child(c)
}
