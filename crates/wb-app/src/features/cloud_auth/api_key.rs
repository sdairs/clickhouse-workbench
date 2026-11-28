//! The API-key login driver: `clickhousectl cloud auth login --interactive --json` in a
//! pseudo-terminal (`wb_term::Pty`), so neither the key nor the secret ever reaches argv, env or
//! a file the app writes. chctl reads the key from stdin and the secret with rpassword from
//! `/dev/tty`, so a pipe is not enough (CHG-08 would let the normal runner pass it on stdin).
//!
//! [`PtyLogin`] waits for `API Key: `, writes the key and `\r`; waits for `API Secret: ` (and a
//! short settle, so rpassword has turned echo off), writes the secret and `\r`; then reads to the
//! exit. The transcript is never logged, and any echo of the secret is scrubbed from it. The
//! command log gets a hand-made `CommandRecord` (argv, cwd, exit, duration) instead.
//!
//! [`ScriptedSpawner`] plays chctl's side from a `FakeChctl` scenario, so scenes, scripts and
//! `rune::Runtime` tests run the same driver without a real PTY.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};

use uuid::Uuid;
use wb_chctl::error::map_exit;
use wb_chctl::models::cloud_auth::{LoginReport, trailing_json};
use wb_chctl::runner::{ACTOR_ENV, APP_ACTOR, INVOCATION_ID_ENV};
use wb_chctl::{
    Chctl, ChctlError, CommandRecord, CommandSink, CommandTracker, FakeChctl, Invocation, Outcome,
    Output, Secret,
};
use wb_core::Wake;
use wb_term::{ExitStatus, OutputSink, Pty, SpawnSpec, TermSize};

/// The argv after the binary.
pub const ARGS: [&str; 5] = ["cloud", "auth", "login", "--interactive", "--json"];
/// A prompt not seen within this long: kill, "Login did not respond".
pub const PROMPT_SECS: f64 = 10.0;
/// The whole login: kill after this long.
pub const TOTAL_SECS: f64 = 30.0;
/// After `API Secret: `, wait this long for rpassword to turn echo off before writing.
pub const SETTLE_SECS: f64 = 0.15;

const KEY_PROMPT: &str = "API Key: ";
const SECRET_PROMPT: &str = "API Secret: ";
/// Shown in place of the secret wherever it would appear.
const MASK: &str = "•••";

/// How a key login ended.
#[derive(Clone, Debug, PartialEq)]
pub enum KeyOutcome {
    /// Saved and verified.
    Saved(LoginReport),
    /// Saved, but whoami could not confirm it (offline).
    SavedUnverified {
        report: LoginReport,
        warning: String,
    },
    /// Exit 4: the API rejected the key; nothing was saved.
    Rejected { message: String },
    /// Any other failure.
    Failed { message: String },
    /// A prompt never came, or chctl never exited: killed.
    NoResponse { last_line: String },
}

/// What the driver needs from a running PTY.
pub trait PtyHandle: Send {
    fn write(&self, bytes: Vec<u8>);
    fn hangup(&self);
}

impl PtyHandle for Pty {
    fn write(&self, bytes: Vec<u8>) {
        Pty::write(self, bytes);
    }

    fn hangup(&self) {
        Pty::hangup(self);
    }
}

/// Starts the PTY. The real one is [`RealSpawner`]; tests pass their own.
pub trait PtySpawner: Send {
    fn spawn(&self, spec: SpawnSpec, out: Arc<dyn OutputSink>) -> io::Result<Box<dyn PtyHandle>>;
}

/// `wb_term::Pty`, 160 columns wide so chctl's lines never wrap.
pub struct RealSpawner;

impl PtySpawner for RealSpawner {
    fn spawn(&self, spec: SpawnSpec, out: Arc<dyn OutputSink>) -> io::Result<Box<dyn PtyHandle>> {
        Ok(Box::new(Pty::spawn(spec, TermSize::cells(160, 40), out)?))
    }
}

/// One login request. The secret is zeroized when the run ends.
pub struct KeyRequest {
    pub key: String,
    pub secret: Secret,
    pub cwd: Option<PathBuf>,
}

/// Runs one key login at a time, stepped from `poll`.
pub trait LoginDriver {
    fn start(&mut self, req: KeyRequest, now: f64);
    /// Lands output and steps the prompts; `Some` once it has ended.
    fn poll(&mut self, now: f64) -> Option<KeyOutcome>;
    /// When `poll` next needs a frame.
    fn deadline(&self) -> Option<f64>;
    /// Kills chctl; nothing is saved.
    fn cancel(&mut self);
    fn running(&self) -> bool;
}

enum PtyEvent {
    Bytes(Vec<u8>),
    Exit(i32),
}

/// The reader thread's end: bytes and the exit go to `poll` through a channel, then wake the UI.
struct ChannelSink {
    tx: Mutex<mpsc::Sender<PtyEvent>>,
    wake: Wake,
}

impl ChannelSink {
    fn send(&self, e: PtyEvent) {
        let _ = self
            .tx
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .send(e);
        (self.wake)();
    }
}

impl OutputSink for ChannelSink {
    fn bytes(&self, data: &[u8]) {
        self.send(PtyEvent::Bytes(data.to_vec()));
    }

    fn exited(&self, status: ExitStatus) {
        let code = if status.signal().is_some() {
            -1
        } else {
            i32::try_from(status.exit_code()).unwrap_or(-1)
        };
        self.send(PtyEvent::Exit(code));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Key,
    Secret,
    Exit,
}

struct Run {
    handle: Box<dyn PtyHandle>,
    rx: mpsc::Receiver<PtyEvent>,
    phase: Phase,
    key: String,
    secret: Secret,
    /// Everything chctl printed, with any echo of the secret masked. Never logged.
    transcript: String,
    /// Where the secret prompt search starts, and where the post-secret output starts.
    mark: usize,
    started: f64,
    /// When the current prompt wait began.
    since: f64,
    /// When `API Secret: ` was seen.
    secret_seen: Option<f64>,
    exit: Option<i32>,
    tracker: Option<CommandTracker>,
}

impl Run {
    fn append(&mut self, bytes: &[u8]) {
        self.transcript.push_str(&String::from_utf8_lossy(bytes));
        let secret = self.secret.expose();
        if !secret.is_empty() && self.transcript.contains(secret) {
            self.transcript = self.transcript.replace(secret, MASK);
        }
    }

    fn last_line(&self) -> String {
        self.transcript
            .lines()
            .map(|l| l.trim_matches(['\r', ' ']))
            .rfind(|l| !l.is_empty() && !wb_chctl::notice::is_notice(l))
            .unwrap_or_default()
            .to_owned()
    }

    /// Sends the key or the secret when its prompt is there.
    fn step(&mut self, now: f64) {
        if self.phase == Phase::Key
            && let Some(i) = self.transcript.find(KEY_PROMPT)
        {
            let mut b = self.key.clone().into_bytes();
            b.push(b'\r');
            self.handle.write(b);
            self.phase = Phase::Secret;
            self.mark = i + KEY_PROMPT.len();
            self.since = now;
        }
        if self.phase == Phase::Secret {
            let seen = self.transcript[self.mark..].contains(SECRET_PROMPT);
            if seen && self.secret_seen.is_none() {
                self.secret_seen = Some(now);
            }
            if let Some(at) = self.secret_seen
                && now - at >= SETTLE_SECS
            {
                let mut b = self.secret.expose().as_bytes().to_vec();
                b.push(b'\r');
                self.handle.write(b);
                self.phase = Phase::Exit;
                self.mark = self.transcript.len();
            }
        }
    }

    fn finish(&mut self, code: i32) -> KeyOutcome {
        let out = if self.phase == Phase::Exit {
            &self.transcript[self.mark..]
        } else {
            &self.transcript[..]
        };
        let outcome = match map_exit(Some(code), out) {
            Ok(()) => match trailing_json(out).and_then(|v| serde_json::from_value(v).ok()) {
                Some(report) => login_outcome(report),
                None => KeyOutcome::Failed {
                    message: "clickhousectl printed no login report.".to_owned(),
                },
            },
            Err(ChctlError::AuthRequired { message, .. }) => KeyOutcome::Rejected { message },
            Err(ChctlError::Runtime { message, .. }) => KeyOutcome::Failed { message },
            Err(e) => KeyOutcome::Failed {
                message: e.to_string(),
            },
        };
        if let Some(t) = self.tracker.take() {
            t.finish(match code {
                0 => Outcome::Ok,
                c => Outcome::Failed {
                    exit: c,
                    code: map_exit(Some(c), out)
                        .err()
                        .and_then(|e| e.code().map(str::to_owned)),
                },
            });
        }
        outcome
    }

    fn give_up(&mut self) -> KeyOutcome {
        self.handle.hangup();
        if let Some(t) = self.tracker.take() {
            t.finish(Outcome::TimedOut);
        }
        KeyOutcome::NoResponse {
            last_line: self.last_line(),
        }
    }
}

fn login_outcome(report: LoginReport) -> KeyOutcome {
    if report.verified() {
        return KeyOutcome::Saved(report);
    }
    let warning = report
        .warning
        .clone()
        .unwrap_or_else(|| "clickhousectl could not verify the key.".to_owned());
    KeyOutcome::SavedUnverified { report, warning }
}

/// Hand-made record ids, far above any runner's, so the command log never merges them.
static NEXT_RECORD: AtomicU64 = AtomicU64::new(1 << 40);

/// The real driver, over any [`PtySpawner`].
pub struct PtyLogin {
    spawner: Box<dyn PtySpawner>,
    program: PathBuf,
    /// The command log; `None` when the spawner records on its own (the fake).
    sink: Option<Arc<dyn CommandSink>>,
    wake: Wake,
    run: Option<Run>,
    /// Set when the spawn itself failed, reported on the next poll.
    failed: Option<String>,
}

impl PtyLogin {
    pub fn new(
        spawner: Box<dyn PtySpawner>,
        program: PathBuf,
        sink: Option<Arc<dyn CommandSink>>,
        wake: Wake,
    ) -> Self {
        Self {
            spawner,
            program,
            sink,
            wake,
            run: None,
            failed: None,
        }
    }

    /// The invocation the record describes: no secret in it, ever.
    pub fn invocation(cwd: Option<&PathBuf>) -> Invocation {
        let inv = Invocation::new(ARGS)
            .mutating()
            .label("Sign in with an API key");
        match cwd {
            Some(d) => inv.cwd(d),
            None => inv,
        }
    }
}

impl LoginDriver for PtyLogin {
    fn start(&mut self, req: KeyRequest, now: f64) {
        self.cancel();
        let inv = Self::invocation(req.cwd.as_ref());
        let id = NEXT_RECORD.fetch_add(1, Ordering::Relaxed);
        let invocation_id = Uuid::new_v4();
        let tracker = self.sink.clone().map(|sink| {
            let rec = CommandRecord::for_invocation(id, invocation_id, &inv, APP_ACTOR);
            let mut t = CommandTracker::queued(sink, rec);
            t.running();
            t
        });
        let spec = SpawnSpec {
            program: self.program.clone(),
            args: ARGS.iter().map(|a| (*a).to_owned()).collect(),
            cwd: req
                .cwd
                .clone()
                .or_else(|| std::env::current_dir().ok())
                .unwrap_or_else(|| PathBuf::from(".")),
            env: vec![
                (ACTOR_ENV.to_owned(), APP_ACTOR.to_owned()),
                (INVOCATION_ID_ENV.to_owned(), invocation_id.to_string()),
            ],
            env_remove: vec![
                "CLICKHOUSE_CLOUD_API_KEY".to_owned(),
                "CLICKHOUSE_CLOUD_API_SECRET".to_owned(),
            ],
        };
        let (tx, rx) = mpsc::channel();
        let out = Arc::new(ChannelSink {
            tx: Mutex::new(tx),
            wake: self.wake.clone(),
        });
        match self.spawner.spawn(spec, out) {
            Ok(handle) => {
                self.run = Some(Run {
                    handle,
                    rx,
                    phase: Phase::Key,
                    key: req.key,
                    secret: req.secret,
                    transcript: String::new(),
                    mark: 0,
                    started: now,
                    since: now,
                    secret_seen: None,
                    exit: None,
                    tracker,
                });
            }
            Err(e) => {
                if let Some(t) = tracker {
                    t.finish(Outcome::SpawnFailed);
                }
                self.failed = Some(format!("Could not start clickhousectl: {e}"));
            }
        }
    }

    fn poll(&mut self, now: f64) -> Option<KeyOutcome> {
        if let Some(message) = self.failed.take() {
            return Some(KeyOutcome::Failed { message });
        }
        let run = self.run.as_mut()?;
        // A write can answer at once (the fake does), so land and step until nothing moves.
        for _ in 0..4 {
            let events: Vec<PtyEvent> = run.rx.try_iter().collect();
            let landed = !events.is_empty();
            for ev in events {
                match ev {
                    PtyEvent::Bytes(b) => run.append(&b),
                    PtyEvent::Exit(c) => run.exit = Some(c),
                }
            }
            let phase = run.phase;
            run.step(now);
            if !landed && run.phase == phase {
                break;
            }
        }
        let outcome = if let Some(code) = run.exit {
            Some(run.finish(code))
        } else if (run.phase != Phase::Exit && now - run.since >= PROMPT_SECS)
            || now - run.started >= TOTAL_SECS
        {
            Some(run.give_up())
        } else {
            None
        };
        if outcome.is_some() {
            self.run = None;
        }
        outcome
    }

    fn deadline(&self) -> Option<f64> {
        if self.failed.is_some() {
            return Some(0.0);
        }
        let run = self.run.as_ref()?;
        let mut at = run.started + TOTAL_SECS;
        if run.phase != Phase::Exit {
            at = at.min(run.since + PROMPT_SECS);
        }
        if let Some(seen) = run.secret_seen.filter(|_| run.phase == Phase::Secret) {
            at = at.min(seen + SETTLE_SECS);
        }
        Some(at)
    }

    fn cancel(&mut self) {
        if let Some(mut run) = self.run.take() {
            run.handle.hangup();
            if let Some(t) = run.tracker.take() {
                t.finish(Outcome::Cancelled);
            }
        }
        self.failed = None;
    }

    fn running(&self) -> bool {
        self.run.is_some() || self.failed.is_some()
    }
}

/// Plays chctl's side of the PTY from a `FakeChctl` scenario: prints `API Key: `, echoes the
/// key, prints `API Secret: `, then answers with the scenario's rule for
/// `cloud auth login --interactive --json` (its stdout after the prompts, or its error envelope)
/// and its exit code. A `hang` rule never exits.
pub struct ScriptedSpawner(pub Arc<FakeChctl>);

impl PtySpawner for ScriptedSpawner {
    fn spawn(&self, spec: SpawnSpec, out: Arc<dyn OutputSink>) -> io::Result<Box<dyn PtyHandle>> {
        let inv = Invocation::new(spec.args.clone()).cwd(spec.cwd.clone());
        out.bytes(KEY_PROMPT.as_bytes());
        Ok(Box::new(ScriptedPty {
            fake: self.0.clone(),
            inv,
            out,
            step: Mutex::new(0),
        }))
    }
}

struct ScriptedPty {
    fake: Arc<FakeChctl>,
    inv: Invocation,
    out: Arc<dyn OutputSink>,
    step: Mutex<u8>,
}

impl PtyHandle for ScriptedPty {
    fn write(&self, bytes: Vec<u8>) {
        let mut step = self.step.lock().unwrap_or_else(PoisonError::into_inner);
        match *step {
            0 => {
                // The terminal echoes the key; the secret is read with echo off.
                let mut echo = bytes;
                echo.retain(|b| *b != b'\r');
                echo.extend_from_slice(b"\r\n");
                echo.extend_from_slice(SECRET_PROMPT.as_bytes());
                self.out.bytes(&echo);
            }
            1 => {
                self.out.bytes(b"\r\n");
                let (text, code) = match self.fake.respond_now(&self.inv) {
                    Ok(o) => (after_prompts(&o.stdout).to_owned(), 0),
                    Err(ChctlError::Timeout) => {
                        *step = 2;
                        return;
                    }
                    Err(e) => (envelope_text(&e), exit_code(&e)),
                };
                self.out.bytes(text.as_bytes());
                self.out.exited(ExitStatus::with_exit_code(code));
            }
            _ => return,
        }
        *step += 1;
    }

    fn hangup(&self) {}
}

/// A transcript fixture's output after its `API Secret: ` line (or all of it).
fn after_prompts(stdout: &str) -> &str {
    match stdout.find(SECRET_PROMPT) {
        Some(i) => {
            let rest = &stdout[i + SECRET_PROMPT.len()..];
            rest.trim_start_matches(['\r', '\n'])
        }
        None => stdout,
    }
}

fn envelope_text(e: &ChctlError) -> String {
    let v = match e {
        ChctlError::Runtime { raw, .. } if raw.is_object() => raw.clone(),
        ChctlError::Runtime { code, message, .. } | ChctlError::AuthRequired { code, message } => {
            serde_json::json!({"error": {"code": code, "message": message}})
        }
        other => return format!("{other}\r\n"),
    };
    let pretty = serde_json::to_string_pretty(&v).unwrap_or_default();
    format!("{}\r\n", pretty.replace('\n', "\r\n"))
}

fn exit_code(e: &ChctlError) -> u32 {
    match e {
        ChctlError::Usage { .. } => 2,
        ChctlError::Cancelled => 3,
        ChctlError::AuthRequired { .. } => 4,
        ChctlError::Crashed {
            status: Some(c), ..
        } => u32::try_from(*c).unwrap_or(1),
        _ => 1,
    }
}

/// Builds a direct (non-PTY) API-key login invocation:
/// `clickhousectl cloud auth login --api-key <key> --api-secret <secret> --json`.
///
/// The secret value index is recorded in [`Invocation::secret_args`] so `wb-chctl`'s
/// [`CommandRecord`], debug output and [`Invocation::display`] redact it automatically.
pub fn direct_api_key_login_invocation(
    key: &str,
    secret: &Secret,
    project_dir: Option<&Path>,
) -> Invocation {
    let inv = Invocation::new([
        "cloud",
        "auth",
        "login",
        "--api-key",
        key,
        "--api-secret",
        secret.expose(),
    ])
    .json()
    .mutating()
    .secret_arg(6)
    .label("Sign in with an API key");
    match project_dir {
        Some(dir) => inv.cwd(dir).project_dir(dir),
        None => inv,
    }
}

enum DirectBackend {
    #[cfg_attr(not(test), allow(dead_code))]
    Inline(Arc<FakeChctl>),
    Tokio {
        rt: tokio::runtime::Handle,
        chctl: Arc<dyn Chctl>,
        wake: Wake,
    },
}

enum DirectRun {
    #[cfg_attr(not(test), allow(dead_code))]
    Inline(Box<Option<Result<Output, ChctlError>>>),
    Tokio {
        rx: mpsc::Receiver<Result<Output, ChctlError>>,
        task: tokio::task::JoinHandle<()>,
    },
}

impl Drop for DirectRun {
    fn drop(&mut self) {
        if let DirectRun::Tokio { task, .. } = self {
            task.abort();
        }
    }
}

/// Non-PTY API-key login driver running [`direct_api_key_login_invocation`] through [`Chctl`].
///
/// Goes through the normal runner (Cloud request budget, timeouts, cancellation and redacted
/// [`CommandRecord`] logging) without spawning a pseudo-terminal.
pub struct DirectKeyLogin {
    backend: DirectBackend,
    run: Option<DirectRun>,
}

impl DirectKeyLogin {
    /// Drives direct login on `chctl` using the Tokio runtime `rt`, waking the UI via `wake`.
    pub fn new(rt: tokio::runtime::Handle, chctl: Arc<dyn Chctl>, wake: Wake) -> Self {
        Self {
            backend: DirectBackend::Tokio { rt, chctl, wake },
            run: None,
        }
    }

    /// Drives direct login synchronously against a [`FakeChctl`] (tests and headless runs).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn inline(fake: Arc<FakeChctl>) -> Self {
        Self {
            backend: DirectBackend::Inline(fake),
            run: None,
        }
    }
}

fn direct_outcome(result: Result<Output, ChctlError>) -> KeyOutcome {
    match result {
        Ok(out) => match trailing_json(&out.stdout)
            .and_then(|v| serde_json::from_value::<LoginReport>(v).ok())
        {
            Some(report) => login_outcome(report),
            None => KeyOutcome::Failed {
                message: "clickhousectl printed no login report.".to_owned(),
            },
        },
        Err(ChctlError::AuthRequired { message, .. }) => KeyOutcome::Rejected { message },
        Err(ChctlError::Runtime { message, .. }) => KeyOutcome::Failed { message },
        Err(ChctlError::Timeout) => KeyOutcome::NoResponse {
            last_line: String::new(),
        },
        Err(e) => KeyOutcome::Failed {
            message: e.to_string(),
        },
    }
}

impl LoginDriver for DirectKeyLogin {
    fn start(&mut self, req: KeyRequest, _now: f64) {
        self.cancel();
        let inv = direct_api_key_login_invocation(&req.key, &req.secret, req.cwd.as_deref());
        match &self.backend {
            DirectBackend::Inline(fake) => {
                self.run = Some(DirectRun::Inline(Box::new(Some(fake.respond_now(&inv)))));
            }
            DirectBackend::Tokio { rt, chctl, wake } => {
                let (tx, rx) = mpsc::channel();
                let (chctl, wake) = (chctl.clone(), wake.clone());
                let task = rt.spawn(async move {
                    let _ = tx.send(chctl.run(inv).await);
                    wake();
                });
                self.run = Some(DirectRun::Tokio { rx, task });
            }
        }
    }

    fn poll(&mut self, _now: f64) -> Option<KeyOutcome> {
        let res = match self.run.as_mut()? {
            DirectRun::Inline(r) => r.take(),
            DirectRun::Tokio { rx, .. } => match rx.try_recv() {
                Ok(r) => Some(r),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some(Err(ChctlError::Cancelled)),
            },
        }?;
        self.run = None;
        Some(direct_outcome(res))
    }

    fn deadline(&self) -> Option<f64> {
        match &self.run {
            Some(DirectRun::Inline(_)) => Some(0.0),
            _ => None,
        }
    }

    fn cancel(&mut self) {
        self.run = None;
    }

    fn running(&self) -> bool {
        self.run.is_some()
    }
}

#[cfg(test)]
#[path = "api_key_tests.rs"]
mod tests;
