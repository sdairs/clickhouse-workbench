#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use wb_chctl::models::local_servers::ServerList;

use super::*;
use crate::persist::{self, FileKind, open_store_from};

fn fake() -> (Projects, Arc<FakeFs>) {
    let fs = FakeFs::new();
    (Projects::new(fs.clone()), fs)
}

fn at(secs: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(secs)
}

#[test]
fn project_id_is_stable_short_hex_and_differs_by_path() {
    let a = project_id(Path::new("/fixture/acme"));
    assert_eq!(a, project_id(Path::new("/fixture/acme")));
    assert_eq!(a.0.len(), 12);
    assert!(a.0.chars().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(a, project_id(Path::new("/fixture/billing")));
    assert_ne!(a, project_id(Path::new("/fixture/acme/")));
    // SHA-256("/fixture/acme"), first 12 hex characters.
    let digest = Sha256::digest(b"/fixture/acme");
    let want: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
    assert_eq!(a.0, want);
}

#[test]
fn a_symlinked_folder_opens_as_its_target_on_the_real_fs() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("acme");
    std::fs::create_dir(&real).unwrap();
    let link = dir.path().join("acme-link");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let mut p = Projects::default();
    let a = p.open(&real).unwrap().clone();
    let b = p.open(&link).unwrap().clone();
    assert_eq!(a.id, b.id);
    assert_eq!(p.open_projects().len(), 1);
    assert_eq!(a.path, std::fs::canonicalize(&real).unwrap());
    assert!(!a.initialized);
}

#[test]
fn not_a_folder_and_missing_paths_are_errors() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("notes.txt");
    std::fs::write(&file, "x").unwrap();
    let mut p = Projects::default();
    assert!(matches!(p.open(&file), Err(ProjectError::NotADirectory(_))));
    assert!(matches!(
        p.open(&dir.path().join("gone")),
        Err(ProjectError::NotFound(_))
    ));
    assert!(p.is_empty() && p.recents().is_empty());
    let msg = ProjectError::NotADirectory("/fixture/a.txt".into()).to_string();
    assert!(msg.contains("not a folder"), "{msg}");
}

#[test]
fn initialized_means_dot_clickhouse_exists() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(DOT_CLICKHOUSE)).unwrap();
    let mut p = Projects::default();
    assert!(p.open(dir.path()).unwrap().initialized);
}

#[test]
fn opening_twice_keeps_one_project_and_moves_it_to_the_top_of_recents() {
    let (mut p, _) = fake();
    p.open_at(Path::new("/fixture/acme"), at(1)).unwrap();
    p.open_at(Path::new("/fixture/billing"), at(2)).unwrap();
    assert_eq!(
        p.active().map(|x| x.display.as_str()),
        Some("/fixture/billing")
    );
    p.open_at(Path::new("/fixture/./acme"), at(3)).unwrap();
    assert_eq!(p.open_projects().len(), 2);
    assert_eq!(p.active_path(), Some(Path::new("/fixture/acme")));
    let recents: Vec<_> = p.recents().iter().map(|r| r.path.clone()).collect();
    assert_eq!(
        recents,
        [PathBuf::from("/fixture/acme"), "/fixture/billing".into()]
    );
    assert_eq!(p.recents()[0].last_opened, at(3));
    // The active project comes first in the sidebar's order.
    let order: Vec<_> = p.ordered().iter().map(|x| x.display.clone()).collect();
    assert_eq!(order, ["/fixture/acme", "/fixture/billing"]);
}

#[test]
fn recents_cap_at_ten_most_recent_first() {
    let (mut p, _) = fake();
    for i in 0..13 {
        p.open_at(Path::new(&format!("/fixture/p{i}")), at(i))
            .unwrap();
    }
    assert_eq!(p.recents().len(), MAX_RECENTS);
    assert_eq!(p.recents()[0].path, Path::new("/fixture/p12"));
    assert_eq!(p.recents()[9].path, Path::new("/fixture/p3"));
    let ids: BTreeSet<_> = p.recents().iter().map(RecentProject::id).collect();
    assert_eq!(ids.len(), MAX_RECENTS, "de-duplicated by id");
}

#[test]
fn closing_the_active_project_activates_the_next_or_none() {
    let (mut p, _) = fake();
    for name in ["a", "b", "c"] {
        p.open(Path::new(&format!("/fixture/{name}"))).unwrap();
    }
    let id = |p: &Projects, n: &str| {
        p.by_path(Path::new(&format!("/fixture/{n}")))
            .unwrap()
            .id
            .clone()
    };
    let b = id(&p, "b");
    assert!(p.activate(&b));
    p.close(&b);
    assert_eq!(p.active_path(), Some(Path::new("/fixture/c")));
    let c = id(&p, "c");
    p.close(&c);
    assert_eq!(p.active_path(), Some(Path::new("/fixture/a")));
    // Closing one that isn't active keeps the active one.
    p.open(Path::new("/fixture/d")).unwrap();
    let a = id(&p, "a");
    p.close(&a);
    assert_eq!(p.active_path(), Some(Path::new("/fixture/d")));
    let d = id(&p, "d");
    p.close(&d);
    assert!(p.active().is_none() && p.is_empty());
    // Recents keep everything that was opened.
    assert_eq!(p.recents().len(), 4);
    assert!(!p.activate(&d), "a closed project can't be activated");
}

#[test]
fn missing_recents_stay_until_removed() {
    let (mut p, fs) = fake();
    p.open(Path::new("/fixture/old")).unwrap();
    let id = p.active().unwrap().id.clone();
    p.close(&id);
    fs.mark_missing("/fixture/old");
    p.refresh_missing();
    let r = &p.recents()[0];
    assert!(r.missing);
    assert_eq!(p.closed_recents().count(), 1);
    assert!(p.remove_recent(&id));
    assert!(p.recents().is_empty());
    assert!(!p.remove_recent(&id));
}

#[test]
fn a_symlinked_spelling_from_chctl_rekeys_the_project() {
    let (mut p, fs) = fake();
    fs.link("/fixture/link", "/fixture/real");
    p.open(Path::new("/fixture/real")).unwrap();
    let (old, new) = p
        .adopt_scope_path(Path::new("/fixture/real"), Path::new("/fixture/link"))
        .unwrap();
    assert_eq!(old.path, Path::new("/fixture/real"));
    assert_eq!(new.id, project_id(Path::new("/fixture/link")));
    assert_eq!(p.active_path(), Some(Path::new("/fixture/link")));
    assert_eq!(p.recents()[0].path, Path::new("/fixture/link"));
    // A different directory never re-keys (a fixture's `project_scope` of another project).
    assert!(
        p.adopt_scope_path(Path::new("/fixture/link"), Path::new("/home/user/acme"))
            .is_none()
    );
}

fn global(name: &str) -> ServerList {
    let path = wb_chctl::fake::fixtures_dir().join("chctl").join(name);
    wb_chctl::decode(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn group_global_matches_open_projects_and_groups_the_rest_by_path() {
    let l = global("local-clickhouse-list-global.projects.json");
    let (mut p, _) = fake();
    p.open(Path::new("/fixture/billing")).unwrap();
    p.open(Path::new("/fixture/acme")).unwrap();
    let g = p.group_global(&l.servers);
    let open: Vec<(String, Vec<&str>)> = g
        .open
        .iter()
        .map(|(id, v)| {
            let path = p.get(id).unwrap().display.clone();
            (path, v.iter().map(|s| s.name.as_str()).collect())
        })
        .collect();
    assert_eq!(
        open,
        [
            ("/fixture/billing".to_owned(), vec!["billing"]),
            ("/fixture/acme".to_owned(), vec!["default"]),
        ]
    );
    assert_eq!(g.elsewhere.len(), 1);
    let (path, servers) = &g.elsewhere[0];
    assert_eq!(path, Path::new("/fixture/scratch"));
    let names: Vec<&str> = servers.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["agent-test", "default"]);
    assert!(g.unknown.is_empty());

    // WB-006's fixture: its one server goes to the open project it names, else elsewhere.
    let l = global("local-clickhouse-list-global.populated.json");
    let (mut p, _) = fake();
    p.open(Path::new("/home/user/acme")).unwrap();
    let g = p.group_global(&l.servers);
    assert_eq!(g.open.len(), 1);
    assert_eq!(g.open[0].0, project_id(Path::new("/home/user/acme")));
    assert!(g.elsewhere.is_empty());
    let g = Projects::new(FakeFs::new()).group_global(&l.servers);
    assert!(g.open.is_empty());
    assert_eq!(g.elsewhere[0].0, Path::new("/home/user/acme"));
}

#[test]
fn abbreviate_replaces_the_home_prefix_only() {
    let home = Path::new("/Users/someone");
    assert_eq!(
        abbreviate(Path::new("/Users/someone/acme"), Some(home)),
        "~/acme"
    );
    assert_eq!(abbreviate(home, Some(home)), "~");
    assert_eq!(
        abbreviate(Path::new("/Users/someoneelse/x"), Some(home)),
        "/Users/someoneelse/x"
    );
    assert_eq!(
        abbreviate(Path::new("/fixture/acme"), None),
        "/fixture/acme"
    );
    // A root "home" abbreviates nothing.
    assert_eq!(abbreviate(Path::new("/x"), Some(Path::new("/"))), "/x");
}

#[test]
fn open_projects_active_and_recents_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    // A temp `~/.clickhouse/workbench/`.
    let home = dir.path().join(".clickhouse").join("workbench");
    let folders = dir.path().join("src");
    let (acme, billing, gone) = (
        folders.join("acme"),
        folders.join("billing"),
        folders.join("gone"),
    );
    for d in [&acme, &billing, &gone] {
        std::fs::create_dir_all(d).unwrap();
    }
    let mut p = Projects::default();
    p.open_at(&gone, at(10)).unwrap();
    p.open_at(&acme, at(20)).unwrap();
    p.open_at(&billing, at(30)).unwrap();
    let gone_id = p
        .by_path(&std::fs::canonicalize(&gone).unwrap())
        .unwrap()
        .id
        .clone();
    p.close(&gone_id);
    let acme_id = p
        .by_path(&std::fs::canonicalize(&acme).unwrap())
        .unwrap()
        .id
        .clone();
    assert!(p.activate(&acme_id));

    let store = open_store_from(Some(home.as_os_str().to_owned()), None, true);
    let mut ws = persist::load::<WorkspaceFile>(&*store).value;
    p.save_to(&mut ws);
    persist::save(&*store, &ws, false);
    store.flush();
    drop(store);
    assert!(home.join(FileKind::Workspace.name()).exists());
    std::fs::remove_dir(&gone).unwrap();

    let store = open_store_from(Some(home.as_os_str().to_owned()), None, true);
    let ws = persist::load::<WorkspaceFile>(&*store).value;
    let mut q = Projects::default();
    q.restore(&ws);
    let open: Vec<_> = q.open_projects().iter().map(|x| x.path.clone()).collect();
    assert_eq!(
        open,
        [
            std::fs::canonicalize(&acme).unwrap(),
            std::fs::canonicalize(&billing).unwrap()
        ]
    );
    assert_eq!(q.active().map(|x| &x.id), Some(&acme_id));
    let recents: Vec<_> = q.recents().iter().map(|r| (r.id(), r.missing)).collect();
    let billing_id = project_id(&std::fs::canonicalize(&billing).unwrap());
    assert_eq!(
        recents,
        [(acme_id, false), (billing_id, false), (gone_id, true)]
    );
    assert!(q.recents()[0].last_opened > at(30), "activate touched it");
    assert_eq!(q.recents()[2].last_opened, at(10));
}

#[test]
fn create_managed_valid_and_invalid_names_on_real_and_fake_fs() {
    // RealFs: creates missing parent + folder and marks Managed.
    let dir = tempfile::tempdir().unwrap();
    let managed_root = dir.path().join("managed");
    let linked_dir = dir.path().join("existing-repo");
    std::fs::create_dir_all(&linked_dir).unwrap();

    let mut real = Projects::default();
    let managed = real
        .create_managed("acme-shop", &managed_root)
        .unwrap()
        .clone();
    assert_eq!(managed.name, "acme-shop");
    assert_eq!(managed.source, ProjectSource::Managed);
    assert_eq!(
        managed.path,
        std::fs::canonicalize(managed_root.join("acme-shop")).unwrap()
    );
    assert!(managed_root.join("acme-shop").is_dir());
    assert_eq!(real.active().map(|p| &p.id), Some(&managed.id));

    let linked = real.open(&linked_dir).unwrap().clone();
    assert_eq!(linked.name, "existing-repo");
    assert_eq!(linked.source, ProjectSource::Linked);

    // FakeFs: supports create_dir_all (including reviving a missing path and rejecting files).
    let (mut p, fs) = fake();
    fs.mark_missing("/managed/radar");
    let radar = p
        .create_managed("radar", Path::new("/managed"))
        .unwrap()
        .clone();
    assert_eq!(radar.name, "radar");
    assert_eq!(radar.source, ProjectSource::Managed);
    assert_eq!(radar.path, Path::new("/managed/radar"));

    let spaced = p
        .create_managed("my project", Path::new("/managed"))
        .unwrap()
        .clone();
    assert_eq!(spaced.name, "my project");
    assert_eq!(spaced.source, ProjectSource::Managed);

    fs.mark_file("/managed/not-a-dir");
    assert!(matches!(
        p.create_managed("not-a-dir", Path::new("/managed")),
        Err(ProjectError::NotADirectory(_))
    ));
    assert!(matches!(
        p.create_managed("ok", Path::new("relative/root")),
        Err(ProjectError::Relative(_))
    ));

    // Invalid names are rejected before touching the filesystem.
    for bad in [
        "",
        "   ",
        " acme",
        "acme ",
        ".",
        "..",
        "../escape",
        "a/b",
        "/abs",
        "a\\b",
        "foo..bar",
        "bad\0name",
    ] {
        let Err(err) = p.create_managed(bad, Path::new("/managed")) else {
            panic!("expected InvalidName for {bad:?}");
        };
        assert!(
            matches!(err, ProjectError::InvalidName(_)),
            "unexpected error for {bad:?}: {err:?}"
        );
        assert!(err.to_string().contains("invalid project name"));
    }
    assert_eq!(p.open_projects().len(), 2);
}

#[test]
fn attach_replace_and_detach_cloud_org_enforce_one_to_one_invariant() {
    let (mut p, _) = fake();
    let acme = p.open(Path::new("/fixture/acme")).unwrap().id.clone();
    let billing = p.open(Path::new("/fixture/billing")).unwrap().id.clone();
    let missing = ProjectId("deadbeef0000".to_owned());

    // Unknown project fails with ProjectNotFound.
    let err = p.attach_cloud_org(&missing, "org-1").unwrap_err();
    assert_eq!(err, OrgAttachError::ProjectNotFound(missing.clone()));
    assert!(err.to_string().contains("deadbeef0000"));
    assert_eq!(
        p.replace_cloud_org(&missing, "org-1").unwrap_err(),
        OrgAttachError::ProjectNotFound(missing.clone())
    );

    // Attach org-1 to acme.
    let gen_before = p.generation();
    p.attach_cloud_org(&acme, "org-1").unwrap();
    assert!(p.generation() > gen_before);
    assert_eq!(p.project_for_org("org-1").map(|x| &x.id), Some(&acme));
    assert_eq!(
        p.get(&acme).and_then(|x| x.cloud_org_id.as_deref()),
        Some("org-1")
    );

    // Re-attaching the same org to the same project is an idempotent no-op.
    let gen_same = p.generation();
    p.attach_cloud_org(&acme, "org-1").unwrap();
    assert_eq!(p.generation(), gen_same);

    // Same org cannot be attached to another project.
    let err = p.attach_cloud_org(&billing, "org-1").unwrap_err();
    assert_eq!(
        err,
        OrgAttachError::OrgAlreadyAssigned {
            org_id: "org-1".to_owned(),
            project_name: "acme".to_owned(),
        }
    );
    assert!(err.to_string().contains("org-1"));
    assert!(err.to_string().contains("acme"));

    // A project that already has an org cannot attach a second org via attach_cloud_org.
    let err = p.attach_cloud_org(&acme, "org-2").unwrap_err();
    assert_eq!(
        err,
        OrgAttachError::ProjectAlreadyHasOrg {
            project_name: "acme".to_owned(),
            existing_org_id: "org-1".to_owned(),
        }
    );
    assert!(err.to_string().contains("acme"));
    assert!(err.to_string().contains("org-1"));

    // replace_cloud_org swaps acme's org and frees org-1 for billing.
    p.replace_cloud_org(&acme, "org-2").unwrap();
    assert!(p.project_for_org("org-1").is_none());
    assert_eq!(p.project_for_org("org-2").map(|x| &x.id), Some(&acme));
    p.attach_cloud_org(&billing, "org-1").unwrap();

    // replace_cloud_org still refuses an org attached to a different project.
    assert_eq!(
        p.replace_cloud_org(&acme, "org-1").unwrap_err(),
        OrgAttachError::OrgAlreadyAssigned {
            org_id: "org-1".to_owned(),
            project_name: "billing".to_owned(),
        }
    );

    // detach_cloud_org clears and returns the previous org id.
    assert_eq!(p.detach_cloud_org(&acme).as_deref(), Some("org-2"));
    assert_eq!(p.detach_cloud_org(&acme), None);
    assert_eq!(p.detach_cloud_org(&missing), None);
    assert!(p.project_for_org("org-2").is_none());

    // Now billing can move to org-2.
    p.replace_cloud_org(&billing, "org-2").unwrap();
    assert_eq!(p.project_for_org("org-2").map(|x| &x.id), Some(&billing));
}

#[test]
fn unassigned_org_ids_filters_attached_orgs_in_order() {
    let (mut p, _) = fake();
    let acme = p.open(Path::new("/fixture/acme")).unwrap().id.clone();
    let billing = p.open(Path::new("/fixture/billing")).unwrap().id.clone();
    p.attach_cloud_org(&acme, "org-2").unwrap();
    p.attach_cloud_org(&billing, "org-4").unwrap();

    let all = ["org-1", "org-2", "org-3", "org-4", "org-5"];
    assert_eq!(p.unassigned_org_ids(all), vec!["org-1", "org-3", "org-5"]);

    p.detach_cloud_org(&acme);
    assert_eq!(
        p.unassigned_org_ids(all),
        vec!["org-1", "org-2", "org-3", "org-5"]
    );
}

#[test]
fn cloud_access_matrix_labels_and_sync_project_context() {
    assert_eq!(ProjectCloudAccess::LocalOnly.label(), "Local only");
    assert_eq!(
        ProjectCloudAccess::CloudReadOnly.label(),
        "Cloud · read-only"
    );
    assert_eq!(
        ProjectCloudAccess::CloudReadWrite.label(),
        "Cloud · read/write"
    );

    let (mut p, _) = fake();
    let acme = p.open(Path::new("/fixture/acme")).unwrap().id.clone();
    let billing = p.open(Path::new("/fixture/billing")).unwrap().id.clone();
    let missing = ProjectId("000000000000".to_owned());

    // Unknown project is always LocalOnly.
    assert_eq!(
        p.cloud_access(&missing, false),
        ProjectCloudAccess::LocalOnly
    );
    assert_eq!(
        p.cloud_access(&missing, true),
        ProjectCloudAccess::LocalOnly
    );

    // No org, no API key -> LocalOnly regardless of OAuth.
    assert_eq!(p.cloud_access(&acme, false), ProjectCloudAccess::LocalOnly);
    assert_eq!(p.cloud_access(&acme, true), ProjectCloudAccess::LocalOnly);

    // Org attached, no API key -> CloudReadOnly iff OAuth signed in.
    p.sync_project_context(&acme, Some("org-1".to_owned()), false);
    assert_eq!(p.cloud_access(&acme, false), ProjectCloudAccess::LocalOnly);
    assert_eq!(
        p.cloud_access(&acme, true),
        ProjectCloudAccess::CloudReadOnly
    );

    // API key present with org -> CloudReadWrite regardless of OAuth.
    p.sync_project_context(&acme, Some("org-1".to_owned()), true);
    assert_eq!(
        p.cloud_access(&acme, false),
        ProjectCloudAccess::CloudReadWrite
    );
    assert_eq!(
        p.cloud_access(&acme, true),
        ProjectCloudAccess::CloudReadWrite
    );

    // API key present even without org -> CloudReadWrite regardless of OAuth.
    p.sync_project_context(&acme, None, true);
    assert_eq!(p.get(&acme).and_then(|x| x.cloud_org_id.as_deref()), None);
    assert_eq!(
        p.cloud_access(&acme, false),
        ProjectCloudAccess::CloudReadWrite
    );
    assert_eq!(
        p.cloud_access(&acme, true),
        ProjectCloudAccess::CloudReadWrite
    );

    // sync_project_context respects 1:1 org invariant and trims whitespace-only org ids.
    p.attach_cloud_org(&acme, "org-1").unwrap();
    let gen_before = p.generation();
    p.sync_project_context(&billing, Some("org-1".to_owned()), true);
    assert!(p.generation() > gen_before);
    assert_eq!(
        p.get(&billing).and_then(|x| x.cloud_org_id.as_deref()),
        None,
        "must not steal org-1 from acme"
    );
    assert!(p.get(&billing).unwrap().has_api_key);

    p.sync_project_context(&acme, Some("   ".to_owned()), false);
    assert_eq!(p.get(&acme).and_then(|x| x.cloud_org_id.as_deref()), None);
    assert!(!p.get(&acme).unwrap().has_api_key);
}

#[test]
fn detects_context_json_credentials_json_and_dotenv_on_open() {
    let dir = tempfile::tempdir().unwrap();

    // 1. Valid context.json + credentials.json.
    let a = dir.path().join("alpha");
    std::fs::create_dir_all(a.join(DOT_CLICKHOUSE)).unwrap();
    std::fs::write(
        a.join(DOT_CLICKHOUSE).join("context.json"),
        r#"{"version":1,"org":{"id":"org-alpha","name":"Alpha"}}"#,
    )
    .unwrap();
    std::fs::write(
        a.join(DOT_CLICKHOUSE).join("credentials.json"),
        r#"{"api_key":"key-id-only","api_secret":"never-read-secret"}"#,
    )
    .unwrap();

    // 2. Duplicate context.json org on disk must not violate 1:1 invariant.
    let b = dir.path().join("beta");
    std::fs::create_dir_all(b.join(DOT_CLICKHOUSE)).unwrap();
    std::fs::write(
        b.join(DOT_CLICKHOUSE).join("context.json"),
        r#"{"org":{"id":"org-alpha"}}"#,
    )
    .unwrap();

    // 3. Empty api_key in credentials.json -> has_api_key = false.
    let c = dir.path().join("gamma");
    std::fs::create_dir_all(c.join(DOT_CLICKHOUSE)).unwrap();
    std::fs::write(
        c.join(DOT_CLICKHOUSE).join("credentials.json"),
        r#"{"api_key":"   ","api_secret":"sec"}"#,
    )
    .unwrap();

    // 4. .env with exported CLICKHOUSE_CLOUD_API_KEY -> has_api_key = true.
    let d = dir.path().join("delta");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(
        d.join(".env"),
        "# comment\nexport CLICKHOUSE_CLOUD_API_KEY=\"key-from-env\" # inline\n",
    )
    .unwrap();

    // 5. .env with CLICKHOUSE_API_KEY -> has_api_key = true.
    let e = dir.path().join("epsilon");
    std::fs::create_dir_all(&e).unwrap();
    std::fs::write(e.join(".env"), "CLICKHOUSE_API_KEY=legacy-key\n").unwrap();

    // 6. .env with only commented/empty keys or secret-only -> has_api_key = false.
    let f = dir.path().join("zeta");
    std::fs::create_dir_all(&f).unwrap();
    std::fs::write(
        f.join(".env"),
        concat!(
            "# CLICKHOUSE_CLOUD_API_KEY=commented\n",
            "CLICKHOUSE_CLOUD_API_KEY=\n",
            "CLICKHOUSE_API_KEY=\"\"\n",
            "CLICKHOUSE_API_KEY='' # empty\n",
            "CLICKHOUSE_CLOUD_API_SECRET=only-secret\n",
        ),
    )
    .unwrap();

    // 7. Malformed JSON in context.json and credentials.json -> graceful None / false.
    let g = dir.path().join("eta");
    std::fs::create_dir_all(g.join(DOT_CLICKHOUSE)).unwrap();
    std::fs::write(g.join(DOT_CLICKHOUSE).join("context.json"), "{bad json").unwrap();
    std::fs::write(g.join(DOT_CLICKHOUSE).join("credentials.json"), "{bad json").unwrap();

    let mut p = Projects::default();
    let pa = p.open(&a).unwrap().clone();
    assert!(pa.initialized);
    assert_eq!(pa.cloud_org_id.as_deref(), Some("org-alpha"));
    assert!(pa.has_api_key);
    assert_eq!(
        p.cloud_access(&pa.id, false),
        ProjectCloudAccess::CloudReadWrite
    );

    let pb = p.open(&b).unwrap().clone();
    assert_eq!(pb.cloud_org_id, None);
    assert!(!pb.has_api_key);

    let pc = p.open(&c).unwrap().clone();
    assert!(!pc.has_api_key);

    let pd = p.open(&d).unwrap().clone();
    assert!(pd.has_api_key);

    let pe = p.open(&e).unwrap().clone();
    assert!(pe.has_api_key);

    let pf = p.open(&f).unwrap().clone();
    assert!(!pf.has_api_key);

    let pg = p.open(&g).unwrap().clone();
    assert_eq!(pg.cloud_org_id, None);
    assert!(!pg.has_api_key);

    // FakeFs also supports context org and API key flags on open.
    let (mut fp, fs) = fake();
    fs.set_context_org("/fixture/cloud", Some("org-fake".to_owned()));
    fs.set_api_key("/fixture/cloud", true);
    let fc = fp.open(Path::new("/fixture/cloud")).unwrap().clone();
    assert_eq!(fc.cloud_org_id.as_deref(), Some("org-fake"));
    assert!(fc.has_api_key);
    assert_eq!(
        fp.cloud_access(&fc.id, false),
        ProjectCloudAccess::CloudReadWrite
    );
}

#[test]
fn legacy_workspace_json_loads_and_v2_metadata_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let legacy_dir = dir.path().join("legacy-proj");
    std::fs::create_dir_all(&legacy_dir).unwrap();
    let legacy_canon = std::fs::canonicalize(&legacy_dir).unwrap();

    // 1. Old v1 workspace.json without org_pins, managed_paths, or names loads cleanly.
    let raw_v1 = serde_json::json!({
        "version": 1,
        "shell": null,
        "open_projects": [legacy_canon],
        "last_target": null,
        "projects": {
            "active": legacy_canon,
            "recents": [
                { "path": legacy_canon, "last_opened": 100 }
            ]
        }
    });
    let ws_v1: WorkspaceFile = serde_json::from_value(raw_v1).unwrap();
    let mut restored_v1 = Projects::default();
    restored_v1.restore(&ws_v1);
    assert_eq!(restored_v1.open_projects().len(), 1);
    let lp = &restored_v1.open_projects()[0];
    assert_eq!(lp.name, "legacy-proj");
    assert_eq!(lp.source, ProjectSource::Linked);
    assert_eq!(lp.cloud_org_id, None);
    assert!(!lp.has_api_key);
    assert_eq!(restored_v1.active().map(|x| &x.id), Some(&lp.id));

    // 2. UX v2 metadata (org_pins, managed_paths, names) round-trips cleanly through JSON.
    let managed_root = dir.path().join("managed");
    let billing_dir = dir.path().join("billing");
    let sandbox_dir = dir.path().join("sandbox");
    std::fs::create_dir_all(&billing_dir).unwrap();
    std::fs::create_dir_all(&sandbox_dir).unwrap();

    let mut p = Projects::default();
    let shop_id = p.create_managed("shop", &managed_root).unwrap().id.clone();
    let billing_id = p.open(&billing_dir).unwrap().id.clone();
    let sandbox_id = p.open(&sandbox_dir).unwrap().id.clone();
    p.attach_cloud_org(&shop_id, "org-shop").unwrap();
    p.attach_cloud_org(&billing_id, "org-billing").unwrap();
    p.open.iter_mut().find(|x| x.id == sandbox_id).unwrap().name = "My Sandbox".to_owned();

    let mut ws = WorkspaceFile::default();
    p.save_to(&mut ws);
    let encoded = serde_json::to_string(&ws).unwrap();
    let decoded: WorkspaceFile = serde_json::from_str(&encoded).unwrap();

    let mut q = Projects::default();
    q.restore(&decoded);
    let shop = q.get(&shop_id).unwrap();
    assert_eq!(shop.source, ProjectSource::Managed);
    assert_eq!(shop.name, "shop");
    assert_eq!(shop.cloud_org_id.as_deref(), Some("org-shop"));

    let billing = q.get(&billing_id).unwrap();
    assert_eq!(billing.source, ProjectSource::Linked);
    assert_eq!(billing.name, "billing");
    assert_eq!(billing.cloud_org_id.as_deref(), Some("org-billing"));

    let sandbox = q.get(&sandbox_id).unwrap();
    assert_eq!(sandbox.source, ProjectSource::Linked);
    assert_eq!(sandbox.name, "My Sandbox");
    assert_eq!(sandbox.cloud_org_id, None);

    // 3. On restore, `.clickhouse/context.json` takes precedence over stale persisted org_pins.
    let billing_canon = billing.path.clone();
    std::fs::create_dir_all(billing_canon.join(DOT_CLICKHOUSE)).unwrap();
    std::fs::write(
        billing_canon.join(DOT_CLICKHOUSE).join("context.json"),
        r#"{"org":{"id":"org-from-disk"}}"#,
    )
    .unwrap();
    let mut r = Projects::default();
    r.restore(&decoded);
    assert_eq!(
        r.get(&billing_id).and_then(|x| x.cloud_org_id.as_deref()),
        Some("org-from-disk")
    );
}
