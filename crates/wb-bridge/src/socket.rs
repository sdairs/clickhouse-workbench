//! The socket: bind (0700 directory, 0600 socket, stale replaced, a live one never stolen), the
//! accept loop, and each connection's admission (peer uid, then a hello within 2 s) before
//! [`crate::mcp::serve`] takes it.

use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt as _, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::hello::{self, Handshake};
use crate::hooks::HookNotification;
use crate::snapshot::ContextSnapshot;
use crate::{ActionRequest, ContextProvider, SessionTokens, Shared};

/// How long a connection has to send its hello.
pub const HELLO_TIMEOUT: Duration = Duration::from_secs(2);
/// The longest hello or one-shot hook line read.
const HELLO_MAX: usize = 32 * 1024;
/// macOS `sun_path` holds 104 bytes, NUL included.
pub const MAX_PATH: usize = 103;

/// Why the bridge didn't start.
#[derive(Debug)]
pub enum StartError {
    /// Another instance answers on the socket: run without a bridge.
    Owned(PathBuf),
    /// The path is too long for a unix socket.
    PathTooLong(PathBuf),
    Io(io::Error),
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StartError::Owned(p) => write!(f, "another Workbench owns {}", p.display()),
            StartError::PathTooLong(p) => write!(
                f,
                "{} is longer than a unix socket path may be ({MAX_PATH} bytes)",
                p.display()
            ),
            StartError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl From<io::Error> for StartError {
    fn from(e: io::Error) -> Self {
        StartError::Io(e)
    }
}

/// The running bridge. Dropping it stops accepting, drops connections and removes the socket.
pub struct BridgeServer {
    path: PathBuf,
    task: JoinHandle<()>,
    /// The socket's inode, so a drop never removes another instance's socket.
    ino: u64,
}

impl BridgeServer {
    /// Binds `path` and serves it on the current Tokio runtime.
    pub async fn start(
        path: PathBuf,
        snap: watch::Receiver<Arc<ContextSnapshot>>,
        provider: Arc<dyn ContextProvider>,
        actions: mpsc::Sender<ActionRequest>,
        sessions: SessionTokens,
    ) -> Result<BridgeServer, StartError> {
        Self::start_with_hooks(path, snap, provider, actions, sessions, None).await
    }

    /// Binds `path` and serves both MCP connections and one-shot `wb_hook` notifications.
    pub async fn start_with_hooks(
        path: PathBuf,
        snap: watch::Receiver<Arc<ContextSnapshot>>,
        provider: Arc<dyn ContextProvider>,
        actions: mpsc::Sender<ActionRequest>,
        sessions: SessionTokens,
        hooks: Option<mpsc::Sender<HookNotification>>,
    ) -> Result<BridgeServer, StartError> {
        let listener = bind(&path).await?;
        let ino = std::fs::metadata(&path)?.ino();
        let uid = std::fs::metadata(&path)?.uid();
        let shared = Shared {
            snap,
            provider,
            actions,
            sessions,
        };
        let task = tokio::spawn(accept_loop(listener, uid, shared, hooks));
        Ok(BridgeServer { path, task, ino })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for BridgeServer {
    fn drop(&mut self) {
        self.task.abort();
        if std::fs::metadata(&self.path).is_ok_and(|m| m.ino() == self.ino) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Creates the directory (0700), then binds `path` (0600). An existing socket that refuses a
/// connection is stale and replaced; one that accepts belongs to another instance.
pub async fn bind(path: &Path) -> Result<UnixListener, StartError> {
    if path.as_os_str().len() > MAX_PATH {
        return Err(StartError::PathTooLong(path.to_owned()));
    }
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no parent directory"))?;
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    if std::fs::symlink_metadata(path).is_ok() {
        match UnixStream::connect(path).await {
            Ok(_) => return Err(StartError::Owned(path.to_owned())),
            Err(_) => std::fs::remove_file(path)?,
        }
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

async fn accept_loop(
    listener: UnixListener,
    uid: u32,
    shared: Shared,
    hooks: Option<mpsc::Sender<HookNotification>>,
) {
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        let shared = shared.clone();
        let hooks = hooks.clone();
        tokio::spawn(async move {
            let _ = connection(stream, uid, shared, hooks).await;
        });
    }
}

/// One connection: peer uid, then either an MCP hello or a one-shot `wb_hook` message.
async fn connection(
    stream: UnixStream,
    uid: u32,
    shared: Shared,
    hooks: Option<mpsc::Sender<HookNotification>>,
) -> io::Result<()> {
    let peer = stream.peer_cred()?;
    if peer.uid() != uid {
        return Ok(());
    }
    let (r, mut w) = stream.into_split();
    let mut reader = BufReader::new(r);
    let mut line = String::new();
    let read = tokio::time::timeout(HELLO_TIMEOUT, async {
        let mut limited = (&mut reader).take(HELLO_MAX as u64);
        limited.read_line(&mut line).await
    })
    .await;
    let Ok(Ok(n)) = read else {
        return Ok(());
    };
    if n == 0 {
        return Ok(());
    }
    let Some(handshake) = hello::parse_handshake(&line) else {
        return Ok(());
    };
    match handshake {
        Handshake::Mcp { session, token } => {
            let Some(mut admitted) = shared.sessions.verify(&session, &token) else {
                return Ok(());
            };
            let sid = admitted.session.clone();
            let sessions = shared.sessions.clone();
            let res = tokio::select! {
                r = crate::mcp::serve(reader, w, &shared, &sid) => r,
                _ = admitted.revoked.wait_for(|r| *r) => Ok(()),
            };
            sessions.disconnected(&sid);
            res
        }
        Handshake::Hook {
            session,
            token,
            mut event,
        } => {
            let Some((sid, label)) = shared.sessions.verify_hook(&session, &token) else {
                return Ok(());
            };
            event.sanitize();
            if let Some(tx) = &hooks {
                // Non-blocking: a full or dropped hook channel must never stall the agent.
                let _ = tx.try_send(HookNotification {
                    session: sid,
                    label,
                    event: *event,
                });
            }
            w.write_all(format!("{}\n", hello::HOOK_OK_REPLY).as_bytes())
                .await?;
            w.flush().await
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::hooks::{HookEvent, HookKind};
    use crate::tools::tests::{FakeProvider, fixture};
    use crate::{SessionId, hello};

    async fn start(dir: &Path) -> (BridgeServer, SessionTokens, mpsc::Receiver<ActionRequest>) {
        let (_tx, rx) = watch::channel(Arc::new(fixture()));
        let (atx, arx) = mpsc::channel(8);
        let sessions = SessionTokens::new();
        let s = BridgeServer::start(
            dir.join("wb").join("bridge.sock"),
            rx,
            Arc::new(FakeProvider::default()),
            atx,
            sessions.clone(),
        )
        .await
        .unwrap();
        (s, sessions, arx)
    }

    /// Reads one line, or `None` at EOF / after 3 s.
    async fn read_line(r: &mut BufReader<tokio::net::unix::OwnedReadHalf>) -> Option<String> {
        let mut l = String::new();
        match tokio::time::timeout(Duration::from_secs(3), r.read_line(&mut l)).await {
            Ok(Ok(0)) | Err(_) | Ok(Err(_)) => None,
            Ok(Ok(_)) => Some(l),
        }
    }

    async fn connect(
        path: &Path,
        hello_line: Option<String>,
    ) -> BufReader<tokio::net::unix::OwnedReadHalf> {
        let s = UnixStream::connect(path).await.unwrap();
        let (r, mut w) = s.into_split();
        if let Some(h) = hello_line {
            w.write_all(format!("{h}\n").as_bytes()).await.unwrap();
        }
        w.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n")
            .await
            .unwrap();
        // Keep the write half open for the test's lifetime.
        std::mem::forget(w);
        BufReader::new(r)
    }

    #[tokio::test]
    async fn socket_is_0600_in_a_0700_dir() {
        let d = tempfile::tempdir().unwrap();
        let (s, _, _) = start(d.path()).await;
        let sock = std::fs::metadata(s.path()).unwrap().permissions().mode() & 0o777;
        let dir = std::fs::metadata(s.path().parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(sock, 0o600);
        assert_eq!(dir, 0o700);
        let p = s.path().to_owned();
        drop(s);
        assert!(!p.exists(), "dropping the server removes its socket");
    }

    #[tokio::test]
    async fn stale_socket_is_replaced_live_one_is_not_stolen() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("wb").join("bridge.sock");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // A stale socket: bound, then its listener gone.
        drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
        assert!(path.exists());
        let (live, _, _) = start(d.path()).await;
        let (_tx, rx) = watch::channel(Arc::new(fixture()));
        let (atx, _arx) = mpsc::channel(1);
        let second = BridgeServer::start(
            path.clone(),
            rx,
            Arc::new(FakeProvider::default()),
            atx,
            SessionTokens::new(),
        )
        .await;
        assert!(matches!(second, Err(StartError::Owned(_))));
        assert!(path.exists(), "the live socket is still there");
        drop(live);
    }

    #[tokio::test]
    async fn hello_gates_every_connection() {
        let d = tempfile::tempdir().unwrap();
        let (s, sessions, _arx) = start(d.path()).await;
        let tok = sessions.mint(SessionId("s1".into()));

        // A valid hello: the ping is answered.
        let mut ok = connect(s.path(), Some(hello::line("s1", tok.expose()))).await;
        let l = read_line(&mut ok).await.expect("answered");
        assert!(l.contains("\"id\":1"), "{l}");

        // A wrong token: closed without an answer.
        let other = SessionTokens::new().mint(SessionId("s1".into()));
        let mut bad = connect(s.path(), Some(hello::line("s1", other.expose()))).await;
        assert_eq!(read_line(&mut bad).await, None);

        // No hello at all (the ping isn't one): closed.
        let mut none = connect(s.path(), None).await;
        assert_eq!(read_line(&mut none).await, None);

        // Revoking drops the live connection.
        sessions.revoke(&SessionId("s1".into()));
        assert_eq!(read_line(&mut ok).await, None);
        // And the token no longer admits.
        let mut again = connect(s.path(), Some(hello::line("s1", tok.expose()))).await;
        assert_eq!(read_line(&mut again).await, None);
    }

    #[tokio::test]
    async fn silent_connection_is_closed_after_two_seconds() {
        let d = tempfile::tempdir().unwrap();
        let (s, _, _) = start(d.path()).await;
        let stream = UnixStream::connect(s.path()).await.unwrap();
        let (r, _w) = stream.into_split();
        let mut r = BufReader::new(r);
        let t0 = std::time::Instant::now();
        let mut l = String::new();
        let n = tokio::time::timeout(Duration::from_secs(5), r.read_line(&mut l))
            .await
            .expect("closed before 5 s")
            .unwrap_or(0);
        assert_eq!(n, 0);
        let waited = t0.elapsed();
        assert!(
            waited >= Duration::from_millis(1900) && waited < Duration::from_secs(4),
            "{waited:?}"
        );
    }

    #[tokio::test]
    async fn overlong_path_fails_clearly() {
        let p = PathBuf::from(format!("/tmp/{}/bridge.sock", "x".repeat(120)));
        assert!(matches!(bind(&p).await, Err(StartError::PathTooLong(_))));
    }

    async fn send_hook(path: &Path, line: &str) -> Option<String> {
        let stream = UnixStream::connect(path).await.unwrap();
        let (r, mut w) = stream.into_split();
        w.write_all(format!("{line}\n").as_bytes()).await.unwrap();
        w.flush().await.unwrap();
        let mut reader = BufReader::new(r);
        let reply = read_line(&mut reader).await;
        // Connection must close immediately after the one-shot reply.
        if reply.is_some() {
            assert_eq!(read_line(&mut reader).await, None);
        }
        reply
    }

    #[tokio::test]
    async fn hook_round_trip_validates_token_forwards_and_never_stalls() {
        let d = tempfile::tempdir().unwrap();
        let (_tx, rx) = watch::channel(Arc::new(fixture()));
        let (atx, _arx) = mpsc::channel(8);
        let (htx, mut hrx) = mpsc::channel(1);
        let sessions = SessionTokens::new();
        let server = BridgeServer::start_with_hooks(
            d.path().join("wb").join("bridge.sock"),
            rx,
            Arc::new(FakeProvider::default()),
            atx,
            sessions.clone(),
            Some(htx),
        )
        .await
        .unwrap();

        let sid = SessionId("hook-s1".into());
        let tok = sessions.mint(sid.clone());
        sessions.set_label(&sid, "Claude Code · acme");

        let ev = HookEvent::from_claude_hook_json(
            "PreToolUse",
            &serde_json::json!({
                "tool_name": "Bash",
                "tool_input": {
                    "command": "clickhousectl cloud service list --api-secret topSecretVal --org acme"
                },
                "cwd": "/work/acme"
            }),
            "claude-code",
        );

        // Valid token: acknowledged, forwarded with session + label, secrets redacted.
        let reply = send_hook(
            server.path(),
            &hello::hook_line("hook-s1", tok.expose(), &ev),
        )
        .await
        .expect("wb_hook_ok reply");
        let parsed: serde_json::Value = serde_json::from_str(reply.trim()).unwrap();
        assert_eq!(parsed, serde_json::json!({"wb_hook_ok": true}));

        // Second hook while the capacity-1 channel is full: still replies immediately (try_send).
        let reply2 = send_hook(
            server.path(),
            &hello::hook_line("hook-s1", tok.expose(), &ev),
        )
        .await
        .expect("wb_hook_ok reply even when channel full");
        assert!(reply2.contains("wb_hook_ok"), "{reply2}");

        let note = hrx.try_recv().expect("first notification queued");
        assert_eq!(note.session, sid);
        assert_eq!(note.label, "Claude Code · acme");
        assert_eq!(note.event.kind, HookKind::PreToolUse);
        assert!(note.event.is_chctl);
        assert!(
            !serde_json::to_string(&note.event)
                .unwrap()
                .contains("topSecretVal")
        );

        // Wrong token: closed without reply, nothing forwarded.
        let other = SessionTokens::new().mint(SessionId("hook-s1".into()));
        assert_eq!(
            send_hook(
                server.path(),
                &hello::hook_line("hook-s1", other.expose(), &ev)
            )
            .await,
            None
        );
        assert!(hrx.try_recv().is_err());

        // Revoked session: rejected.
        sessions.revoke(&sid);
        assert_eq!(
            send_hook(
                server.path(),
                &hello::hook_line("hook-s1", tok.expose(), &ev)
            )
            .await,
            None
        );
        assert!(hrx.try_recv().is_err());
    }
}
