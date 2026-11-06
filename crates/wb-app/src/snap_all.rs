//! `--snap-all DIR [--only PREFIX]`: render every scene to `DIR/<scene>.png`.
//!
//! Rune has no multi-scene snapshot flag, so the app runs itself once per scene with Rune's own
//! `--snap`, sequentially. The app is dark-only (D-16), so every snapshot uses `--theme dark`.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use crate::scenes::Scene;

/// The headless window size every snapshot renders at.
const SIZE: &str = "1280x800";

/// One child run: the scene it renders, the theme, the PNG it writes and its full argv.
#[derive(Clone, Debug, PartialEq)]
pub struct SnapJob {
    pub scene: &'static str,
    pub theme: &'static str,
    pub out: PathBuf,
    pub args: Vec<String>,
}

/// The `--snap-all DIR` directory and the optional `--only PREFIX`, from the app's extra
/// arguments (`rune::extra_args()`). `None` when `--snap-all` is absent or has no value.
pub fn parse_snap_all(extra: &[String]) -> Option<(PathBuf, Option<String>)> {
    let value = |flag: &str| {
        let i = extra.iter().position(|a| a == flag)?;
        extra.get(i + 1).filter(|v| !v.starts_with("--")).cloned()
    };
    let dir = value("--snap-all")?;
    Some((PathBuf::from(dir), value("--only")))
}

/// One job per scene whose name starts with `only` (every scene when `None`), in list order.
pub fn snap_jobs(scenes: &[Scene], dir: &Path, only: Option<&str>) -> Vec<SnapJob> {
    let theme = "dark";
    scenes
        .iter()
        .filter(|(name, _)| only.is_none_or(|p| name.starts_with(p)))
        .map(|&(scene, _)| {
            let out = dir.join(format!("{scene}.png"));
            let args = vec![
                "--snap".to_owned(),
                out.display().to_string(),
                "--scene".to_owned(),
                scene.to_owned(),
                "--theme".to_owned(),
                theme.to_owned(),
                "--size".to_owned(),
                SIZE.to_owned(),
            ];
            SnapJob {
                scene,
                theme,
                out,
                args,
            }
        })
        .collect()
}

/// Runs every job against `current_exe()`, one after another, printing each PNG written. Exits 1
/// after running the rest when any child fails, listing the failures.
pub fn run_snap_all(dir: &Path, only: Option<&str>) -> ExitCode {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => {
            eprintln!("chwb: --snap-all can't find its own executable: {e}");
            return ExitCode::FAILURE;
        }
    };
    let jobs = snap_jobs(crate::scenes::SCENES, dir, only);
    if jobs.is_empty() {
        eprintln!(
            "chwb: --snap-all: no scene matches {:?}",
            only.unwrap_or("")
        );
        return ExitCode::FAILURE;
    }
    let caller_home = std::env::var_os("WB_HOME").is_some();
    let mut failed = Vec::new();
    for (i, job) in jobs.iter().enumerate() {
        if let Err(e) = run_one(&exe, job, i, caller_home) {
            eprintln!("chwb: scene {}: {e}", job.scene);
            failed.push(job.scene);
            continue;
        }
        println!("{}", job.out.display());
    }
    if failed.is_empty() {
        return ExitCode::SUCCESS;
    }
    eprintln!(
        "chwb: --snap-all: {} of {} scenes failed: {}",
        failed.len(),
        jobs.len(),
        failed.join(", ")
    );
    ExitCode::FAILURE
}

fn run_one(exe: &Path, job: &SnapJob, index: usize, caller_home: bool) -> Result<(), String> {
    if let Some(parent) = job.out.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("can't create {}: {e}", parent.display()))?;
    }
    let mut cmd = Command::new(exe);
    cmd.args(&job.args);
    // Each child gets a fresh persistence home (WB-007) unless the caller chose one.
    let home = (!caller_home)
        .then(|| std::env::temp_dir().join(format!("chwb-snap-{}-{index}", std::process::id())));
    if let Some(home) = &home {
        std::fs::create_dir_all(home)
            .map_err(|e| format!("can't create {}: {e}", home.display()))?;
        cmd.env("WB_HOME", home);
    }
    let status = cmd.status();
    if let Some(home) = &home {
        let _ = std::fs::remove_dir_all(home);
    }
    match status {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(format!("exited with {s}")),
        Err(e) => Err(format!("can't spawn: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static TWO: &[Scene] = &[("empty", |_| {}), ("query/populated", |_| {})];

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn two_scenes_yield_two_jobs_named_after_them() {
        let jobs = snap_jobs(TWO, Path::new("out"), None);
        let outs: Vec<_> = jobs.iter().map(|j| j.out.clone()).collect();
        assert_eq!(
            outs,
            [
                PathBuf::from("out/empty.png"),
                PathBuf::from("out/query/populated.png")
            ]
        );
        let first = &jobs[0];
        assert_eq!((first.scene, first.theme), ("empty", "dark"));
        assert_eq!(
            first.args,
            args(&[
                "--snap",
                "out/empty.png",
                "--scene",
                "empty",
                "--theme",
                "dark",
                "--size",
                "1280x800"
            ])
        );
    }

    #[test]
    fn only_filters_by_prefix() {
        let jobs = snap_jobs(TWO, Path::new("out"), Some("query"));
        assert_eq!(
            jobs.iter().map(|j| j.scene).collect::<Vec<_>>(),
            ["query/populated"]
        );
        assert!(snap_jobs(TWO, Path::new("out"), Some("nope")).is_empty());
    }

    #[test]
    fn parse_snap_all_reads_the_flag_and_only() {
        assert_eq!(parse_snap_all(&[]), None);
        assert_eq!(parse_snap_all(&args(&["--only", "x"])), None);
        assert_eq!(parse_snap_all(&args(&["--snap-all"])), None);
        assert_eq!(
            parse_snap_all(&args(&["--snap-all", "d"])),
            Some((PathBuf::from("d"), None))
        );
        assert_eq!(
            parse_snap_all(&args(&["--snap-all", "d", "--only", "query"])),
            Some((PathBuf::from("d"), Some("query".to_owned())))
        );
    }
}
