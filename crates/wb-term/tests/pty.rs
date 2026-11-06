//! Real PTYs (unix): output, exit status, a non-reading child, resize, device replies, env.
#![cfg(unix)]
#![allow(clippy::expect_used)] // Test setup failures should panic with a reason.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use wb_term::{
    BackendConfig, ExitStatus, GridSnapshot, OutputSink, Pty, SpawnSpec, TermEvent, TermSize,
    alacritty, spawn_session,
};

#[derive(Default)]
struct Collect {
    out: Mutex<(Vec<u8>, Option<ExitStatus>)>,
    cv: Condvar,
}

impl OutputSink for Collect {
    fn bytes(&self, data: &[u8]) {
        if let Ok(mut g) = self.out.lock() {
            g.0.extend_from_slice(data);
        }
        self.cv.notify_all();
    }
    fn exited(&self, status: ExitStatus) {
        if let Ok(mut g) = self.out.lock() {
            g.1 = Some(status);
        }
        self.cv.notify_all();
    }
}

impl Collect {
    /// Wait until `done` holds or the timeout passes; returns the output and status.
    fn wait(
        &self,
        timeout: Duration,
        done: impl Fn(&[u8], Option<&ExitStatus>) -> bool,
    ) -> (String, Option<ExitStatus>) {
        let deadline = Instant::now() + timeout;
        let mut g = self.out.lock().expect("lock");
        while !done(&g.0, g.1.as_ref()) && Instant::now() < deadline {
            g = self
                .cv
                .wait_timeout(g, deadline - Instant::now())
                .expect("wait")
                .0;
        }
        (String::from_utf8_lossy(&g.0).into_owned(), g.1.clone())
    }
}

fn sh(script: &str) -> SpawnSpec {
    SpawnSpec {
        program: PathBuf::from("/bin/sh"),
        args: vec!["-c".into(), script.into()],
        cwd: std::env::temp_dir(),
        ..SpawnSpec::default()
    }
}

#[test]
fn delivers_output_and_exit_status() {
    let sink = Arc::new(Collect::default());
    let pty = Pty::spawn(
        sh("printf 'hello\\nworld'; exit 3"),
        TermSize::cells(80, 24),
        sink.clone(),
    )
    .expect("spawn");
    assert!(pty.pid().is_some());
    let (out, status) = sink.wait(Duration::from_secs(10), |_, s| s.is_some());
    assert!(out.contains("hello\r\nworld"), "{out:?}");
    assert_eq!(status.map(|s| s.exit_code()), Some(3));
    assert_eq!(pty.try_wait().map(|s| s.exit_code()), Some(3));
}

#[test]
fn writing_to_a_child_that_never_reads_does_not_block() {
    let sink = Arc::new(Collect::default());
    let pty = Pty::spawn(
        sh("stty raw -echo; sleep 30"),
        TermSize::cells(80, 24),
        sink.clone(),
    )
    .expect("spawn");
    let started = Instant::now();
    for _ in 0..64 {
        pty.write(vec![b'x'; 128 * 1024]);
    }
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "write blocked: {:?}",
        started.elapsed()
    );
    pty.hangup();
    let (_, status) = sink.wait(Duration::from_secs(5), |_, s| s.is_some());
    assert!(
        status.is_some_and(|s| !s.success()),
        "hangup ends the child"
    );
}

#[test]
fn resize_reaches_the_child() {
    let sink = Arc::new(Collect::default());
    let pty = Pty::spawn(
        sh("sleep 0.5; stty size"),
        TermSize::cells(80, 24),
        sink.clone(),
    )
    .expect("spawn");
    pty.resize(TermSize::cells(100, 30)).expect("resize");
    assert_eq!(
        pty.resize_throttled(TermSize::cells(101, 30)).ok(),
        Some(false),
        "within 50 ms"
    );
    let (out, _) = sink.wait(Duration::from_secs(10), |_, s| s.is_some());
    assert!(out.contains("30 100"), "{out:?}");
}

#[test]
fn environment_identifies_the_terminal() {
    let sink = Arc::new(Collect::default());
    let mut spec = sh(
        "printf '%s|%s|%s|%s' \"$TERM\" \"$TERM_PROGRAM\" \"${CLICKHOUSECTL_ACTOR-unset}\" \"$WB_X\"",
    );
    spec.env = vec![
        ("WB_X".into(), "set".into()),
        ("CLICKHOUSECTL_ACTOR".into(), "agent:test".into()),
    ];
    spec.env_remove = vec!["CLICKHOUSECTL_ACTOR".into()];
    let _pty = Pty::spawn(spec, TermSize::cells(80, 24), sink.clone()).expect("spawn");
    let (out, _) = sink.wait(Duration::from_secs(10), |_, s| s.is_some());
    assert!(
        out.contains("xterm-256color|ClickHouseWorkbench|unset|set"),
        "{out:?}"
    );
}

#[test]
fn session_renders_output_answers_reports_and_wakes() {
    let wakes = Arc::new(AtomicUsize::new(0));
    let w = wakes.clone();
    let spec = SpawnSpec {
        program: PathBuf::from("/bin/bash"),
        args: vec![
            "-c".into(),
            "stty -echo; printf '\\033]0;Title\\007\\033[6n'; IFS= read -rs -d R x; printf 'got%sR' \"${x:1}\"".into(),
        ],
        cwd: std::env::temp_dir(),
        ..SpawnSpec::default()
    };
    let size = TermSize::cells(40, 5);
    let (pty, session) = spawn_session(
        spec,
        size,
        alacritty(size, BackendConfig::default()),
        move || {
            w.fetch_add(1, Ordering::SeqCst);
        },
    )
    .expect("spawn");
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut snap = GridSnapshot::default();
    let mut events = Vec::new();
    while session.exit_status().is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(session.poll(&mut snap, &mut events));
    assert!(snap.text().contains("got[1;1R"), "{:?}", snap.text());
    assert!(
        events.contains(&TermEvent::Title("Title".into())),
        "{events:?}"
    );
    assert!(
        !events.iter().any(|e| matches!(e, TermEvent::PtyWrite(_))),
        "replies stay internal"
    );
    assert!(wakes.load(Ordering::SeqCst) >= 1);
    assert!(!session.poll(&mut snap, &mut events), "nothing new");
    assert_eq!(pty.try_wait().map(|s| s.exit_code()), Some(0));
}

#[test]
fn foreground_group_is_known() {
    let sink = Arc::new(Collect::default());
    let pty = Pty::spawn(sh("sleep 5"), TermSize::cells(80, 24), sink.clone()).expect("spawn");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut pg = None;
    while pg.is_none() && Instant::now() < deadline {
        pg = pty.foreground_process_group();
    }
    assert!(pg.is_some_and(|g| g > 1));
    drop(pty);
    let (_, status) = sink.wait(Duration::from_secs(5), |_, s| s.is_some());
    assert!(status.is_some(), "dropping the Pty hangs the child up");
}
