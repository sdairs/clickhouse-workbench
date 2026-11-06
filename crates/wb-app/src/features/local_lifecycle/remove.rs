//! Remove a stopped server and its data: WB-022's confirm dialog ("Remove <name>?", what is
//! deleted, the exact command, a destructive "Remove" button, and the typed-name field when
//! `confirmation_for(Remove)` is `TypedName`: staging and prod), then `local clickhouse remove
//! <name> --json` as a job. A running server can't be removed (the action says "Stop it first",
//! and chctl's `server_running` says it again). Never retried.

use std::path::Path;

use wb_core::jobs::{InvocationSpec, StepSpec};
use wb_core::projects::abbreviate_home;
use wb_core::{ActionKind, Confirmation, JobSpec, Target, TargetId};

use super::{Op, Tracked, display_in};
use crate::features::env_tags::confirm::{self, ConfirmRequest};
use crate::state::AppState;

pub const REMOVE_TIMEOUT_SECS: u64 = 60;

/// `local clickhouse remove <name> --json`.
pub fn remove_args(name: &str) -> Vec<String> {
    ["local", "clickhouse", "remove", name, "--json"]
        .map(String::from)
        .into()
}

/// What the dialog says is lost.
pub fn lost(project: &Path) -> String {
    format!(
        "Deletes this server's data directory in {}/.clickhouse. This cannot be undone.",
        abbreviate_home(project)
    )
}

/// Asks, then removes `t`.
pub fn remove(s: &mut AppState, t: &Target) {
    let TargetId::LocalClickHouse { project, name } = &t.id else {
        return;
    };
    let level = s
        .env_tags
        .policy()
        .confirmation_for(ActionKind::Remove, t)
        .max(Confirmation::Simple);
    let args = remove_args(name);
    let (id, project, name, display) = (
        t.id.clone(),
        project.clone(),
        name.clone(),
        t.display_name.clone(),
    );
    confirm::request(
        s,
        ConfirmRequest {
            title: format!("Remove {display}?"),
            body: vec![lost(&project)],
            commands: vec![display_in(&project, &args)],
            confirm_label: "Remove".to_owned(),
            ..ConfirmRequest::new(level, display.clone(), move |s, ok| {
                if !ok {
                    return;
                }
                let mut inv = InvocationSpec::mutating(args.clone()).cwd(Some(project.clone()));
                inv.timeout_secs = Some(REMOVE_TIMEOUT_SECS);
                let spec = JobSpec {
                    title: format!("Remove {display}"),
                    target: Some(id.key()),
                    steps: vec![StepSpec::Run {
                        label: "Remove".to_owned(),
                        inv,
                    }],
                };
                super::run(
                    s,
                    spec,
                    Tracked {
                        op: Op::Remove,
                        cwd: Some(project.clone()),
                        project,
                        name: Some(name),
                        args,
                        ..Tracked::default()
                    },
                );
            })
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remove_names_the_server_and_what_is_lost() {
        assert_eq!(
            remove_args("test"),
            ["local", "clickhouse", "remove", "test", "--json"]
        );
        assert!(lost(Path::new("/fixture/acme")).contains("/fixture/acme/.clickhouse"));
    }
}
