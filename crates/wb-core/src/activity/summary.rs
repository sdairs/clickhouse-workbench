//! One summary mapper for every source (FU-17): a chctl command (an argv from the command log, or
//! a journal entry's command path and target) becomes a [`Phrase`], a DDL statement becomes prose
//! ([`ddl`]), and [`text`] says the phrase in the form its outcome asks for:
//!
//! - ok: the done form, "started dev";
//! - failed: the attempt form with a human reason, "couldn't start dev: port in use";
//! - unknown (a timeout): "create analytics-staging: outcome unknown";
//! - cancelled: "stop dev: cancelled"; running: "starting dev…".
//!
//! The timeline, the Service page's Activity tab and the Fleet's Recent activity strip all read
//! summaries made here, so a failure never reads as a success anywhere.

use super::Outcome;

/// A command's phrase in its three forms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Phrase {
    /// "started dev".
    pub done: String,
    /// "start dev" (after "couldn't", before ": outcome unknown").
    pub attempt: String,
    /// "starting dev".
    pub doing: String,
    /// A whole failed form that doesn't follow "couldn't …" ("sign-in failed").
    pub failed: Option<String>,
}

impl Phrase {
    fn new(done: String, attempt: String, doing: String) -> Phrase {
        Phrase {
            done,
            attempt,
            doing,
            failed: None,
        }
    }
}

/// The phrase for `outcome` (see the module docs).
pub fn text(p: &Phrase, outcome: &Outcome) -> String {
    match outcome {
        Outcome::Ok => p.done.clone(),
        Outcome::Running => format!("{}…", p.doing),
        Outcome::Cancelled => format!("{}: cancelled", p.attempt),
        Outcome::Unknown => format!("{}: outcome unknown", p.attempt),
        Outcome::Failed { code } => {
            let why = code.as_deref().map(reason).filter(|r| !r.is_empty());
            match (&p.failed, why) {
                (Some(f), Some(w)) if w != SIGN_IN_NEEDED => format!("{f}: {w}"),
                (Some(f), _) => f.clone(),
                (None, Some(w)) => format!("couldn't {}: {w}", p.attempt),
                (None, None) => format!("couldn't {}", p.attempt),
            }
        }
    }
}

const SIGN_IN_NEEDED: &str = "sign-in needed";

/// A chctl or ClickHouse error code as people read it: `port_in_use` → "port in use", exit 4 →
/// "sign-in needed". ClickHouse's `Code 47` stays as it is.
pub fn reason(code: &str) -> String {
    let code = code.trim();
    let tail = code.rsplit(" · ").next().unwrap_or(code);
    match tail {
        "auth_required" | "exit 4" | "unauthorized" | "not_signed_in" => SIGN_IN_NEEDED.to_owned(),
        "port_in_use" => "port in use".to_owned(),
        "server_not_running" => "server not running".to_owned(),
        "timeout" => "timed out".to_owned(),
        "spawn" => "couldn't run clickhousectl".to_owned(),
        "http_4xx" => "request refused".to_owned(),
        "http_5xx" => "Cloud error".to_owned(),
        "startup_exit" => "the server exited on start".to_owned(),
        c if c.starts_with("Code ") || c.starts_with("exit ") => c.to_owned(),
        c => c.replace(['_', '-'], " "),
    }
}

fn phrase(done: &str, attempt: &str, doing: &str, object: &str) -> Phrase {
    Phrase::new(
        format!("{done} {object}"),
        format!("{attempt} {object}"),
        format!("{doing} {object}"),
    )
}

/// The phrase for a command path (`local clickhouse start`, `cloud service scale`, as the words of
/// an argv without flags or as a journal entry's `command`) and the object it names, if known.
/// `None` for a command this doesn't know.
pub fn of_path(words: &[&str], object: Option<&str>) -> Option<Phrase> {
    let p = match words {
        ["local", group, verb, ..] if matches!(*group, "clickhouse" | "server" | "postgres") => {
            let pg = *group == "postgres";
            let fallback = if pg { "a Postgres server" } else { "a server" };
            let o = object.unwrap_or(fallback);
            match *verb {
                "start" => phrase("started", "start", "starting", o),
                "stop" => phrase("stopped", "stop", "stopping", o),
                "stop-all" => {
                    let all = if pg {
                        "all Postgres servers"
                    } else {
                        "all servers"
                    };
                    phrase("stopped", "stop", "stopping", all)
                }
                "remove" => phrase("removed", "remove", "removing", o),
                "dotenv" => match object {
                    Some(n) => phrase("wrote .env for", "write .env for", "writing .env for", n),
                    None => Phrase::new(
                        "wrote .env".into(),
                        "write .env".into(),
                        "writing .env".into(),
                    ),
                },
                _ => return None,
            }
        }
        ["local", "install", ..] => phrase(
            "installed",
            "install",
            "installing",
            object.unwrap_or("a version"),
        ),
        ["local", "use", ..] => phrase(
            "switched to",
            "switch to",
            "switching to",
            object.unwrap_or("a version"),
        ),
        ["local", "remove", ..] => phrase(
            "removed version",
            "remove version",
            "removing version",
            object.unwrap_or(""),
        ),
        ["local", "init", ..] => Phrase::new(
            "initialised project".into(),
            "initialise project".into(),
            "initialising project".into(),
        ),
        ["local", "client", ..] => match object {
            Some(o) => phrase("ran SQL on", "run SQL on", "running SQL on", o),
            None => Phrase::new("ran SQL".into(), "run SQL".into(), "running SQL".into()),
        },
        ["cloud", "auth", "login", ..] => Phrase {
            failed: Some("sign-in failed".into()),
            ..Phrase::new(
                "signed in to Cloud".into(),
                "sign in to Cloud".into(),
                "signing in to Cloud".into(),
            )
        },
        ["cloud", "auth", "logout", ..] => Phrase::new(
            "signed out of Cloud".into(),
            "sign out of Cloud".into(),
            "signing out of Cloud".into(),
        ),
        ["cloud", group, verb, ..]
            if wb_chctl::invocation::is_cloud_clickhouse_group(group)
                || matches!(*group, "postgres" | "pg") =>
        {
            let fallback = if matches!(*group, "postgres" | "pg") {
                "a Postgres service"
            } else {
                "a service"
            };
            let o = object.unwrap_or(fallback);
            match *verb {
                "create" => phrase("created", "create", "creating", o),
                "delete" => phrase("deleted", "delete", "deleting", o),
                "start" => phrase("started", "start", "starting", o),
                "stop" => phrase("stopped", "stop", "stopping", o),
                "wake" => phrase("woke", "wake", "waking", o),
                "scale" => phrase("scaled", "scale", "scaling", o),
                "update" => phrase("updated", "update", "updating", o),
                "restart" => phrase("restarted", "restart", "restarting", o),
                "query" => phrase("ran SQL on", "run SQL on", "running SQL on", o),
                "reset-password" => phrase(
                    "reset the password of",
                    "reset the password of",
                    "resetting the password of",
                    o,
                ),
                _ => return None,
            }
        }
        _ => return None,
    };
    Some(Phrase {
        done: p.done.trim_end().to_owned(),
        attempt: p.attempt.trim_end().to_owned(),
        doing: p.doing.trim_end().to_owned(),
        failed: p.failed,
    })
}

/// Flags that take a value (`--flag VALUE`), so the value isn't read as the object.
const VALUED: &[&str] = &[
    "--version",
    "--name",
    "--org-id",
    "--org-name",
    "--http-port",
    "--tcp-port",
    "--port",
    "--config",
    "--project",
    "--provider",
    "--region",
    "--profile",
    "--min-replica-memory-gb",
    "--max-replica-memory-gb",
    "--num-replicas",
    "--min-replicas",
    "--max-replicas",
    "--idle-timeout-minutes",
    "--ip-allow",
    "--remove-ip-allow",
    "--release-channel",
    "--tag",
    "--size",
    "--postgres-version",
    "--queries-file",
    "--format",
    "--output",
    "--api-key",
    "--api-secret",
];

/// The words of `args` that aren't flags or flag values.
pub fn positional(args: &[String]) -> Vec<&str> {
    let mut out = Vec::new();
    let mut skip = false;
    for a in args {
        if skip {
            skip = false;
            continue;
        }
        if a.starts_with("--") {
            // `--name=x` carries its value; `--name x` takes the next word.
            if !a.contains('=') && VALUED.contains(&a.as_str()) {
                skip = true;
            }
            continue;
        }
        if a.starts_with('-') && a.len() > 1 {
            continue;
        }
        out.push(a.as_str());
    }
    out
}

/// The phrase for an argv, Cloud ids named by `name` (else their short id); `None` for a
/// command this doesn't know.
pub fn of_args(args: &[String], name: &dyn Fn(&str) -> Option<String>) -> Option<Phrase> {
    let words = positional(args);
    let (path_len, object): (usize, Option<String>) = match words.as_slice() {
        ["local", "clickhouse" | "server" | "postgres", _, rest @ ..] => {
            (3, rest.first().map(|s| (*s).to_owned()))
        }
        ["local", _, rest @ ..] => (2, rest.first().map(|s| (*s).to_owned())),
        ["cloud", group, "create", ..]
            if wb_chctl::invocation::is_cloud_clickhouse_group(group)
                || matches!(*group, "postgres" | "pg") =>
        {
            (
                3,
                super::sources::flag_value(args, "--name").map(str::to_owned),
            )
        }
        ["cloud", group, _, rest @ ..]
            if wb_chctl::invocation::is_cloud_clickhouse_group(group)
                || matches!(*group, "postgres" | "pg") =>
        {
            (
                3,
                rest.first()
                    .map(|id| name(id).unwrap_or_else(|| super::short_id(id))),
            )
        }
        ["cloud", "auth", _, ..] => (3, None),
        _ => return None,
    };
    of_path(&words[..path_len.min(words.len())], object.as_deref())
}

// ---------------------------------------------------------------------------------------------
// DDL as prose.

/// A statement's tokens: split on whitespace, `(` and `,` kept as their own tokens, quotes kept
/// inside their token. Comments (`/* … */`, `-- …`) are dropped.
fn tokens(sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut chars = sql.chars().peekable();
    let flush = |cur: &mut String, out: &mut Vec<String>| {
        if !cur.is_empty() {
            out.push(std::mem::take(cur));
        }
    };
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            cur.push(c);
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '`' | '"' | '\'' => {
                quote = Some(c);
                cur.push(c);
            }
            '/' if chars.peek() == Some(&'*') => {
                flush(&mut cur, &mut out);
                let mut prev = ' ';
                for d in chars.by_ref() {
                    if prev == '*' && d == '/' {
                        break;
                    }
                    prev = d;
                }
            }
            '-' if chars.peek() == Some(&'-') => {
                flush(&mut cur, &mut out);
                for d in chars.by_ref() {
                    if d == '\n' {
                        break;
                    }
                }
            }
            '(' | ')' | ',' | ';' => {
                flush(&mut cur, &mut out);
                out.push(c.to_string());
            }
            c if c.is_whitespace() => flush(&mut cur, &mut out),
            c => cur.push(c),
        }
    }
    flush(&mut cur, &mut out);
    out
}

/// An identifier without its quotes: `` `analytics`.`events` `` → `analytics.events`.
fn ident(t: &str) -> String {
    t.chars().filter(|c| !matches!(c, '`' | '"')).collect()
}

struct Words {
    t: Vec<String>,
    i: usize,
}

impl Words {
    fn peek(&self) -> Option<&str> {
        self.t.get(self.i).map(String::as_str)
    }
    fn is(&self, kw: &str) -> bool {
        self.peek().is_some_and(|w| w.eq_ignore_ascii_case(kw))
    }
    /// Takes `kws` when the next words are exactly them.
    fn take(&mut self, kws: &[&str]) -> bool {
        let ok = kws.iter().enumerate().all(|(j, k)| {
            self.t
                .get(self.i + j)
                .is_some_and(|w| w.eq_ignore_ascii_case(k))
        });
        if ok {
            self.i += kws.len();
        }
        ok
    }
    fn next(&mut self) -> Option<String> {
        let w = self.t.get(self.i).cloned();
        self.i += usize::from(w.is_some());
        w
    }
    /// An object name, qualified with `db` when it has no database and `qualify`.
    fn name(&mut self, db: &str, qualify: bool) -> Option<String> {
        let n = ident(&self.next()?);
        if n.is_empty() || n == "(" {
            return None;
        }
        Some(if qualify && !n.contains('.') && !db.is_empty() {
            format!("{db}.{n}")
        } else {
            n
        })
    }
    fn skip_cluster(&mut self) {
        if self.take(&["ON", "CLUSTER"]) {
            self.next();
        }
    }
}

/// The object kind after CREATE/DROP: its prefix in the prose ("" for a table) and whether its
/// name takes the current database.
fn object_kind(w: &mut Words) -> Option<(String, bool)> {
    w.take(&["TEMPORARY"]);
    for (kws, label, qualify) in [
        (&["MATERIALIZED", "VIEW"][..], "materialized view ", true),
        (&["LIVE", "VIEW"][..], "live view ", true),
        (&["WINDOW", "VIEW"][..], "window view ", true),
        (&["TABLE"][..], "", true),
        (&["VIEW"][..], "view ", true),
        (&["DICTIONARY"][..], "dictionary ", true),
        (&["DATABASE"][..], "database ", false),
        (&["FUNCTION"][..], "function ", false),
        (&["USER"][..], "user ", false),
        (&["ROLE"][..], "role ", false),
        (&["ROW", "POLICY"][..], "row policy ", false),
        (&["SETTINGS", "PROFILE"][..], "settings profile ", false),
        (&["QUOTA"][..], "quota ", false),
        (&["NAMED", "COLLECTION"][..], "named collection ", false),
    ] {
        if w.take(kws) {
            return Some((label.to_owned(), qualify));
        }
    }
    None
}

/// What an `ALTER TABLE` does, from its first action: "add column country", "drop column nope",
/// "modify ttl", "delete rows".
fn alter_action(w: &mut Words) -> Option<String> {
    let first = w.next()?.to_lowercase();
    let column_verbs = [
        "add",
        "drop",
        "modify",
        "clear",
        "comment",
        "rename",
        "materialize",
    ];
    if column_verbs.contains(&first.as_str()) {
        for obj in ["column", "index", "projection", "constraint", "statistics"] {
            if w.is(obj) {
                w.next();
                w.take(&["IF", "NOT", "EXISTS"]);
                w.take(&["IF", "EXISTS"]);
                let n = w.next().map(|n| ident(&n)).unwrap_or_default();
                return Some(format!("{first} {obj} {n}").trim_end().to_owned());
            }
        }
    }
    Some(match first.as_str() {
        "delete" => "delete rows".to_owned(),
        "update" => "update rows".to_owned(),
        _ => match w.peek() {
            Some(n) if n.chars().all(|c| c.is_ascii_alphabetic()) => {
                format!("{first} {}", n.to_lowercase())
            }
            _ => first,
        },
    })
}

/// A DDL statement as prose: "created analytics.events_hourly", "altered analytics.events (add
/// column country)", "granted SELECT on analytics.* to reader". Never a cut statement; the full
/// SQL stays in the inspector. `db` qualifies a name that has no database; `query_kind` is the
/// fallback's word ("ran a create statement").
pub fn ddl(sql: &str, db: &str, query_kind: &str) -> String {
    ddl_phrase(sql, db, query_kind).done
}

/// [`ddl`] as a [`Phrase`], so a failed statement reads "couldn't create analytics.x: Code 57".
pub fn ddl_phrase(sql: &str, db: &str, query_kind: &str) -> Phrase {
    let Some(done) = ddl_parsed(sql, db) else {
        let k = query_kind.trim().to_lowercase();
        let k = if k.is_empty() { "DDL".to_owned() } else { k };
        let a = if k.starts_with(['a', 'e', 'i', 'o', 'u']) {
            "an"
        } else {
            "a"
        };
        return Phrase::new(
            format!("ran {a} {k} statement"),
            format!("run {a} {k} statement"),
            format!("running {a} {k} statement"),
        );
    };
    let (verb, rest) = done.split_once(' ').unwrap_or((done.as_str(), ""));
    let (attempt, doing) = match verb {
        "created" => ("create", "creating"),
        "attached" => ("attach", "attaching"),
        "dropped" => ("drop", "dropping"),
        "detached" => ("detach", "detaching"),
        "restored" => ("restore", "restoring"),
        "truncated" => ("truncate", "truncating"),
        "renamed" => ("rename", "renaming"),
        "exchanged" => ("exchange", "exchanging"),
        "altered" => ("alter", "altering"),
        "granted" => ("grant", "granting"),
        "revoked" => ("revoke", "revoking"),
        _ => (verb, verb),
    };
    Phrase::new(
        done.clone(),
        format!("{attempt} {rest}"),
        format!("{doing} {rest}"),
    )
}

fn ddl_parsed(sql: &str, db: &str) -> Option<String> {
    let mut w = Words {
        t: tokens(sql),
        i: 0,
    };
    let verb = w.next()?.to_uppercase();
    match verb.as_str() {
        "CREATE" | "ATTACH" | "REPLACE" => {
            w.take(&["OR", "REPLACE"]);
            let (kind, qualify) = object_kind(&mut w)?;
            w.take(&["IF", "NOT", "EXISTS"]);
            let n = w.name(db, qualify)?;
            let done = if verb == "ATTACH" {
                "attached"
            } else {
                "created"
            };
            Some(format!("{done} {kind}{n}"))
        }
        "DROP" | "DETACH" => {
            let (kind, qualify) = object_kind(&mut w)?;
            w.take(&["IF", "EXISTS"]);
            let n = w.name(db, qualify)?;
            let done = if verb == "DETACH" {
                "detached"
            } else {
                "dropped"
            };
            Some(format!("{done} {kind}{n}"))
        }
        "UNDROP" => {
            w.take(&["TABLE"]);
            Some(format!("restored {}", w.name(db, true)?))
        }
        "TRUNCATE" => {
            w.take(&["TEMPORARY"]);
            w.take(&["TABLE"]);
            w.take(&["IF", "EXISTS"]);
            Some(format!("truncated {}", w.name(db, true)?))
        }
        "RENAME" => {
            let (kind, qualify) = if w.take(&["TABLE"]) {
                (String::new(), true)
            } else {
                object_kind(&mut w).unwrap_or_default()
            };
            let from = w.name(db, qualify)?;
            if !w.take(&["TO"]) {
                return None;
            }
            let to = w.name(db, qualify)?;
            Some(format!("renamed {kind}{from} to {to}"))
        }
        "EXCHANGE" => {
            w.take(&["TABLES"]);
            let a = w.name(db, true)?;
            w.take(&["AND"]);
            Some(format!("exchanged {a} and {}", w.name(db, true)?))
        }
        "ALTER" => {
            let (kind, qualify) = object_kind(&mut w)?;
            let n = w.name(db, qualify)?;
            w.skip_cluster();
            match alter_action(&mut w) {
                Some(a) if qualify => Some(format!("altered {kind}{n} ({a})")),
                _ => Some(format!("altered {kind}{n}")),
            }
        }
        "GRANT" | "REVOKE" => {
            let (on, to, done) = if verb == "GRANT" {
                ("ON", "TO", "granted")
            } else {
                ("ON", "FROM", "revoked")
            };
            w.skip_cluster();
            let mut privs: Vec<String> = Vec::new();
            while let Some(t) = w.peek() {
                if t.eq_ignore_ascii_case(on) || t.eq_ignore_ascii_case(to) {
                    break;
                }
                let t = w.next().unwrap_or_default();
                if t == "," {
                    if let Some(last) = privs.last_mut() {
                        last.push(',');
                    }
                } else {
                    privs.push(t);
                }
            }
            let privs = privs.join(" ");
            let object = if w.take(&[on]) {
                w.next().map(|o| ident(&o))
            } else {
                None
            };
            let who = if w.take(&[to]) {
                w.next().map(|o| ident(&o))
            } else {
                None
            };
            let prep = if verb == "GRANT" { "to" } else { "from" };
            let mut out = format!("{done} {privs}");
            if let Some(o) = object {
                out = format!("{out} on {o}");
            }
            if let Some(who) = who {
                out = format!("{out} {prep} {who}");
            }
            (!privs.is_empty()).then_some(out)
        }
        _ => None,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn v(s: &str) -> Vec<String> {
        s.split_whitespace().map(str::to_owned).collect()
    }

    fn says(args: &str, o: &Outcome) -> String {
        text(&of_args(&v(args), &|_| None).unwrap(), o)
    }

    fn failed(code: &str) -> Outcome {
        Outcome::Failed {
            code: Some(code.to_owned()),
        }
    }

    #[test]
    fn ok_failed_and_unknown_read_differently() {
        let start = "local clickhouse start dev --json";
        assert_eq!(says(start, &Outcome::Ok), "started dev");
        assert_eq!(
            says(start, &failed("port_in_use")),
            "couldn't start dev: port in use"
        );
        assert_eq!(says(start, &Outcome::Running), "starting dev…");
        assert_eq!(says(start, &Outcome::Cancelled), "start dev: cancelled");
        assert_eq!(
            says(
                "cloud service create --name analytics-staging --org-id O",
                &Outcome::Unknown
            ),
            "create analytics-staging: outcome unknown"
        );
        assert_eq!(
            says("local clickhouse dotenv dev", &failed("server_not_running")),
            "couldn't write .env for dev: server not running"
        );
        assert_eq!(
            says("cloud auth login --json", &failed("auth_required")),
            "sign-in failed"
        );
        assert_eq!(
            says("cloud auth login --json", &failed("timeout")),
            "sign-in failed: timed out"
        );
        let stop = of_args(&v("cloud service stop S --org-id O"), &|id| {
            (id == "S").then(|| "prod-eu".to_owned())
        })
        .unwrap();
        assert_eq!(
            text(&stop, &failed("auth_required")),
            "couldn't stop prod-eu: sign-in needed"
        );
        assert_eq!(
            text(&stop, &Outcome::Failed { code: None }),
            "couldn't stop prod-eu"
        );
        // No success verb in any non-ok form.
        for o in [failed("x"), Outcome::Unknown, Outcome::Cancelled] {
            assert!(!says(start, &o).contains("started"), "{o:?}");
        }
    }

    #[test]
    fn paths_and_argv_give_one_phrase() {
        assert_eq!(
            of_path(&["local", "clickhouse", "start"], Some("test")),
            of_args(&v("local clickhouse start test --version latest"), &|_| {
                None
            })
        );
        assert_eq!(
            of_path(&["local", "init"], None).unwrap().done,
            "initialised project"
        );
        assert_eq!(
            of_path(&["cloud", "service", "scale"], Some("prod-eu"))
                .unwrap()
                .done,
            "scaled prod-eu"
        );
        assert_eq!(
            of_path(&["cloud", "clickhouse", "scale"], Some("prod-eu"))
                .unwrap()
                .done,
            "scaled prod-eu"
        );
        assert_eq!(
            of_path(&["cloud", "ch", "start"], Some("prod-eu"))
                .unwrap()
                .done,
            "started prod-eu"
        );
        assert_eq!(
            of_args(
                &v("cloud clickhouse create --name analytics-staging --org-id O"),
                &|_| None
            )
            .unwrap()
            .done,
            "created analytics-staging"
        );
        assert!(of_path(&["cloud", "saved-query", "create"], None).is_none());
        assert_eq!(
            of_args(
                &v("cloud service delete 4b1e0c2d-aaaa-bbbb-cccc --org-id O"),
                &|_| None
            )
            .unwrap()
            .done,
            "deleted 4b1e0c2d…"
        );
    }

    #[test]
    fn ddl_is_prose_never_a_cut_statement() {
        let cases = [
            (
                "CREATE TABLE analytics.events_hourly ( `hour` DateTime, `events` UInt64 ) ENGINE = SummingMergeTree ORDER BY hour",
                "default",
                "created analytics.events_hourly",
            ),
            (
                "ALTER TABLE analytics.events ADD COLUMN `country` LowCardinality(String)",
                "analytics",
                "altered analytics.events (add column country)",
            ),
            (
                "ALTER TABLE events DROP COLUMN IF EXISTS `nope`",
                "analytics",
                "altered analytics.events (drop column nope)",
            ),
            ("DROP TABLE tmp.scratch", "tmp", "dropped tmp.scratch"),
            (
                "GRANT SELECT ON analytics.* TO reader",
                "default",
                "granted SELECT on analytics.* to reader",
            ),
            (
                "CREATE MATERIALIZED VIEW analytics.orders_daily_mv TO analytics.orders_daily AS SELECT 1",
                "analytics",
                "created materialized view analytics.orders_daily_mv",
            ),
            (
                "TRUNCATE TABLE analytics.staging_events",
                "analytics",
                "truncated analytics.staging_events",
            ),
            (
                "CREATE DATABASE IF NOT EXISTS shop ON CLUSTER default",
                "default",
                "created database shop",
            ),
            ("RENAME TABLE a TO b", "shop", "renamed shop.a to shop.b"),
            (
                "/* chwb:compare */ CREATE TEMPORARY TABLE chwb_probe (x UInt8)",
                "",
                "created chwb_probe",
            ),
            (
                "ALTER TABLE t ON CLUSTER c DELETE WHERE x = 1",
                "db",
                "altered db.t (delete rows)",
            ),
        ];
        for (sql, db, want) in cases {
            assert_eq!(ddl(sql, db, "Create"), want, "{sql}");
        }
        assert_eq!(
            ddl("OPTIMIZE TABLE t", "db", "Alter"),
            "ran an alter statement"
        );
        assert_eq!(
            text(
                &ddl_phrase("CREATE TABLE x.y (a Int8)", "", "Create"),
                &failed("Code 57")
            ),
            "couldn't create x.y: Code 57"
        );
    }
}
