#![allow(clippy::expect_used, clippy::unwrap_used)]
//! Unit tests of the Start form's argv, the job plan and one-click Start.
use super::*;

fn argv(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn a_blank_form_is_the_bare_start() {
    assert_eq!(
        start_args(&StartForm::default()),
        Ok(argv(&["local", "clickhouse", "start", "--json"]))
    );
}

#[test]
fn every_field_maps_to_its_flag() {
    let form = StartForm {
        name: " dev ".into(),
        version: Some("stable".into()),
        http_port: "8124".into(),
        tcp_port: "9001".into(),
        config: Some("low-memory.xml".into()),
        args: r#"--listen_host=0.0.0.0 --logger.level "trace level" 'a b'"#.into(),
    };
    assert_eq!(
        start_args(&form),
        Ok(argv(&[
            "local",
            "clickhouse",
            "start",
            "dev",
            "--version",
            "stable",
            "--http-port",
            "8124",
            "--tcp-port",
            "9001",
            "--config",
            "low-memory.xml",
            "--json",
            "--",
            "--listen_host=0.0.0.0",
            "--logger.level",
            "trace level",
            "a b",
        ]))
    );
}

#[test]
fn field_errors_for_bad_names_ports_and_args() {
    let errs = |f: StartForm| start_args(&f).unwrap_err();
    let one = |f: StartForm| {
        let e = errs(f);
        assert_eq!(e.len(), 1, "{e:?}");
        e[0].field
    };
    let name = |n: &str| StartForm {
        name: n.into(),
        ..StartForm::default()
    };
    assert_eq!(one(name("a/b")), FieldKey::Name);
    assert_eq!(one(name("a\\b")), FieldKey::Name);
    assert_eq!(one(name("..")), FieldKey::Name);
    let http = |p: &str| StartForm {
        http_port: p.into(),
        ..StartForm::default()
    };
    assert_eq!(one(http("0")), FieldKey::HttpPort);
    assert_eq!(one(http("70000")), FieldKey::HttpPort);
    assert_eq!(one(http("abc")), FieldKey::HttpPort);
    let tcp = StartForm {
        tcp_port: "0".into(),
        ..StartForm::default()
    };
    assert_eq!(one(tcp), FieldKey::TcpPort);
    for bad in ["-C /etc/x.xml", "--config x", "--config-file=x", "-Cx"] {
        let f = StartForm {
            args: bad.into(),
            ..StartForm::default()
        };
        assert_eq!(one(f), FieldKey::Args, "{bad}");
    }
    let open_quote = StartForm {
        args: "'oops".into(),
        ..StartForm::default()
    };
    assert_eq!(one(open_quote), FieldKey::Args);
    let all = StartForm {
        name: "a/b".into(),
        http_port: "0".into(),
        tcp_port: "70000".into(),
        config: None,
        version: None,
        args: "-C x".into(),
    };
    let fields: Vec<FieldKey> = errs(all).iter().map(|e| e.field).collect();
    assert_eq!(
        fields,
        [
            FieldKey::Name,
            FieldKey::HttpPort,
            FieldKey::TcpPort,
            FieldKey::Args
        ]
    );
}

#[test]
fn the_none_config_and_blank_version_add_nothing() {
    let f = StartForm {
        version: Some("  ".into()),
        config: Some(NO_CONFIG.into()),
        ..StartForm::default()
    };
    assert_eq!(
        start_args(&f),
        Ok(argv(&["local", "clickhouse", "start", "--json"]))
    );
}

fn installed(vs: &[&str]) -> InstalledVersions {
    let list: Vec<serde_json::Value> = vs
        .iter()
        .map(|v| serde_json::json!({"version": v, "default": false}))
        .collect();
    serde_json::from_value(serde_json::json!({ "versions": list })).unwrap()
}

fn steps(spec: &JobSpec) -> Vec<(String, Vec<String>, Option<u64>)> {
    spec.steps
        .iter()
        .map(|s| {
            (
                s.label().to_owned(),
                s.inv().args.clone(),
                s.inv().timeout_secs,
            )
        })
        .collect()
}

#[test]
fn a_version_not_installed_plans_an_install_step_first() {
    let list = installed(&["26.9.1.1312", "26.8.1.1760"]);
    let known = Known {
        installed: Some(&list),
        has_default: Some(true),
    };
    let form = StartForm {
        name: "dev".into(),
        version: Some("25.12".into()),
        ..StartForm::default()
    };
    let a = start_args(&form).unwrap();
    let spec = plan(&form, a.clone(), Path::new("/fixture/acme"), known);
    assert_eq!(
        steps(&spec),
        [
            (
                "Install 25.12".to_owned(),
                argv(&["local", "install", "25.12", "--json"]),
                Some(DOWNLOAD_TIMEOUT_SECS)
            ),
            ("Start".to_owned(), a, Some(START_TIMEOUT_SECS)),
        ]
    );
    assert_eq!(spec.title, "Start dev in /fixture/acme");
    assert!(spec.steps.iter().all(|s| s.inv().mutating
        && s.inv().cwd.as_deref() == Some(Path::new("/fixture/acme"))));
    assert_eq!(
        spec.target.as_deref(),
        Some(
            TargetId::LocalClickHouse {
                project: "/fixture/acme".into(),
                name: "dev".into()
            }
            .key()
            .as_str()
        )
    );
}

#[test]
fn installed_versions_and_channels_skip_the_install_step() {
    let list = installed(&["26.9.1.1312", "25.12.10.7"]);
    let known = Known {
        installed: Some(&list),
        has_default: Some(true),
    };
    let p = Path::new("/fixture/acme");
    let run = |v: Option<&str>, known: Known<'_>| {
        let form = StartForm {
            version: v.map(str::to_owned),
            ..StartForm::default()
        };
        let a = start_args(&form).unwrap();
        steps(&plan(&form, a, p, known))
    };
    for (v, timeout) in [
        (Some("25.12"), START_TIMEOUT_SECS),
        (Some("26.9.1.1312"), START_TIMEOUT_SECS),
        (Some("stable"), DOWNLOAD_TIMEOUT_SECS),
        (Some("latest"), DOWNLOAD_TIMEOUT_SECS),
        (None, START_TIMEOUT_SECS),
    ] {
        let st = run(v, known);
        assert_eq!(st.len(), 1, "{v:?}");
        assert_eq!(st[0].2, Some(timeout), "{v:?}");
    }
    // Nothing read yet: no install step, but the start may download.
    let st = run(Some("25.12"), Known::default());
    assert_eq!(st.len(), 1);
    assert_eq!(st[0].2, Some(DOWNLOAD_TIMEOUT_SECS));
    // No default set: a bare start installs latest first.
    let none = Known {
        installed: Some(&list),
        has_default: Some(false),
    };
    assert_eq!(run(None, none)[0].2, Some(DOWNLOAD_TIMEOUT_SECS));
    let blank = plan(
        &StartForm::default(),
        start_args(&StartForm::default()).unwrap(),
        p,
        known,
    );
    assert_eq!(blank.title, "Start a server in /fixture/acme");
    assert_eq!(blank.target, None);
}

#[test]
fn one_click_start_reuses_the_last_config() {
    assert_eq!(
        one_click_args("test", None),
        argv(&["local", "clickhouse", "start", "test", "--json"])
    );
    let last = LastStart {
        config: Some("low-memory.xml".into()),
        ..LastStart::default()
    };
    assert_eq!(
        one_click_args("test", Some(&last)),
        argv(&[
            "local",
            "clickhouse",
            "start",
            "test",
            "--config",
            "low-memory.xml",
            "--json"
        ])
    );
    let more = LastStart {
        version: Some("stable".into()),
        http_port: Some(8124),
        config: Some("q.yaml".into()),
        args: vec!["--logger.level".into(), "trace level".into()],
        ..LastStart::default()
    };
    assert_eq!(
        one_click_args("test", Some(&more)),
        argv(&[
            "local",
            "clickhouse",
            "start",
            "test",
            "--version",
            "stable",
            "--http-port",
            "8124",
            "--config",
            "q.yaml",
            "--json",
            "--",
            "--logger.level",
            "trace level"
        ])
    );
    // What a dialog start remembers is what the next one-click passes.
    let form = StartForm {
        name: "test".into(),
        config: Some("q.yaml".into()),
        ..StartForm::default()
    };
    assert_eq!(
        one_click_args("test", Some(&last_of(&form))),
        start_args(&form).unwrap()
    );
}

#[test]
fn shell_words() {
    assert_eq!(split_args("").unwrap(), Vec::<String>::new());
    assert_eq!(
        split_args(r#"a  "b c" 'd e' f\ g "h\"i""#).unwrap(),
        argv(&["a", "b c", "d e", "f g", "h\"i"])
    );
    assert!(split_args("\"x").is_err());
    assert!(split_args("x\\").is_err());
    assert_eq!(version_kind(Some("25.12")), VersionKind::Numbered);
    assert_eq!(version_kind(Some("26.9.1.1312")), VersionKind::Numbered);
    assert_eq!(version_kind(Some("lts")), VersionKind::Channel);
    assert_eq!(version_kind(Some("26")), VersionKind::Other);
    assert_eq!(version_kind(None), VersionKind::Default);
}
