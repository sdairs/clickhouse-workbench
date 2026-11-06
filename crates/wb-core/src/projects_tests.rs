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
