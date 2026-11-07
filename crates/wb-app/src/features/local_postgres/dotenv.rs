//! Write .env for a running instance (`local_pg.dotenv`): a small dialog choosing the file
//! (`.env.local`, the default, because it holds `POSTGRES_PASSWORD` in plaintext; or `.env`), then
//! `local postgres dotenv <name> --version <major> [--local] --json` as a job. The result shows in
//! the inspector with the password masked; `server_not_running` lands in the dialog.

use std::path::PathBuf;
use std::time::Duration;

use rune::{Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Dialog as KitDialog, SegmentedControl};
use wb_chctl::models::local_postgres::{PASSWORD_VAR, PostgresDotenv};
use wb_core::jobs::{InvocationSpec, StepSpec};
use wb_core::{JobId, JobSpec, TargetId};

use super::rows::name_major;
use super::{Op, Tracked, display_in};
use crate::feature::ViewCtx;
use crate::features::local_servers::rows as ch_rows;
use crate::state::AppState;
use crate::widgets::modal::Modal as _;
use crate::widgets::secret_reveal::MASK;

pub const KEY: &str = "local_postgres/dotenv";
/// The inspector selection id of the last result.
pub const DONE_ID: &str = "dotenv";
pub const FILES: [&str; 2] = [".env.local", ".env"];
pub const DOTENV_TIMEOUT_SECS: u64 = 30;

/// `local postgres dotenv <name> --version <major> [--local] --json`.
pub fn dotenv_args(name: &str, major: &str, local: bool) -> Vec<String> {
    let mut a: Vec<String> = ["local", "postgres", "dotenv", name, "--version", major]
        .map(String::from)
        .into();
    if local {
        a.push("--local".to_owned());
    }
    a.push("--json".to_owned());
    a
}

/// The dialog's state.
#[derive(Clone, Debug)]
pub struct Dialog {
    pub target: TargetId,
    /// `.env.local` (the default) rather than `.env`.
    pub local: bool,
    pub job: Option<JobId>,
    /// `server_not_running`'s message.
    pub error: Option<String>,
}

/// The last result, for the inspector.
#[derive(Clone, Debug)]
pub struct Done {
    pub project: PathBuf,
    pub command: String,
    pub result: PostgresDotenv,
}

pub fn open(s: &mut AppState, id: &TargetId) {
    s.local_postgres.dotenv = Some(Dialog {
        target: id.clone(),
        local: true,
        job: None,
        error: None,
    });
}

pub fn close(s: &mut AppState) {
    s.local_postgres.dotenv = None;
}

/// `(project, name, major, args)` of the open dialog.
fn plan(s: &AppState) -> Option<(PathBuf, String, Vec<String>)> {
    let d = s.local_postgres.dotenv.as_ref()?;
    let t = s.inventory.store.get(&d.target)?;
    let (name, major) = name_major(t)?;
    let project = ch_rows::project_of(t)?.to_owned();
    Some((
        project,
        format!("{name} (pg{major})"),
        dotenv_args(&name, &major, d.local),
    ))
}

pub fn submit(s: &mut AppState) {
    if s.local_postgres
        .dotenv
        .as_ref()
        .is_none_or(|d| d.job.is_some())
    {
        return;
    }
    let Some((project, shown, args)) = plan(s) else {
        return;
    };
    let target = s.local_postgres.dotenv.as_ref().map(|d| d.target.clone());
    let mut inv = InvocationSpec::mutating(args.clone()).cwd(Some(project.clone()));
    inv.timeout_secs = Some(DOTENV_TIMEOUT_SECS);
    let spec = JobSpec {
        title: format!("Write .env for {shown}"),
        target: target.as_ref().map(TargetId::key),
        steps: vec![StepSpec::Run {
            label: "Write .env".to_owned(),
            inv,
        }],
    };
    let id = super::run(
        s,
        spec,
        Tracked {
            op: Op::Dotenv,
            target,
            name: shown,
            cwd: project,
            args,
        },
    );
    if let Some(d) = s.local_postgres.dotenv.as_mut() {
        d.job = Some(id);
        d.error = None;
    }
}

/// The dialog, while open.
pub fn overlay(s: &AppState, vcx: &mut ViewCtx<'_>) {
    let Some(d) = &s.local_postgres.dotenv else {
        return;
    };
    let k = vcx.th.kit;
    let Some((project, shown, args)) = plan(s) else {
        return;
    };
    let file = SegmentedControl::new(&FILES, Some(usize::from(!d.local)))
        .label("File")
        .fit()
        .on_pick(|s: &mut AppState, i: usize, _: &mut Tx| {
            if let Some(d) = s.local_postgres.dotenv.as_mut() {
                d.local = i == 0;
            }
        })
        .build(k)
        .key(format!("{KEY}/file"));
    let mut body = col()
        .key(KEY)
        .w_full()
        .px(16.0)
        .pb(16.0)
        .gap(12.0)
        .child(
            text(
                "Writes POSTGRES_HOST, POSTGRES_PORT, POSTGRES_USER, POSTGRES_PASSWORD and \
                 POSTGRES_DATABASE. The password is in plaintext: keep the file out of version \
                 control (.env.local usually is).",
            )
            .font(k.ty.ui)
            .color(k.c.text_muted)
            .wrap(),
        )
        .child(file)
        .child(crate::shell::command_card(
            k,
            &display_in(&project, &args),
            format!("{KEY}/preview"),
        ));
    if let Some(e) = &d.error {
        body = body.child(
            text(e.clone())
                .key(format!("{KEY}/error"))
                .role("alert")
                .font(k.ty.ui)
                .color(k.c.danger.fg)
                .wrap(),
        );
    }
    let busy = d.job.is_some();
    body = body.child(
        row()
            .w_full()
            .gap(8.0)
            .child(rune::spacer())
            .child(
                Button::new("Cancel")
                    .variant(ButtonVariant::Outline)
                    .on_press(close)
                    .build(k)
                    .key(format!("{KEY}/cancel")),
            )
            .child(
                Button::new(if busy { "Writing…" } else { "Write" })
                    .variant(ButtonVariant::Submit)
                    .disabled(busy)
                    .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                        submit(s);
                        tx.wake_after(Duration::ZERO);
                    })
                    .build(k)
                    .key(format!("{KEY}/submit")),
            ),
    );
    KitDialog::new(KEY, format!("Write .env for {shown}"))
        .open(true)
        .fit()
        .width(520.0)
        .on_close(close)
        .child(body)
        .mount(k, vcx.layer);
}

/// The value the inspector shows for a var: the password masked.
pub fn shown_value(d: &PostgresDotenv, key: &str, value: &str) -> String {
    if key == PASSWORD_VAR && d.password.is_some() {
        MASK.to_owned()
    } else {
        value.to_owned()
    }
}
