//! The PTY driver against a fake PTY that replays a transcript fixture.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::{Arc, Mutex};

use wb_chctl::VecSink;

use super::*;

const KEY: &str = "00000000-0000-4000-8000-000000000009";
const SECRET: &str = "wb-sentinel-secret";

#[derive(Default)]
struct Seen {
    spec: Option<SpawnSpec>,
    writes: Vec<Vec<u8>>,
}

/// Replays `transcript`: up to `API Key: ` at spawn, up to `API Secret: ` after the first write,
/// the rest (plus `echo` of what was written, if set) and `exit` after the second.
struct FakeSpawner {
    seen: Arc<Mutex<Seen>>,
    transcript: &'static str,
    exit: Option<u32>,
    echo_secret: bool,
}

struct FakePty {
    seen: Arc<Mutex<Seen>>,
    out: Arc<dyn OutputSink>,
    rest: Mutex<(String, String)>,
    exit: Option<u32>,
    echo_secret: bool,
}

impl PtySpawner for FakeSpawner {
    fn spawn(&self, spec: SpawnSpec, out: Arc<dyn OutputSink>) -> io::Result<Box<dyn PtyHandle>> {
        self.seen.lock().unwrap().spec = Some(spec);
        let t = self.transcript;
        let (first, rest) = match t.find(KEY_PROMPT) {
            Some(i) => t.split_at(i + KEY_PROMPT.len()),
            None => (t, ""),
        };
        let (second, third) = match rest.find(SECRET_PROMPT) {
            Some(i) => rest.split_at(i + SECRET_PROMPT.len()),
            None => (rest, ""),
        };
        out.bytes(first.as_bytes());
        Ok(Box::new(FakePty {
            seen: self.seen.clone(),
            out,
            rest: Mutex::new((second.to_owned(), third.to_owned())),
            exit: self.exit,
            echo_secret: self.echo_secret,
        }))
    }
}

impl PtyHandle for FakePty {
    fn write(&self, bytes: Vec<u8>) {
        let n = {
            let mut s = self.seen.lock().unwrap();
            s.writes.push(bytes.clone());
            s.writes.len()
        };
        let mut rest = self.rest.lock().unwrap();
        if n == 1 {
            let second = std::mem::take(&mut rest.0);
            self.out.bytes(second.as_bytes());
        } else if n == 2 {
            if self.echo_secret {
                self.out.bytes(&bytes);
            }
            let third = std::mem::take(&mut rest.1);
            self.out.bytes(third.as_bytes());
            if let Some(code) = self.exit {
                self.out.exited(ExitStatus::with_exit_code(code));
            }
        }
    }

    fn hangup(&self) {}
}

fn driver(
    transcript: &'static str,
    exit: Option<u32>,
    echo_secret: bool,
) -> (PtyLogin, Arc<Mutex<Seen>>, Arc<VecSink>) {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let sink = VecSink::new();
    let spawner = FakeSpawner {
        seen: seen.clone(),
        transcript,
        exit,
        echo_secret,
    };
    let d = PtyLogin::new(
        Box::new(spawner),
        PathBuf::from("clickhousectl"),
        Some(sink.clone()),
        Arc::new(|| {}),
    );
    (d, seen, sink)
}

fn request() -> KeyRequest {
    KeyRequest {
        key: KEY.to_owned(),
        secret: Secret::from(SECRET),
        cwd: Some(PathBuf::from("/fixture/acme")),
    }
}

#[test]
fn writes_the_key_then_the_secret_after_their_prompts_and_records_the_argv() {
    let (mut d, seen, sink) = driver(
        include_str!("../../../../../fixtures/chctl/cloud-auth-login.key.txt"),
        Some(0),
        false,
    );
    d.start(request(), 0.0);
    // `API Key: ` is there: the key goes, the secret prompt comes back.
    assert_eq!(d.poll(0.0), None);
    assert_eq!(
        seen.lock().unwrap().writes,
        [format!("{KEY}\r").into_bytes()]
    );
    // The secret waits for the settle after its prompt.
    assert_eq!(d.poll(0.05), None);
    assert_eq!(seen.lock().unwrap().writes.len(), 1);
    assert!(d.deadline().is_some_and(|t| t <= 0.05 + SETTLE_SECS + 1e-9));
    let outcome = d.poll(0.05 + SETTLE_SECS);
    let writes = seen.lock().unwrap().writes.clone();
    assert_eq!(writes[1], format!("{SECRET}\r").into_bytes());
    let Some(KeyOutcome::Saved(report)) = outcome else {
        panic!("not saved: {outcome:?}");
    };
    assert!(report.saved.ends_with("credentials.json"));
    assert!(!d.running());

    // Neither the key nor the secret is in argv or env.
    let spec = seen.lock().unwrap().spec.clone().expect("spawned");
    assert_eq!(spec.args, ARGS);
    assert_eq!(spec.cwd, PathBuf::from("/fixture/acme"));
    let all: Vec<&str> = spec
        .args
        .iter()
        .map(String::as_str)
        .chain(spec.env.iter().flat_map(|(k, v)| [k.as_str(), v.as_str()]))
        .collect();
    for a in all {
        assert!(!a.contains(SECRET) && !a.contains(KEY), "{a}");
    }
    assert!(
        spec.env
            .iter()
            .any(|(k, v)| k == ACTOR_ENV && v == APP_ACTOR)
    );

    // The hand-made record: argv, cwd, ok; never a secret.
    let recs = sink.latest();
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].args, ARGS);
    assert_eq!(
        recs[0].cwd.as_deref(),
        Some(std::path::Path::new("/fixture/acme"))
    );
    assert_eq!(recs[0].outcome, Outcome::Ok);
    assert!(recs[0].mutating);
    let json = serde_json::to_string(&sink.records()).unwrap();
    assert!(!json.contains(SECRET));
}

#[test]
fn exit_4_is_rejected_and_recorded_as_auth_required() {
    let (mut d, _, sink) = driver(
        include_str!("../../../../../fixtures/chctl/cloud-auth-login.key-rejected.txt"),
        Some(4),
        false,
    );
    d.start(request(), 0.0);
    d.poll(0.0);
    d.poll(0.01);
    let outcome = d.poll(1.0);
    let Some(KeyOutcome::Rejected { message }) = outcome else {
        panic!("not rejected: {outcome:?}");
    };
    assert!(message.contains("not saved"), "{message}");
    assert_eq!(
        sink.latest()[0].outcome,
        Outcome::Failed {
            exit: 4,
            code: Some("auth_required".to_owned())
        }
    );
}

#[test]
fn no_prompt_gives_up_after_the_prompt_timeout_with_the_last_line() {
    let (mut d, seen, sink) = driver("Loading credentials…\r\n", None, false);
    d.start(request(), 0.0);
    assert_eq!(d.poll(PROMPT_SECS - 0.5), None);
    let outcome = d.poll(PROMPT_SECS);
    assert_eq!(
        outcome,
        Some(KeyOutcome::NoResponse {
            last_line: "Loading credentials…".to_owned()
        })
    );
    assert!(seen.lock().unwrap().writes.is_empty());
    assert_eq!(sink.latest()[0].outcome, Outcome::TimedOut);
}

#[test]
fn an_echoed_secret_is_masked_and_the_whole_login_times_out() {
    let (mut d, _, _) = driver("API Key: \r\nAPI Secret: ", None, true);
    d.start(request(), 0.0);
    d.poll(0.0);
    d.poll(0.01);
    assert_eq!(d.poll(0.2), None);
    let Some(KeyOutcome::NoResponse { last_line }) = d.poll(TOTAL_SECS) else {
        panic!("did not time out");
    };
    assert!(!last_line.contains(SECRET), "{last_line}");
    assert!(last_line.contains(MASK), "{last_line}");
}

#[test]
fn cancel_records_cancelled() {
    let (mut d, _, sink) = driver("API Key: ", None, false);
    d.start(request(), 0.0);
    d.cancel();
    assert!(!d.running());
    assert_eq!(sink.latest()[0].outcome, Outcome::Cancelled);
}

#[test]
fn direct_api_key_login_invocation_sets_args_project_dir_and_redacts_secret() {
    let dir = Path::new("/fixture/acme");
    let inv = direct_api_key_login_invocation(KEY, &Secret::from(SECRET), Some(dir));
    assert_eq!(
        inv.args,
        [
            "cloud",
            "auth",
            "login",
            "--api-key",
            KEY,
            "--api-secret",
            SECRET,
            "--json"
        ]
    );
    assert!(inv.mutating);
    assert!(inv.secret_args.contains(&6));
    assert_eq!(inv.cwd.as_deref(), Some(dir));
    assert!(
        inv.env
            .iter()
            .any(|(k, v)| k == wb_chctl::PROJECT_DIR_ENV && v == "/fixture/acme")
    );

    let shown = inv.display();
    assert!(!shown.contains(SECRET), "{shown}");
    assert!(!shown.contains(KEY), "{shown}");
    assert_eq!(
        shown,
        "clickhousectl cloud auth login --api-key '<redacted>' --api-secret '<redacted>' --json"
    );

    let dbg = format!("{inv:?}");
    assert!(!dbg.contains(SECRET), "{dbg}");

    let rec = CommandRecord::for_invocation(1, Uuid::new_v4(), &inv, APP_ACTOR);
    assert_eq!(
        rec.args,
        [
            "cloud",
            "auth",
            "login",
            "--api-key",
            "<redacted>",
            "--api-secret",
            "<redacted>",
            "--json"
        ]
    );
    let json = serde_json::to_string(&rec).unwrap();
    assert!(!json.contains(SECRET), "{json}");
}

#[test]
fn direct_key_login_handles_saved_unverified_rejected_and_redacts_log() {
    let sink = VecSink::new();
    let ok_toml = r#"
name = "direct-ok"
chctl_version = "0.6.1"

[[rule]]
argv = ["cloud", "auth", "login", "--api-key", "*", "--api-secret", "*", "--json"]
stdout = "chctl/cloud-auth-login.key.txt"
"#;
    let sc = wb_chctl::fake::Scenario::parse(ok_toml, &wb_chctl::fake::fixtures_dir()).unwrap();
    let fake = Arc::new(FakeChctl::new(sc, sink.clone()));
    let mut d = DirectKeyLogin::inline(fake);
    d.start(request(), 0.0);
    assert!(d.running());
    assert_eq!(d.deadline(), Some(0.0));
    let Some(KeyOutcome::Saved(report)) = d.poll(0.0) else {
        panic!("expected Saved");
    };
    assert!(report.saved.ends_with("credentials.json"));
    assert!(!d.running());
    let log = serde_json::to_string(&sink.records()).unwrap();
    assert!(!log.contains(SECRET), "{log}");

    let rej_toml = r#"
name = "direct-rejected"
chctl_version = "0.6.1"

[[rule]]
argv = ["cloud", "auth", "login", "--api-key", "*", "--api-secret", "*", "--json"]
exit = 4
stderr = "chctl/cloud-auth-login.key-rejected.txt"
"#;
    let sc = wb_chctl::fake::Scenario::parse(rej_toml, &wb_chctl::fake::fixtures_dir()).unwrap();
    let fake = Arc::new(FakeChctl::new(sc, VecSink::new()));
    let mut d = DirectKeyLogin::inline(fake);
    d.start(request(), 0.0);
    let Some(KeyOutcome::Rejected { message }) = d.poll(0.0) else {
        panic!("expected Rejected");
    };
    assert!(message.contains("not saved"), "{message}");

    let unverified_toml = r#"
name = "direct-unverified"
chctl_version = "0.6.1"

[[rule]]
argv = ["cloud", "auth", "login", "--api-key", "*", "--api-secret", "*", "--json"]
stdout_inline = '{"saved":"/fixture/acme/.clickhouse/credentials.json","verification":"unverified","warning":"offline"}'
"#;
    let sc =
        wb_chctl::fake::Scenario::parse(unverified_toml, &wb_chctl::fake::fixtures_dir()).unwrap();
    let fake = Arc::new(FakeChctl::new(sc, VecSink::new()));
    let mut d = DirectKeyLogin::inline(fake);
    d.start(request(), 0.0);
    let Some(KeyOutcome::SavedUnverified { warning, .. }) = d.poll(0.0) else {
        panic!("expected SavedUnverified");
    };
    assert_eq!(warning, "offline");
}
