//! The query status line (WB-027), between the editor and the results: a live elapsed timer,
//! rows and bytes read with a progress bar when the server knows the total, memory and result
//! rows while a statement runs, then a final stats line (or the cancel notice, `cancel.rs`).
//!
//! Live numbers never re-run the view: the timer and the counters are [`rune::LiveText`] boxes
//! sized by fixed placeholders (tabular figures, so digits never shift), the bar a
//! `Live<[f32; 4]>` rect. A 100 ms Tokio interval in [`forward`] sets the elapsed text, and
//! [`forward`] sets the counters on each progress value. The view re-runs only on transitions:
//! the first byte, rows landing, the end, a cancel, and a [`Shape`] change (a total, a memory
//! figure or a ten-minute clock appearing, each of which adds or widens a box).
//!
//! The line fits its pane: when the counters are wider than the space left of Cancel, it drops
//! memory first, then bytes, and keeps elapsed, rows read and result rows ([`Fit`]).
//!
//! Keys: `query/status`, `query/status/glyph`, `query/status/elapsed`, `query/status/rows`,
//! `query/status/pct`, `query/status/bytes`, `query/status/mem`, `query/status/result`,
//! `query/status/live`, `query/status/bar`, `query/status/text` (plus `cancel.rs`'s
//! `query/cancel`, `query/cancel-notice`, …).

use std::time::Duration;

use rune::{Color, Live, LiveText};
use tokio::sync::{mpsc, watch};
use wb_query::progress::{Progress, RunStats, StatsSource};
use wb_query::transport::{ProgressSource, QueryEvent, QueryStream};

use super::cancel::CancelNote;
use super::state::{Msg, ResultEntry};
pub use super::status_view::{final_line, line};
use crate::shell::TabId;
use crate::state::AppState;

/// How often the elapsed timer is set while a statement runs.
pub const TICK: Duration = Duration::from_millis(100);
/// The progress bar's track (points).
pub const BAR_W: f32 = 240.0;
pub const BAR_H: f32 = 3.0;

/// Placeholders: they size each live box once, so the line never reflows as digits change.
/// Each is as many characters as the widest value its box shows (tabular figures make every
/// digit as wide as `0`): `fmt_rows` never exceeds `99.9M`, `fmt_bytes` never `999 GiB`.
pub const PH_ELAPSED: &str = "00.0 s";
/// The clock's box from ten minutes on (`10:00.0`, `1:02:03`): the line reshapes once.
pub const PH_ELAPSED_LONG: &str = "00:00:00";
pub const PH_ROWS: &str = "00.0M rows read";
/// Shown only once the server reports a total; clamped below 100 while running.
pub const PH_PCT: &str = "(00%)";
pub const PH_BYTES: &str = "000 GiB";
pub const PH_MEM: &str = "000 GiB mem";
pub const PH_RESULT: &str = "00.0M rows";

/// `999`, `12.3k`, `310M`, `3.4B`: one decimal below 100 of a unit.
pub fn fmt_rows(n: u64) -> String {
    const UNITS: [(f64, &str); 4] = [(1e3, "k"), (1e6, "M"), (1e9, "B"), (1e12, "T")];
    if n < 1000 {
        return n.to_string();
    }
    let mut i = UNITS.iter().rposition(|(u, _)| n as f64 >= *u).unwrap_or(0);
    loop {
        let (u, name) = UNITS[i];
        let v = n as f64 / u;
        let s = if v < 99.95 {
            format!("{v:.1}")
        } else {
            format!("{v:.0}")
        };
        // 999.96k rounds to 1000k: say 1.0M instead.
        if s.parse::<f64>().is_ok_and(|x| x >= 1000.0) && i + 1 < UNITS.len() {
            i += 1;
            continue;
        }
        return format!("{s}{name}");
    }
}

/// `512 B`, `2.3 GiB`, `38 MiB`, `112 MiB`: binary units, one decimal below 10, and the next
/// unit from 999.5 (`1.0 GiB`, never `1023 MiB`), so a value is at most three digits.
pub fn fmt_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["KiB", "MiB", "GiB", "TiB", "PiB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut v = n as f64 / 1024.0;
    let mut i = 0;
    while v >= 999.5 && i + 1 < UNITS.len() {
        v /= 1024.0;
        i += 1;
    }
    if v < 9.95 {
        format!("{v:.1} {}", UNITS[i])
    } else {
        format!("{v:.0} {}", UNITS[i])
    }
}

/// `0.041 s`, `3.4 s`, `1:02.3`, `1:02:03`.
pub fn fmt_elapsed(d: Duration) -> String {
    let ms = (d.as_micros() + 500) / 1000;
    if ms < 1000 {
        return format!("0.{ms:03} s");
    }
    let ds = (ms + 50) / 100;
    if ds < 600 {
        return format!("{}.{} s", ds / 10, ds % 10);
    }
    let (m, rest) = (ds / 600, ds % 600);
    if m < 60 {
        return format!("{m}:{:02}.{}", rest / 10, rest % 10);
    }
    let secs = ds / 10;
    format!("{}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

/// The running clock: [`fmt_elapsed`] in tenths below a second too (`0.4 s`), so it fits
/// [`PH_ELAPSED`] until ten minutes.
pub fn fmt_clock(d: Duration) -> String {
    if d < Duration::from_secs(1) {
        let ds = (d.as_millis() + 50) / 100;
        return if ds < 10 {
            format!("0.{ds} s")
        } else {
            "1.0 s".into()
        };
    }
    fmt_elapsed(d)
}

/// Which optional boxes the running line has, read from the live handles. The view builds
/// from it; [`forward`] wakes the view when it changes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Shape {
    /// A total is known: the `(41%)` box and the bar's track.
    pub pct: bool,
    /// A memory figure arrived: the `1.1 GiB mem` box.
    pub mem: bool,
    /// The clock passed ten minutes: [`PH_ELAPSED_LONG`].
    pub long: bool,
}

/// How much of the running line fits left of Cancel: everything, without memory, or without
/// memory and bytes. Elapsed, rows read and result rows always stay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    All,
    NoMem,
    NoBytes,
}

impl Fit {
    /// The fit for `avail` points, given each fit's width `[all, no_mem, no_bytes]`.
    pub fn of(avail: f32, need: [f32; 3]) -> Fit {
        if avail >= need[0] {
            Fit::All
        } else if avail >= need[1] {
            Fit::NoMem
        } else {
            Fit::NoBytes
        }
    }
}

/// The status line's live handles, one set per tab, shared with the run's worker.
#[derive(Clone)]
pub struct StatusLive {
    pub elapsed: LiveText,
    pub rows: LiveText,
    /// `(41%)`, or empty without a total.
    pub pct: LiveText,
    pub bytes: LiveText,
    pub mem: LiveText,
    pub result: LiveText,
    /// The bar's fill: `[x, y, w, h]` in the track's points.
    pub bar: Live<[f32; 4]>,
    /// The track's colour: transparent until a total is known.
    pub track: Live<Color>,
    track_on: Color,
}

impl std::fmt::Debug for StatusLive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StatusLive")
            .field("elapsed", &self.elapsed.get())
            .field("rows", &self.rows.get())
            .finish_non_exhaustive()
    }
}

impl Default for StatusLive {
    fn default() -> Self {
        StatusLive {
            elapsed: LiveText::new("0.0 s"),
            rows: LiveText::new("0 rows read"),
            pct: LiveText::new(""),
            bytes: LiveText::new("0 B"),
            mem: LiveText::new(""),
            result: LiveText::new("0 rows"),
            bar: Live::new([0.0, 0.0, 0.0, BAR_H]),
            track: Live::new(Color::TRANSPARENT),
            track_on: crate::theme::kit().c.border_muted,
        }
    }
}

impl StatusLive {
    /// Back to zero for a new statement.
    pub fn reset(&self) {
        self.show(&RunStats::default());
    }

    /// Which optional boxes the line needs now.
    pub fn shape(&self) -> Shape {
        Shape {
            pct: !self.pct.get().is_empty(),
            mem: !self.mem.get().is_empty(),
            long: self.elapsed.get().chars().count() > PH_ELAPSED.chars().count(),
        }
    }

    /// Shows `s` (its `wall` is the elapsed time).
    pub fn show(&self, s: &RunStats) {
        self.elapsed.set(fmt_clock(s.wall));
        let pct = s.percent();
        self.rows
            .set(format!("{} rows read", fmt_rows(s.read_rows)));
        // Clamped: the box holds two digits (a finished run shows its final line instead).
        self.pct.set(
            pct.map(|p| format!("({:.0}%)", p.min(99.0)))
                .unwrap_or_default(),
        );
        self.bytes.set(fmt_bytes(s.read_bytes));
        let mem = if s.memory > 0 {
            s.memory
        } else {
            s.peak_memory
        };
        self.mem.set(match mem {
            0 => String::new(),
            m => format!("{} mem", fmt_bytes(m)),
        });
        self.result.set(format!("{} rows", fmt_rows(s.result_rows)));
        match pct {
            Some(p) => {
                self.track.set(self.track_on);
                self.bar.set([0.0, 0.0, BAR_W * p / 100.0, BAR_H]);
            }
            None => {
                self.track.set(Color::TRANSPARENT);
                self.bar.set([0.0, 0.0, 0.0, BAR_H]);
            }
        }
    }
}

/// A statement's status: its folded numbers, where live progress comes from (set at its first
/// byte), and how a cancel ended. Lives on each `ResultEntry`.
#[derive(Debug, Default)]
pub struct EntryStatus {
    pub stats: RunStats,
    /// `Some` once the first byte arrived.
    pub source: Option<ProgressSource>,
    pub cancel: Option<CancelNote>,
}

/// A query tab's status: the live handles and the running statement's cancel switch.
#[derive(Debug, Default)]
pub struct TabStatus {
    pub live: StatusLive,
    /// Flipped to `true` by ⌘. (the worker drops the stream and kills the query).
    pub cancel: Option<watch::Sender<bool>>,
    /// ⌘. was pressed and the outcome has not landed yet.
    pub cancelling: bool,
}

/// What the worker tells the UI about status (through `Msg::Status`).
#[derive(Debug)]
pub enum StatusMsg {
    /// Statement `index` got its first byte; progress comes from `source`.
    Begun {
        tab: TabId,
        run: u64,
        index: usize,
        source: ProgressSource,
    },
    /// Statement `index`'s final numbers (sent just before its terminal event).
    Stats {
        tab: TabId,
        run: u64,
        index: usize,
        stats: RunStats,
    },
    /// How a cancel of statement `index` ended.
    Cancel {
        tab: TabId,
        run: u64,
        index: usize,
        note: CancelNote,
    },
    /// The running line's [`Shape`] changed (a total, memory or a long clock appeared): it only
    /// wakes the view, which reads the shape from the live handles.
    Reshape,
    /// A Retry / `KILL … SYNC` after the run, for the entry with `query_id`.
    Retried {
        tab: TabId,
        query_id: String,
        note: CancelNote,
    },
}

fn run_entry(s: &mut AppState, tab: TabId, run: u64, index: usize) -> Option<&mut ResultEntry> {
    let t = s.query.tabs.get_mut(&tab)?;
    let r = t.run.as_ref().filter(|r| r.id == run)?;
    let i = *r.entries.get(index)?;
    t.results.entries.get_mut(i)
}

/// Lands one status message on the UI thread.
pub fn land(s: &mut AppState, m: StatusMsg) {
    match m {
        StatusMsg::Reshape => {}
        StatusMsg::Begun {
            tab,
            run,
            index,
            source,
        } => {
            if let Some(e) = run_entry(s, tab, run, index) {
                e.status.source = Some(source);
            }
        }
        StatusMsg::Stats {
            tab,
            run,
            index,
            stats,
        } => {
            if let Some(e) = run_entry(s, tab, run, index) {
                if stats.source != StatsSource::Wall {
                    e.progress = Some(stats.to_progress());
                }
                e.status.stats = stats;
            }
        }
        StatusMsg::Cancel {
            tab,
            run,
            index,
            note,
        } => {
            if let Some(e) = run_entry(s, tab, run, index) {
                if e.has_rows() && !e.rows.is_empty() {
                    // Rows received before the cancel stay in the grid.
                    e.pane = Some("results");
                }
                e.status.cancel = Some(note);
            }
            if let Some(t) = s.query.tabs.get_mut(&tab) {
                t.status.cancelling = false;
            }
        }
        StatusMsg::Retried {
            tab,
            query_id,
            note,
        } => {
            if let Some(e) = s.query.tabs.get_mut(&tab).and_then(|t| {
                t.results
                    .entries
                    .iter_mut()
                    .find(|e| e.query_id.as_deref() == Some(&query_id))
            }) {
                e.status.cancel = Some(note);
            }
        }
    }
}

/// How a statement's stream ended in [`forward`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Finished,
    Capped,
    Failed,
    /// ⌘.: the stream was dropped before it ended.
    Cancelled,
}

/// Sends a worker message; `wake` asks the UI to land it now.
pub type Emit<'a> = &'a (dyn Fn(Msg, bool) + Send + Sync);

async fn next_poll(rx: &mut Option<mpsc::Receiver<Progress>>) -> Option<Progress> {
    match rx {
        Some(r) => r.recv().await,
        None => std::future::pending().await,
    }
}

/// Resolves once `rx` says cancel (never, if its sender is gone).
pub async fn cancelled(rx: &mut watch::Receiver<bool>) {
    if rx.wait_for(|c| *c).await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// Moves statement `index`'s stream to the UI: rows and the terminal event as `Msg::Event`,
/// progress (in-band, or from the `poll` receiver) into `live` only, the first byte as
/// `StatusMsg::Begun`, the final numbers as `StatusMsg::Stats` just before the terminal event.
/// Returns how it ended and the numbers; on a cancel the stream is dropped (which stops a
/// SELECT server-side, or kills the Query API's child) and nothing terminal is sent.
#[allow(clippy::too_many_arguments)] // one call site, in the run worker
pub async fn forward(
    mut stream: QueryStream,
    mut poll: Option<mpsc::Receiver<Progress>>,
    live: &StatusLive,
    source: ProgressSource,
    cancel: &mut watch::Receiver<bool>,
    (tab, run, index): (TabId, u64, usize),
    emit: Emit<'_>,
) -> (End, RunStats) {
    let started = tokio::time::Instant::now();
    live.reset();
    let mut every = tokio::time::interval(TICK);
    let mut shape = live.shape();
    // Wakes the view when a box appears or widens; counters alone never do.
    let reshape = |shape: &mut Shape| {
        let now = live.shape();
        if now != *shape {
            *shape = now;
            emit(Msg::Status(StatusMsg::Reshape), true);
        }
    };
    let mut stats = RunStats::default();
    let event = |ev| Msg::Event {
        tab,
        run,
        index,
        ev,
    };
    let end = loop {
        let ev = tokio::select! {
            biased;
            _ = cancelled(cancel) => break End::Cancelled,
            _ = every.tick() => {
                live.elapsed.set(fmt_clock(started.elapsed()));
                reshape(&mut shape);
                continue;
            }
            p = next_poll(&mut poll) => {
                match p {
                    Some(p) => {
                        stats.apply(&p, StatsSource::Poll);
                        stats.wall = started.elapsed();
                        live.show(&stats);
                        reshape(&mut shape);
                    }
                    // The poll failed: elapsed-only from here, silently.
                    None => poll = None,
                }
                continue;
            }
            ev = stream.next() => ev,
        };
        let Some(ev) = ev else {
            break End::Failed;
        };
        let end = match &ev {
            QueryEvent::Started(_) => {
                emit(
                    Msg::Status(StatusMsg::Begun {
                        tab,
                        run,
                        index,
                        source,
                    }),
                    true,
                );
                continue;
            }
            QueryEvent::Progress(p) => {
                stats.apply(p, StatsSource::InBand);
                stats.wall = started.elapsed();
                live.show(&stats);
                reshape(&mut shape);
                continue;
            }
            QueryEvent::Rows(c) => {
                stats.result_rows += c.len() as u64;
                live.result
                    .set(format!("{} rows", fmt_rows(stats.result_rows)));
                None
            }
            QueryEvent::Finished(f) => {
                if let Some(sum) = &f.summary {
                    stats.apply(sum, StatsSource::Summary);
                }
                stats.finished = true;
                Some(End::Finished)
            }
            QueryEvent::Capped { .. } => Some(End::Capped),
            QueryEvent::Failed(_) => Some(End::Failed),
            QueryEvent::Schema(_) | QueryEvent::Bytes(_) => None,
        };
        if let Some(end) = end {
            stats.wall = started.elapsed();
            emit(
                Msg::Status(StatusMsg::Stats {
                    tab,
                    run,
                    index,
                    stats: stats.clone(),
                }),
                false,
            );
            emit(event(ev), true);
            break end;
        }
        emit(event(ev), true);
    };
    drop(stream);
    stats.wall = started.elapsed();
    live.show(&stats);
    (end, stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_golden() {
        for (n, want) in [
            (0, "0"),
            (999, "999"),
            (1_000, "1.0k"),
            (12_345, "12.3k"),
            (999_960, "1.0M"),
            (1_234_567, "1.2M"),
            (310_378_496, "310M"),
            (3_400_000_000, "3.4B"),
            (1 << 40, "1.1T"),
        ] {
            assert_eq!(fmt_rows(n), want, "{n}");
        }
    }

    #[test]
    fn bytes_golden() {
        for (n, want) in [
            (0, "0 B"),
            (999, "999 B"),
            (1_000, "1000 B"),
            (1_024, "1.0 KiB"),
            (1_234_567, "1.2 MiB"),
            (38 << 20, "38 MiB"),
            (2_469_606_195, "2.3 GiB"),
            (1_023 << 20, "1.0 GiB"),
            (999 << 20, "999 MiB"),
            (1 << 40, "1.0 TiB"),
        ] {
            assert_eq!(fmt_bytes(n), want, "{n}");
        }
    }

    #[test]
    fn elapsed_golden() {
        let ms = Duration::from_millis;
        for (d, want) in [
            (Duration::ZERO, "0.000 s"),
            (ms(41), "0.041 s"),
            (ms(999), "0.999 s"),
            (ms(1_000), "1.0 s"),
            (ms(3_400), "3.4 s"),
            (ms(59_960), "1:00.0"),
            (ms(62_300), "1:02.3"),
            (Duration::from_secs(3_723), "1:02:03"),
        ] {
            assert_eq!(fmt_elapsed(d), want, "{d:?}");
        }
        for (d, want) in [
            (Duration::ZERO, "0.0 s"),
            (ms(41), "0.0 s"),
            (ms(449), "0.4 s"),
            (ms(960), "1.0 s"),
            (ms(4_200), "4.2 s"),
            (ms(62_300), "1:02.3"),
        ] {
            assert_eq!(fmt_clock(d), want, "{d:?}");
        }
    }

    #[test]
    fn placeholders_hold_the_widest_values() {
        // Tabular figures make every digit as wide as `0`, so a placeholder of at least as many
        // characters holds any value its box shows.
        let n = |s: &str| s.chars().count();
        // Every clock value below ten minutes fits the short box, every one to 99 h the long.
        for ms in (0..599_950u64).step_by(37).chain([599_949]) {
            let v = fmt_clock(Duration::from_millis(ms));
            assert!(n(&v) <= n(PH_ELAPSED), "{v}");
        }
        for s in [600, 3_599, 3_600, 99 * 3_600 + 3_599] {
            let v = fmt_clock(Duration::from_secs(s));
            assert!(n(&v) <= n(PH_ELAPSED_LONG), "{v}");
            assert!(n(&v) > n(PH_ELAPSED), "{v} reshapes the line");
        }
        // The widest number either formatter gives, at every unit's rounding edges (rows up to
        // 999T, bytes up to 999 PiB).
        let mut widest_rows = 0;
        for e in 0..13u32 {
            for f in [
                999u64, 1_000, 9_994, 9_996, 99_949, 99_951, 999_499, 999_501, 999_999,
            ] {
                let v = f * 10u64.pow(e);
                if v < 999_500_000_000_000 {
                    widest_rows = widest_rows.max(n(&fmt_rows(v)));
                }
            }
        }
        let mut widest_bytes = 0;
        for shift in 0..40u32 {
            for f in [
                1u64, 1_023, 1_024, 10_188, 10_189, 1_023_487, 1_023_489, 1_048_575,
            ] {
                widest_bytes = widest_bytes.max(n(&fmt_bytes(f << shift)));
            }
        }
        assert!(n(PH_ROWS) >= widest_rows + n(" rows read"));
        assert!(n(PH_RESULT) >= widest_rows + n(" rows"));
        assert!(n(PH_BYTES) >= widest_bytes, "{widest_bytes}");
        assert!(n(PH_MEM) >= widest_bytes + n(" mem"));
        assert!(n(PH_PCT) >= n("(99%)"));
    }
}
