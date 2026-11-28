//! Project organization pinning (`clickhousectl cloud use`, clickhousectl 0.6.1).
//!
//! Wraps [`wb_chctl::models::cloud_use`] for `pin`, `show` and `clear` invocations, and reads
//! `.clickhouse/context.json` directly (walking up parent directories the Git way, stopping at
//! `$HOME`, matching `clickhousectl`'s project root discovery) without spawning a subprocess.

use std::path::{Path, PathBuf};

use serde::Deserialize;
use wb_chctl::Invocation;
use wb_chctl::models::cloud_use::{self, PinnedOrg};

const PROJECT_STATE_DIR: &str = ".clickhouse";
const CONTEXT_FILE: &str = "context.json";

#[derive(Deserialize)]
struct LocalContext {
    #[serde(default)]
    org: Option<PinnedOrg>,
}

/// `clickhousectl cloud use --org-id <org_id> --json` scoped to `project_dir`.
#[allow(dead_code, reason = "called by project organization pinning flows")]
pub fn pin_org_invocation(project_dir: &Path, org_id: &str) -> Invocation {
    cloud_use::pin_org_id(org_id, Some(project_dir.to_path_buf())).cwd(project_dir)
}

/// `clickhousectl cloud use --json` scoped to `project_dir`.
#[allow(dead_code, reason = "called by project organization pinning flows")]
pub fn show_pin_invocation(project_dir: &Path) -> Invocation {
    cloud_use::show(Some(project_dir.to_path_buf())).cwd(project_dir)
}

/// `clickhousectl cloud use --clear --json` scoped to `project_dir`.
#[allow(dead_code, reason = "called by project organization pinning flows")]
pub fn clear_pin_invocation(project_dir: &Path) -> Invocation {
    cloud_use::clear(Some(project_dir.to_path_buf())).cwd(project_dir)
}

/// Reads the pinned organization ID (`org.id`) from `.clickhouse/context.json` without spawning
/// a subprocess, walking up parent directories like `clickhousectl 0.6.1` (Git-like discovery).
///
/// The nearest `.clickhouse/` directory wins (so a nested project without `context.json` does
/// not inherit an outer project's pin). Ancestor walks stop at `$HOME` because `~/.clickhouse/`
/// is the global CLI directory, not a project, and ignore symlinked ancestor `.clickhouse`
/// markers.
#[allow(dead_code, reason = "called by project organization pinning flows")]
pub fn read_local_context_org_id(project_dir: &Path) -> Option<String> {
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    read_local_context_org_id_with_home(project_dir, home.as_deref())
}

fn read_local_context_org_id_with_home(project_dir: &Path, home: Option<&Path>) -> Option<String> {
    let start = canonical_or_owned(project_dir);
    let home = home.map(canonical_or_owned);
    let root = discover_project_root(&start, home.as_deref())?;
    let context_path = root.join(PROJECT_STATE_DIR).join(CONTEXT_FILE);
    let raw = std::fs::read_to_string(context_path).ok()?;
    let ctx: LocalContext = serde_json::from_str(&raw).ok()?;
    let id = ctx.org?.id;
    let trimmed = id.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn canonical_or_owned(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// Nearest directory containing a `.clickhouse/` marker directory, matching
/// `clickhousectl`'s `discover_project_root`.
fn discover_project_root(start: &Path, home: Option<&Path>) -> Option<PathBuf> {
    if start.join(PROJECT_STATE_DIR).is_dir() {
        return Some(start.to_path_buf());
    }
    if Some(start) == home {
        return None;
    }
    for ancestor in start.ancestors().skip(1) {
        if Some(ancestor) == home {
            break;
        }
        let marker = ancestor.join(PROJECT_STATE_DIR);
        if std::fs::symlink_metadata(&marker).is_ok_and(|m| m.is_dir()) {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use wb_chctl::PROJECT_DIR_ENV;

    fn write_context(project: &Path, body: &str) {
        let dir = project.join(PROJECT_STATE_DIR);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(CONTEXT_FILE), body).unwrap();
    }

    #[test]
    fn invocation_builders_wrap_cloud_use_with_project_dir_and_cwd() {
        let dir = Path::new("/fixture/acme");

        let pin = pin_org_invocation(dir, "org-123");
        assert_eq!(pin.args, ["cloud", "use", "--org-id", "org-123", "--json"]);
        assert!(pin.mutating);
        assert_eq!(pin.cwd.as_deref(), Some(dir));
        assert!(
            pin.env
                .iter()
                .any(|(k, v)| k == PROJECT_DIR_ENV && v == "/fixture/acme")
        );

        let show = show_pin_invocation(dir);
        assert_eq!(show.args, ["cloud", "use", "--json"]);
        assert!(!show.mutating);
        assert_eq!(show.cwd.as_deref(), Some(dir));
        assert!(
            show.env
                .iter()
                .any(|(k, v)| k == PROJECT_DIR_ENV && v == "/fixture/acme")
        );

        let clear = clear_pin_invocation(dir);
        assert_eq!(clear.args, ["cloud", "use", "--clear", "--json"]);
        assert!(clear.mutating);
        assert_eq!(clear.cwd.as_deref(), Some(dir));
        assert!(
            clear
                .env
                .iter()
                .any(|(k, v)| k == PROJECT_DIR_ENV && v == "/fixture/acme")
        );
    }

    #[test]
    fn reads_org_id_directly_and_walks_up_parent_directories() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("repo");
        let deep = root.join("services").join("analytics");
        std::fs::create_dir_all(&deep).unwrap();
        write_context(
            &root,
            r#"{"version":1,"api_url":"https://api.clickhouse.cloud/v1","org":{"id":"org-root","name":"Acme"}}"#,
        );

        assert_eq!(
            read_local_context_org_id(&root).as_deref(),
            Some("org-root")
        );
        assert_eq!(
            read_local_context_org_id(&deep).as_deref(),
            Some("org-root")
        );
    }

    #[test]
    fn nearest_clickhouse_dir_shadows_ancestor_pin() {
        let tmp = tempfile::tempdir().unwrap();
        let outer = tmp.path().join("outer");
        let inner = outer.join("inner");
        let sub = inner.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        write_context(&outer, r#"{"org":{"id":"org-outer"}}"#);
        // Inner project has `.clickhouse/` but no `context.json`: must not inherit outer.
        std::fs::create_dir_all(inner.join(PROJECT_STATE_DIR)).unwrap();

        assert_eq!(
            read_local_context_org_id_with_home(&sub, Some(tmp.path())),
            None
        );

        // Once inner has its own pin, inner wins.
        write_context(&inner, r#"{"org":{"id":"org-inner"}}"#);
        assert_eq!(
            read_local_context_org_id_with_home(&sub, Some(tmp.path())).as_deref(),
            Some("org-inner")
        );
    }

    #[test]
    fn stops_at_home_directory_and_handles_missing_or_invalid_context() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let work = home.join("projects").join("unpinned");
        std::fs::create_dir_all(&work).unwrap();
        // Global ~/.clickhouse/context.json must not be adopted by subdirectories.
        write_context(&home, r#"{"org":{"id":"org-global"}}"#);
        assert_eq!(
            read_local_context_org_id_with_home(&work, Some(&home)),
            None
        );

        // Unset / empty / malformed context returns None.
        let bad = tmp.path().join("bad");
        std::fs::create_dir_all(&bad).unwrap();
        write_context(&bad, r#"{"org":null}"#);
        assert_eq!(
            read_local_context_org_id_with_home(&bad, Some(tmp.path())),
            None
        );

        write_context(&bad, r#"{"org":{"id":"   "}}"#);
        assert_eq!(
            read_local_context_org_id_with_home(&bad, Some(tmp.path())),
            None
        );

        write_context(&bad, "{not valid json");
        assert_eq!(
            read_local_context_org_id_with_home(&bad, Some(tmp.path())),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn ignores_symlinked_ancestor_clickhouse_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("elsewhere").join(PROJECT_STATE_DIR);
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join(CONTEXT_FILE), r#"{"org":{"id":"org-sym"}}"#).unwrap();

        let app = tmp.path().join("app");
        let sub = app.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::os::unix::fs::symlink(&target, app.join(PROJECT_STATE_DIR)).unwrap();

        assert_eq!(
            read_local_context_org_id_with_home(&sub, Some(tmp.path())),
            None
        );
    }
}
