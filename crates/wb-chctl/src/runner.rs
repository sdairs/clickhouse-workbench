//! `ChctlRunner`: the real `Chctl`, spawning clickhousectl subprocesses.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Semaphore, mpsc};
use uuid::Uuid;

use crate::error::{ChctlError, map_exit};
use crate::invocation::Invocation;
use crate::locate::Located;
use crate::record::{CommandRecord, CommandSink, CommandTracker, Outcome};
use crate::secret::Secret;
use crate::stream::{LineStream, StreamEvent};
use crate::{Chctl, Output};

/// The env var naming who ran a command (CHG-02's vocabulary).
pub const ACTOR_ENV: &str = "CLICKHOUSECTL_ACTOR";
/// The env var carrying `CommandRecord.invocation_id`.
pub const INVOCATION_ID_ENV: &str = "CLICKHOUSECTL_INVOCATION_ID";
/// The app's own actor value.
pub const APP_ACTOR: &str = "app:workbench";

#[derive(Clone, Debug)]
pub struct RunnerConfig {
    /// Concurrent chctl processes (D-02: four).
    pub max_concurrent: usize,
    /// Added to the process environment for every child (WB-050 sets `PATH`).
    pub base_env: Vec<(String, String)>,
    /// `CLICKHOUSECTL_ACTOR` for every child.
    pub actor: String,
    /// Refuse any `cloud …` invocation that carries no [`BudgetTicket`](crate::BudgetTicket):
    /// the app's runner sets it, so the Cloud request budget (D-18) is the only way to spawn a
    /// Cloud command. Tools and tests that drive the runner directly leave it off.
    pub require_budget: bool,
}

impl Default for RunnerConfig {
    fn default() -> Self {
        Self {
            max_concurrent: 4,
            base_env: Vec::new(),
            actor: APP_ACTOR.to_owned(),
            require_budget: false,
        }
    }
}

/// What a refused unbudgeted Cloud invocation fails with (a bug in the caller: nothing spawned).
pub const UNBUDGETED: &str = "Cloud invocation without a request-budget token (not spawned)";

pub struct ChctlRunner {
    bin: PathBuf,
    version: semver::Version,
    limit: Arc<Semaphore>,
    sink: Arc<dyn CommandSink>,
    cfg: RunnerConfig,
    next_id: AtomicU64,
}

impl ChctlRunner {
    pub fn new(located: Located, cfg: RunnerConfig, sink: Arc<dyn CommandSink>) -> Self {
        Self {
            bin: located.bin,
            version: located.version,
            limit: Arc::new(Semaphore::new(cfg.max_concurrent.max(1))),
            sink,
            cfg,
            next_id: AtomicU64::new(1),
        }
    }

    pub fn bin(&self) -> &Path {
        &self.bin
    }

    pub fn config(&self) -> &RunnerConfig {
        &self.cfg
    }

    /// `Err` (recorded as a spawn failure, nothing spawned) for a Cloud invocation without a
    /// budget token when [`RunnerConfig::require_budget`] is set.
    fn check_budget(
        &self,
        inv: &Invocation,
        tracker: CommandTracker,
    ) -> Result<CommandTracker, ChctlError> {
        if self.cfg.require_budget && inv.is_cloud() && inv.budget.is_none() {
            return Err(fail(
                tracker,
                ChctlError::Spawn(io::Error::other(UNBUDGETED)),
            ));
        }
        Ok(tracker)
    }

    /// Emits the `Queued` record and returns its tracker and the invocation id.
    fn queue(&self, inv: &Invocation) -> (CommandTracker, Uuid) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let invocation_id = Uuid::new_v4();
        let record = CommandRecord::for_invocation(id, invocation_id, inv, &self.cfg.actor);
        (
            CommandTracker::queued(self.sink.clone(), record),
            invocation_id,
        )
    }

    fn command(&self, inv: &Invocation, invocation_id: Uuid) -> Command {
        let mut cmd = Command::new(&self.bin);
        cmd.args(&inv.args)
            .kill_on_drop(true)
            .stdin(if inv.stdin_secret.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(cwd) = &inv.cwd {
            cmd.current_dir(cwd);
        }
        for (k, v) in &self.cfg.base_env {
            cmd.env(k, v);
        }
        cmd.env(ACTOR_ENV, &self.cfg.actor);
        cmd.env(INVOCATION_ID_ENV, invocation_id.to_string());
        for (k, v) in &inv.env {
            cmd.env(k, v);
        }
        for (k, v) in &inv.secret_env {
            cmd.env(k, v.expose());
        }
        cmd
    }
}

/// Owns a running child. Dropping it (a dropped `run` future) kills the child and reaps it on the
/// runtime, so no zombie is left behind; `kill_on_drop` alone leaves reaping to chance.
struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn child(&mut self) -> &mut Child {
        // Only `Drop` takes the child.
        self.0
            .as_mut()
            .unwrap_or_else(|| unreachable!("child taken before drop"))
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let Some(mut child) = self.0.take() else {
            return;
        };
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        let _ = child.start_kill();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                let _ = child.wait().await;
            });
        }
    }
}

/// Writes the secret and closes stdin. A child that exits without reading is not an error here.
async fn feed_stdin(pipe: Option<ChildStdin>, secret: Option<&Secret>) -> io::Result<()> {
    let (Some(mut pipe), Some(secret)) = (pipe, secret) else {
        return Ok(());
    };
    match pipe.write_all(secret.expose().as_bytes()).await {
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        other => other,
    }
}

/// How long pipes are drained after the child exits.
///
/// A process that inherited a pipe end can hold it open after chctl exits: a server chctl started
/// in the background, or a sibling spawned during macOS's non-atomic `pipe` + `CLOEXEC` window.
/// chctl's own output is already buffered by then, so the runner drains briefly and stops instead
/// of waiting for an EOF that may never come.
pub const DRAIN_GRACE: Duration = Duration::from_millis(250);

async fn read_into<R: AsyncRead + Unpin>(pipe: Option<R>, buf: &mut Vec<u8>) -> io::Result<()> {
    if let Some(mut p) = pipe {
        p.read_to_end(buf).await?;
    }
    Ok(())
}

/// Feeds stdin, runs `readers` and waits for the child; after it exits, `readers` get
/// [`DRAIN_GRACE`] to finish.
async fn wait_and_drain<F>(
    child: &mut Child,
    stdin_pipe: Option<ChildStdin>,
    stdin: Option<&Secret>,
    readers: F,
) -> io::Result<ExitStatus>
where
    F: Future<Output = io::Result<()>>,
{
    tokio::pin!(readers);
    let exit = async {
        let (w, st) = tokio::join!(feed_stdin(stdin_pipe, stdin), child.wait());
        w?;
        st
    };
    tokio::pin!(exit);
    tokio::select! {
        r = &mut readers => {
            r?;
            exit.await
        }
        st = &mut exit => {
            let st = st?;
            if let Ok(r) = tokio::time::timeout(DRAIN_GRACE, &mut readers).await {
                r?;
            }
            Ok(st)
        }
    }
}

/// Waits for the child with stdin fed and both pipes drained. `None` on timeout.
async fn collect(
    child: &mut Child,
    stdin: Option<&Secret>,
    timeout: Duration,
) -> Option<io::Result<(ExitStatus, Vec<u8>, Vec<u8>)>> {
    let stdin_pipe = child.stdin.take();
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let readers = async {
        tokio::try_join!(
            read_into(stdout_pipe, &mut out),
            read_into(stderr_pipe, &mut err)
        )
        .map(|_| ())
    };
    let status = tokio::time::timeout(timeout, wait_and_drain(child, stdin_pipe, stdin, readers))
        .await
        .ok()?;
    Some(status.map(|st| (st, out, err)))
}

/// Records `e`'s outcome and returns it.
fn fail(tracker: CommandTracker, e: ChctlError) -> ChctlError {
    tracker.finish(e.outcome());
    e
}

/// Records the result of the exit mapping.
fn finish(
    tracker: CommandTracker,
    result: Result<(), ChctlError>,
) -> Result<CommandRecord, ChctlError> {
    match result {
        Ok(()) => Ok(tracker.finish(Outcome::Ok)),
        Err(e) => Err(fail(tracker, e)),
    }
}

#[async_trait::async_trait]
impl Chctl for ChctlRunner {
    async fn run(&self, inv: Invocation) -> Result<Output, ChctlError> {
        let (tracker, invocation_id) = self.queue(&inv);
        let mut tracker = self.check_budget(&inv, tracker)?;
        let _permit = self
            .limit
            .acquire()
            .await
            .map_err(|_| ChctlError::Cancelled)?;
        tracker.running();
        let mut guard = match self.command(&inv, invocation_id).spawn() {
            Ok(c) => ChildGuard(Some(c)),
            Err(e) => return Err(fail(tracker, ChctlError::Spawn(e))),
        };
        let child = guard.child();
        let collected = collect(child, inv.stdin_secret.as_ref(), inv.effective_timeout()).await;
        let (status, stdout, stderr) = match collected {
            Some(Ok(done)) => done,
            Some(Err(e)) => {
                let _ = child.kill().await;
                return Err(fail(tracker, ChctlError::Spawn(e)));
            }
            None => {
                let _ = child.kill().await;
                return Err(fail(tracker, ChctlError::Timeout));
            }
        };
        let record = finish(
            tracker,
            map_exit(status.code(), &String::from_utf8_lossy(&stderr)),
        )?;
        Ok(Output {
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            record,
        })
    }

    async fn stream_lines(&self, inv: Invocation) -> Result<LineStream, ChctlError> {
        let (tracker, invocation_id) = self.queue(&inv);
        let mut tracker = self.check_budget(&inv, tracker)?;
        let permit = self
            .limit
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| ChctlError::Cancelled)?;
        tracker.running();
        let mut child = match self.command(&inv, invocation_id).spawn() {
            Ok(c) => c,
            Err(e) => return Err(fail(tracker, ChctlError::Spawn(e))),
        };
        let (tx, rx) = mpsc::channel(256);
        let timeout = inv.effective_timeout();
        let stdin = inv.stdin_secret.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let stdin_pipe = child.stdin.take();
            let stdout_pipe = child.stdout.take();
            let stderr_pipe = child.stderr.take();
            let mut err = Vec::new();
            let lines = async {
                if let Some(out) = stdout_pipe {
                    let mut lines = BufReader::new(out).lines();
                    while let Some(line) = lines.next_line().await? {
                        if tx.send(StreamEvent::Line(line)).await.is_err() {
                            break;
                        }
                    }
                }
                Ok::<_, io::Error>(())
            };
            let readers =
                async { tokio::try_join!(lines, read_into(stderr_pipe, &mut err)).map(|_| ()) };
            let work = wait_and_drain(&mut child, stdin_pipe, stdin.as_ref(), readers);
            let outcome = tokio::select! {
                _ = tx.closed() => None,
                r = tokio::time::timeout(timeout, work) => Some(r),
            };
            let result = match outcome {
                // The stream was dropped: kill, and the tracker records `Cancelled`.
                None => {
                    let _ = child.kill().await;
                    return;
                }
                Some(Err(_elapsed)) => {
                    let _ = child.kill().await;
                    Err(fail(tracker, ChctlError::Timeout))
                }
                Some(Ok(Err(e))) => {
                    let _ = child.kill().await;
                    Err(fail(tracker, ChctlError::Spawn(e)))
                }
                Some(Ok(Ok(status))) => finish(
                    tracker,
                    map_exit(status.code(), &String::from_utf8_lossy(&err)),
                ),
            };
            let _ = tx.send(StreamEvent::Exit(Box::new(result))).await;
        });
        Ok(LineStream::new(rx))
    }

    fn version(&self) -> &semver::Version {
        &self.version
    }
}
