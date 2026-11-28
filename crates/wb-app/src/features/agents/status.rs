//! An agent session's status (WB-045): running, waiting for input, or exited.
//!
//! [`status`] is pure over [`StatusInputs`]; an [`Observer`] per session turns what each poll
//! sees ([`Sample`]: the rows' versions, the bell count, keystrokes, the cursor row) into those
//! inputs on the app clock. Waiting, strongest first:
//!
//! 1. a BEL or OSC 9 / OSC 777 notification since the last keystroke and no output after it
//!    (Claude Code's `terminal_bell` / `iterm2` notification channels emit these);
//! 2. the profile's `waiting_hint` matches the cursor row and nothing changed for
//!    [`HINT_SETTLE`] s (a spinner redrawing every 100 ms keeps it running);
//! 3. quiet: no output or keystroke for `quiet_after` s (3 s, a setting), the harness has no
//!    child processes besides its MCP servers, and the cursor is visible.
//!
//! The next keystroke into the session, or new output that isn't only the cursor moving,
//! clears it.

use regex::Regex;

use crate::features::bridge::HookWait;

/// Seconds of stillness before a matching hint counts.
pub const HINT_SETTLE: f64 = 1.0;
/// The quiet heuristic's default (seconds without output).
pub const QUIET_AFTER: f64 = 3.0;
/// Children started this long after the harness count as work, not MCP servers (seconds).
pub const MCP_GRACE_SECS: u64 = 10;
/// The shim's process name: never work.
pub const SHIM: &str = "wb-bridge-stdio";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitReason {
    /// Exact hook signal: harness `Notification` hook fired (D-22 Layer 3).
    HookNotification,
    /// Exact hook signal: harness `Stop` hook fired (D-22 Layer 3).
    HookStop,
    /// BEL, OSC 9 or OSC 777.
    Notified,
    /// The profile's waiting hint matches the cursor row.
    Hint,
    /// Silent, no working children, cursor visible.
    Quiet,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentStatus {
    Running,
    Waiting {
        reason: WaitReason,
    },
    Exited {
        code: Option<i32>,
    },
    /// Restored after a restart, not started again: the session ended when the app quit (FU-19).
    Ended,
}

impl AgentStatus {
    /// The words the sidebar and screen readers use.
    pub fn label(&self) -> String {
        match self {
            AgentStatus::Running => "running".to_owned(),
            AgentStatus::Waiting { .. } => "needs input".to_owned(),
            AgentStatus::Exited { code: Some(0) } => "exited".to_owned(),
            AgentStatus::Exited { code: Some(c) } => format!("exited {c}"),
            AgentStatus::Exited { code: None } => "exited".to_owned(),
            AgentStatus::Ended => "ended".to_owned(),
        }
    }
}

/// Everything [`status`] decides on. Times are app-clock seconds.
#[derive(Clone, Copy, Debug)]
pub struct StatusInputs<'a> {
    pub now: f64,
    /// `Some(code)` once the child exited.
    pub exited: Option<Option<i32>>,
    /// The last output that changed a row (cursor moves don't).
    pub last_output: f64,
    pub last_key: f64,
    /// The last BEL / OSC 9 / OSC 777.
    pub last_notify: Option<f64>,
    /// The cursor row's text.
    pub row_text: &'a str,
    pub hint: Option<&'a Regex>,
    pub quiet_after: f64,
    /// Whether the harness has children other than its MCP servers, measured since the session
    /// went quiet; `None` when not measured (never waiting by the quiet rule then).
    pub busy_children: Option<bool>,
    pub cursor_visible: bool,
    /// Exact waiting signal from an ephemeral per-session harness hook (D-22 Layer 3).
    pub hook_wait: Option<HookWait>,
}

pub fn status(i: &StatusInputs<'_>) -> AgentStatus {
    if let Some(code) = i.exited {
        return AgentStatus::Exited { code };
    }
    if let Some(hw) = i.hook_wait {
        return AgentStatus::Waiting {
            reason: match hw {
                HookWait::Notification => WaitReason::HookNotification,
                HookWait::Stop => WaitReason::HookStop,
            },
        };
    }
    if let Some(n) = i.last_notify
        && n > i.last_key
        && n >= i.last_output
    {
        return AgentStatus::Waiting {
            reason: WaitReason::Notified,
        };
    }
    let still = i.now - i.last_output.max(i.last_key);
    if still >= HINT_SETTLE && i.hint.is_some_and(|h| h.is_match(i.row_text)) {
        return AgentStatus::Waiting {
            reason: WaitReason::Hint,
        };
    }
    if still >= i.quiet_after && i.busy_children == Some(false) && i.cursor_visible {
        return AgentStatus::Waiting {
            reason: WaitReason::Quiet,
        };
    }
    AgentStatus::Running
}

/// What a poll reads off a session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sample {
    /// A hash of the viewport rows' versions.
    pub rows_sig: u64,
    pub bells: u32,
    /// Keystrokes typed into it so far.
    pub keys: u64,
    pub cursor_visible: bool,
    pub row_text: String,
    pub exited: Option<Option<i32>>,
    /// Latest hook waiting signal from `s.bridge.hook_activity` (D-22 Layer 3).
    pub hook_wait: Option<HookWait>,
    /// Monotonic hook event sequence for this session.
    pub hook_seq: u64,
}

/// The rows' versions folded into one number (FNV-1a).
pub fn rows_sig(versions: impl IntoIterator<Item = u64>) -> u64 {
    versions.into_iter().fold(0xcbf2_9ce4_8422_2325, |h, v| {
        (h ^ v).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// One session's history, on the app clock.
#[derive(Clone, Debug)]
pub struct Observer {
    pub started_at: f64,
    last_output: f64,
    last_key: f64,
    last_notify: Option<f64>,
    rows_sig: Option<u64>,
    bells: u32,
    keys: u64,
    /// When the children were last counted, and whether any was working.
    children: Option<(f64, bool)>,
    hook_wait: Option<HookWait>,
    hook_seq: u64,
    last_sample_hook_wait: Option<HookWait>,
    pub status: AgentStatus,
}

impl Observer {
    pub fn new(now: f64) -> Observer {
        Observer {
            started_at: now,
            last_output: now,
            last_key: f64::NEG_INFINITY,
            last_notify: None,
            rows_sig: None,
            bells: 0,
            keys: 0,
            children: None,
            hook_wait: None,
            hook_seq: 0,
            last_sample_hook_wait: None,
            status: AgentStatus::Running,
        }
    }

    /// Takes in what a poll at `now` saw.
    pub fn observe(&mut self, now: f64, s: &Sample) {
        if s.hook_seq != self.hook_seq || s.hook_wait != self.last_sample_hook_wait {
            self.hook_seq = s.hook_seq;
            self.last_sample_hook_wait = s.hook_wait;
            self.hook_wait = s.hook_wait;
        }
        if s.keys != self.keys {
            self.keys = s.keys;
            self.last_key = now;
            self.hook_wait = None;
        }
        if self.rows_sig != Some(s.rows_sig) {
            // The first look is the screen as it was, not new output.
            if self.rows_sig.is_some() {
                self.last_output = now;
            }
            self.rows_sig = Some(s.rows_sig);
        }
        if s.bells > self.bells {
            self.last_notify = Some(now);
        }
        self.bells = s.bells;
    }

    /// When it last changed: output or a keystroke.
    pub fn still_since(&self) -> f64 {
        self.last_output.max(self.last_key)
    }

    /// Records a children count taken at `at`.
    pub fn set_children(&mut self, at: f64, busy: bool) {
        self.children = Some((at, busy));
    }

    /// Whether the quiet rule needs a (new) children count: quiet long enough, cursor visible,
    /// and no count since it went quiet.
    pub fn wants_children(&self, now: f64, s: &Sample, quiet_after: f64) -> bool {
        let since = self.still_since();
        s.exited.is_none()
            && self.hook_wait.is_none()
            && s.cursor_visible
            && now - since >= quiet_after
            && !self.children.is_some_and(|(at, _)| at >= since)
    }

    pub fn inputs<'a>(
        &self,
        now: f64,
        s: &'a Sample,
        hint: Option<&'a Regex>,
        quiet_after: f64,
    ) -> StatusInputs<'a> {
        let since = self.still_since();
        StatusInputs {
            now,
            exited: s.exited,
            last_output: self.last_output,
            last_key: self.last_key,
            last_notify: self.last_notify,
            row_text: &s.row_text,
            hint,
            quiet_after,
            busy_children: self.children.filter(|(at, _)| *at >= since).map(|(_, b)| b),
            cursor_visible: s.cursor_visible,
            hook_wait: self.hook_wait,
        }
    }
}

/// Whether any child (name, start time in s since the epoch) is work: not the shim, and started
/// more than [`MCP_GRACE_SECS`] after the harness (MCP servers start with it).
pub fn busy_from<'a>(
    children: impl IntoIterator<Item = (&'a str, u64)>,
    harness_start: u64,
) -> bool {
    children.into_iter().any(|(name, start)| {
        name != SHIM
            && name != super::mcp_config::HOOK_BIN
            && start > harness_start + MCP_GRACE_SECS
    })
}

/// Counts `pid`'s children with `sysinfo` (tens of ms: call it off the UI thread). `None` when
/// the harness isn't found.
pub fn busy_children(pid: u32) -> Option<bool> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let mut sys = System::new();
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    let me = Pid::from_u32(pid);
    let start = sys.process(me)?.start_time();
    let names: Vec<(String, u64)> = sys
        .processes()
        .values()
        .filter(|p| p.parent() == Some(me))
        .map(|p| (p.name().to_string_lossy().into_owned(), p.start_time()))
        .collect();
    Some(busy_from(
        names.iter().map(|(n, t)| (n.as_str(), *t)),
        start,
    ))
}

/// Whether a process runs (a session directory's owner).
pub fn running(pid: u32) -> bool {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let mut sys = System::new();
    let p = Pid::from_u32(pid);
    sys.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[p]),
        true,
        ProcessRefreshKind::nothing(),
    );
    sys.process(p).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quiet_inputs<'a>(now: f64, hint: Option<&'a Regex>, row: &'a str) -> StatusInputs<'a> {
        StatusInputs {
            now,
            exited: None,
            last_output: 0.0,
            last_key: f64::NEG_INFINITY,
            last_notify: None,
            row_text: row,
            hint,
            quiet_after: QUIET_AFTER,
            busy_children: Some(false),
            cursor_visible: true,
            hook_wait: None,
        }
    }

    fn waiting(reason: WaitReason) -> AgentStatus {
        AgentStatus::Waiting { reason }
    }

    #[test]
    fn status_table() {
        let hint = Regex::new(super::super::profiles::CLAUDE_HINT).ok();
        let h = hint.as_ref();
        let base = quiet_inputs(0.5, None, "working…");
        let cases: Vec<(&str, StatusInputs<'_>, AgentStatus)> = vec![
            ("fresh output", base, AgentStatus::Running),
            (
                "bell after output",
                StatusInputs {
                    last_notify: Some(0.2),
                    ..base
                },
                waiting(WaitReason::Notified),
            ),
            (
                "bell with output in the same poll",
                StatusInputs {
                    last_output: 0.2,
                    last_notify: Some(0.2),
                    ..base
                },
                waiting(WaitReason::Notified),
            ),
            (
                "keystroke after the bell",
                StatusInputs {
                    last_notify: Some(0.2),
                    last_key: 0.3,
                    ..base
                },
                AgentStatus::Running,
            ),
            (
                "output after the bell",
                StatusInputs {
                    last_notify: Some(0.2),
                    last_output: 0.4,
                    ..base
                },
                AgentStatus::Running,
            ),
            (
                "hint, settled",
                quiet_inputs(1.5, h, "│ > "),
                waiting(WaitReason::Hint),
            ),
            (
                "hint, still drawing",
                quiet_inputs(0.5, h, "│ > "),
                AgentStatus::Running,
            ),
            (
                "hint doesn't match",
                quiet_inputs(1.5, h, "✻ Thinking…"),
                AgentStatus::Running,
            ),
            (
                "quiet 3 s, no children, cursor visible",
                quiet_inputs(3.0, None, ""),
                waiting(WaitReason::Quiet),
            ),
            (
                "quiet but a child works",
                StatusInputs {
                    busy_children: Some(true),
                    ..quiet_inputs(5.0, None, "")
                },
                AgentStatus::Running,
            ),
            (
                "quiet, children not counted",
                StatusInputs {
                    busy_children: None,
                    ..quiet_inputs(5.0, None, "")
                },
                AgentStatus::Running,
            ),
            (
                "quiet, cursor hidden",
                StatusInputs {
                    cursor_visible: false,
                    ..quiet_inputs(5.0, None, "")
                },
                AgentStatus::Running,
            ),
            (
                "quiet 2.9 s",
                quiet_inputs(2.9, None, ""),
                AgentStatus::Running,
            ),
            (
                "exited 0",
                StatusInputs {
                    exited: Some(Some(0)),
                    last_notify: Some(0.2),
                    ..base
                },
                AgentStatus::Exited { code: Some(0) },
            ),
            (
                "exited 1",
                StatusInputs {
                    exited: Some(Some(1)),
                    ..base
                },
                AgentStatus::Exited { code: Some(1) },
            ),
        ];
        for (name, i, want) in cases {
            assert_eq!(status(&i), want, "{name}");
        }
    }

    /// Steps an observer on a fake clock: `frames` polls 0.1 s apart, `f` saying what each saw.
    fn run(
        o: &mut Observer,
        from: f64,
        frames: usize,
        mut f: impl FnMut(usize, &mut Sample),
        children: bool,
        hint: Option<&Regex>,
    ) -> Vec<AgentStatus> {
        let mut s = Sample {
            cursor_visible: true,
            ..Sample::default()
        };
        let mut out = Vec::new();
        for i in 0..frames {
            let now = from + i as f64 * 0.1;
            f(i, &mut s);
            o.observe(now, &s);
            if o.wants_children(now, &s, QUIET_AFTER) {
                o.set_children(now, children);
            }
            let st = status(&o.inputs(now, &s, hint, QUIET_AFTER));
            out.push(st);
        }
        out
    }

    #[test]
    fn a_spinner_every_100_ms_keeps_it_running() {
        let hint = Regex::new(super::super::profiles::CLAUDE_HINT).ok();
        let mut o = Observer::new(0.0);
        let all = run(
            &mut o,
            0.0,
            100,
            |i, s| {
                s.rows_sig = i as u64;
                // The cursor sits in the input box the whole time.
                s.row_text = "│ > ".into();
            },
            false,
            hint.as_ref(),
        );
        assert!(all.iter().all(|s| *s == AgentStatus::Running), "{all:?}");
    }

    #[test]
    fn silence_then_waiting_then_a_keystroke_clears_it() {
        let mut o = Observer::new(0.0);
        let all = run(&mut o, 0.0, 40, |_, _| {}, false, None);
        // 0.0 … 2.9 running, from 3.0 waiting.
        assert_eq!(all[29], AgentStatus::Running);
        assert_eq!(all[30], waiting(WaitReason::Quiet));
        let after = run(&mut o, 4.0, 5, |_, s| s.keys = 1, false, None);
        assert_eq!(after[0], AgentStatus::Running);
        // A working child (a tool call) keeps a silent session running.
        let mut o = Observer::new(0.0);
        let busy = run(&mut o, 0.0, 60, |_, _| {}, true, None);
        assert!(busy.iter().all(|s| *s == AgentStatus::Running));
    }

    #[test]
    fn a_bell_waits_until_the_next_output() {
        let mut o = Observer::new(0.0);
        let all = run(
            &mut o,
            0.0,
            12,
            |i, s| {
                if i == 2 {
                    s.bells = 1;
                    s.rows_sig = 7;
                }
                if i == 8 {
                    s.rows_sig = 8;
                }
            },
            true,
            None,
        );
        assert_eq!(all[1], AgentStatus::Running);
        assert_eq!(all[2], waiting(WaitReason::Notified));
        assert_eq!(all[7], waiting(WaitReason::Notified));
        assert_eq!(all[8], AgentStatus::Running);
    }

    #[test]
    fn exit_wins() {
        let mut o = Observer::new(0.0);
        let all = run(
            &mut o,
            0.0,
            3,
            |i, s| {
                if i == 1 {
                    s.exited = Some(Some(1));
                }
            },
            false,
            None,
        );
        assert_eq!(all[2], AgentStatus::Exited { code: Some(1) });
    }

    #[test]
    fn children_started_with_the_harness_are_mcp_servers() {
        assert!(!busy_from([("wb-bridge-stdio", 500), ("node", 105)], 100));
        assert!(busy_from([("bash", 200)], 100));
        assert!(!busy_from([], 100));
    }

    #[test]
    fn labels() {
        assert_eq!(AgentStatus::Exited { code: Some(1) }.label(), "exited 1");
        assert_eq!(waiting(WaitReason::Hint).label(), "needs input");
        assert_eq!(waiting(WaitReason::HookNotification).label(), "needs input");
        assert_eq!(waiting(WaitReason::HookStop).label(), "needs input");
    }

    #[test]
    fn hook_wait_signals_immediately_and_clears_on_keystroke_or_pre_tool_use() {
        let mut o = Observer::new(0.0);
        let all = run(
            &mut o,
            0.0,
            6,
            |i, s| match i {
                1 => {
                    s.hook_wait = Some(HookWait::Notification);
                    s.hook_seq = 1;
                }
                2 => {
                    // Keystroke clears HookNotification immediately.
                    s.keys = 1;
                }
                3 => {
                    s.hook_wait = Some(HookWait::Stop);
                    s.hook_seq = 2;
                }
                4 => {
                    // PreToolUse clears hook_wait back to None.
                    s.hook_wait = None;
                    s.hook_seq = 3;
                }
                _ => {}
            },
            true,
            None,
        );
        assert_eq!(all[0], AgentStatus::Running);
        assert_eq!(all[1], waiting(WaitReason::HookNotification));
        assert_eq!(all[2], AgentStatus::Running);
        assert_eq!(all[3], waiting(WaitReason::HookStop));
        assert_eq!(all[4], AgentStatus::Running);
    }
}
