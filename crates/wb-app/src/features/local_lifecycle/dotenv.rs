//! Write .env (running rows): the target file (`.env.local` via `--local`, the default, or
//! `.env`), an optional User (`--user`) and Database (`--database`), then `local clickhouse
//! dotenv <name> [--local] [--user U] [--database D] --json` in the project. There is no password
//! field: `--password` would put a secret in argv, and local servers have no default password.
//!
//! The dialog stays open while it runs. Success closes it, a toast names the file, and the
//! inspector lists the variables written; `server_not_running` offers "Start <name> first".

use std::path::PathBuf;
use std::time::Duration;

use rune::{El, TextEdit, Tx, col, row, text};
use rune_kit::{
    Button, ButtonVariant, Dialog as KitDialog, Select, SelectAppearance, Spinner, TextInput,
};
use wb_chctl::models::local_server_ops::ServerDotenv;
use wb_core::jobs::{InvocationSpec, StepSpec};
use wb_core::projects::abbreviate_home;
use wb_core::{JobId, JobSpec, TargetId};

use super::start_view::command_card;
use super::{Op, Tracked};
use crate::feature::{Inspector, ViewCtx};
use crate::state::AppState;
use crate::widgets::modal::Modal as _;

pub const KEY: &str = "local_lifecycle/dotenv";
pub const DOTENV_TIMEOUT_SECS: u64 = 30;
pub const LOCAL_FILE: &str = ".env.local";
pub const PLAIN_FILE: &str = ".env";
/// The inspector's selection id for the last result.
pub const DONE_ID: &str = "dotenv";

/// `local clickhouse dotenv <name> [--local] [--user U] [--database D] --json`. Never
/// `--password`.
pub fn dotenv_args(name: &str, local: bool, user: &str, database: &str) -> Vec<String> {
    let mut a: Vec<String> = ["local", "clickhouse", "dotenv", name]
        .map(String::from)
        .into();
    if local {
        a.push("--local".to_owned());
    }
    for (flag, v) in [("--user", user.trim()), ("--database", database.trim())] {
        if !v.is_empty() {
            a.extend([flag.to_owned(), v.to_owned()]);
        }
    }
    a.push("--json".to_owned());
    a
}

#[derive(Clone, Debug)]
pub struct Dialog {
    pub target: TargetId,
    pub project: PathBuf,
    pub name: String,
    /// `.env.local` (`--local`) or `.env`.
    pub local: bool,
    pub file_open: bool,
    pub user: TextEdit,
    pub database: TextEdit,
    pub job: Option<JobId>,
    /// chctl said the server isn't running: "Start <name> first".
    pub not_running: Option<String>,
}

/// The last write, for the inspector.
#[derive(Clone, Debug, PartialEq)]
pub struct Done {
    pub project: PathBuf,
    pub command: String,
    pub result: ServerDotenv,
}

impl Dialog {
    pub fn args(&self) -> Vec<String> {
        dotenv_args(&self.name, self.local, &self.user.text, &self.database.text)
    }
}

pub fn open(s: &mut AppState, id: &TargetId) {
    let TargetId::LocalClickHouse { project, name } = id else {
        return;
    };
    s.local_lifecycle.dotenv = Some(Dialog {
        target: id.clone(),
        project: project.clone(),
        name: name.clone(),
        local: true,
        file_open: false,
        user: TextEdit::new(""),
        database: TextEdit::new(""),
        job: None,
        not_running: None,
    });
}

pub fn close(s: &mut AppState) {
    s.local_lifecycle.dotenv = None;
}

pub fn submit(s: &mut AppState) {
    let Some(d) = s.local_lifecycle.dotenv.as_ref() else {
        return;
    };
    if d.job.is_some() {
        return;
    }
    let args = d.args();
    let file = if d.local { LOCAL_FILE } else { PLAIN_FILE };
    let mut inv = InvocationSpec::mutating(args.clone()).cwd(Some(d.project.clone()));
    inv.timeout_secs = Some(DOTENV_TIMEOUT_SECS);
    let spec = JobSpec {
        title: format!("Write {file} for {}", d.name),
        target: Some(d.target.key()),
        steps: vec![StepSpec::Run {
            label: format!("Write {file}"),
            inv,
        }],
    };
    let tracked = Tracked {
        op: Op::Dotenv,
        project: d.project.clone(),
        cwd: Some(d.project.clone()),
        name: Some(d.name.clone()),
        args,
        ..Tracked::default()
    };
    let id = super::run(s, spec, tracked);
    if let Some(d) = s.local_lifecycle.dotenv.as_mut() {
        d.job = Some(id);
        d.not_running = None;
    }
}

/// "Start <name> first": one-click Start, and the dialog closes (Write .env again once it runs).
fn start_first(s: &mut AppState) {
    let Some(id) = s.local_lifecycle.dotenv.take().map(|d| d.target) else {
        return;
    };
    super::start::one_click(s, &id);
}

fn edit_user(s: &mut AppState) -> &mut TextEdit {
    match s.local_lifecycle.dotenv.as_mut() {
        Some(d) => &mut d.user,
        None => &mut s.local_lifecycle.scratch,
    }
}

fn edit_database(s: &mut AppState) -> &mut TextEdit {
    match s.local_lifecycle.dotenv.as_mut() {
        Some(d) => &mut d.database,
        None => &mut s.local_lifecycle.scratch,
    }
}

fn labelled(vcx: &ViewCtx<'_>, part: &str, label: &str, control: El) -> El {
    let k = vcx.th.kit;
    col()
        .key(format!("{KEY}/{part}"))
        .role("group")
        .label(label.to_owned())
        .w_full()
        .gap(6.0)
        .child(
            text(label.to_owned())
                .font(k.ty.small_medium)
                .color(k.c.text_base)
                .a11y_hidden(),
        )
        .child(control)
}

pub fn overlay(s: &AppState, vcx: &mut ViewCtx<'_>) {
    let Some(d) = &s.local_lifecycle.dotenv else {
        return;
    };
    let k = vcx.th.kit;
    let mut pops = Vec::new();
    let files = [LOCAL_FILE, PLAIN_FILE];
    let current = if d.local { LOCAL_FILE } else { PLAIN_FILE };
    let file = Select::new(format!("{KEY}/file/select"), &files)
        .label("File")
        .appearance(SelectAppearance::Field)
        .current(Some(current))
        .open(d.file_open)
        .on_toggle(|s: &mut AppState| {
            if let Some(d) = s.local_lifecycle.dotenv.as_mut() {
                d.file_open = !d.file_open;
            }
        })
        .on_close(|s: &mut AppState| {
            if let Some(d) = s.local_lifecycle.dotenv.as_mut() {
                d.file_open = false;
            }
        })
        .on_choose(|s: &mut AppState, v: &str, _: &mut Tx| {
            if let Some(d) = s.local_lifecycle.dotenv.as_mut() {
                d.file_open = false;
                d.local = v == LOCAL_FILE;
            }
        })
        .build(k, &mut pops)
        .w_full();
    let input =
        |edit: &TextEdit, part: &str, label: &str, access: fn(&mut AppState) -> &mut TextEdit| {
            TextInput::new(edit)
                .label(label.to_owned())
                .placeholder("Not written".to_owned())
                .on_edit(access)
                .on_submit(|s: &mut AppState, tx: &mut Tx| {
                    submit(s);
                    tx.wake_after(Duration::ZERO);
                })
                .build(k)
                .w_full()
                .key(format!("{KEY}/{part}/input"))
        };
    let mut body = col()
        .key(KEY)
        .w_full()
        .px(16.0)
        .pb(16.0)
        .gap(12.0)
        .child(labelled(vcx, "file", "File", file))
        .child(
            row()
                .w_full()
                .gap(12.0)
                .child(
                    labelled(
                        vcx,
                        "user",
                        "User",
                        input(&d.user, "user", "User", edit_user),
                    )
                    .grow(1.0)
                    .w(0.0),
                )
                .child(
                    labelled(
                        vcx,
                        "database",
                        "Database",
                        input(&d.database, "database", "Database", edit_database),
                    )
                    .grow(1.0)
                    .w(0.0),
                ),
        )
        .child(
            text(
                "Writes CLICKHOUSE_HOST, CLICKHOUSE_PORT and CLICKHOUSE_HTTP_PORT, plus the user \
                 and database when given. Other lines in the file are kept.",
            )
            .key(format!("{KEY}/note"))
            .font(k.ty.small)
            .color(k.c.text_muted)
            .wrap(),
        )
        .child(command_card(
            vcx,
            format!("{KEY}/preview"),
            InvocationSpec::read(d.args()).display(),
        ));
    if let Some(m) = &d.not_running {
        body = body.child(
            row()
                .key(format!("{KEY}/not-running"))
                .role("alert")
                .label(m.clone())
                .w_full()
                .gap(8.0)
                .center_y()
                .padding(10.0)
                .radius(6.0)
                .fill(k.c.danger.bg)
                .border(1.0, k.c.danger.border)
                .child(
                    text(m.clone())
                        .font(k.ty.ui)
                        .color(k.c.danger.fg)
                        .wrap()
                        .grow(1.0)
                        .shrink()
                        .a11y_hidden(),
                )
                .child(
                    Button::new(format!("Start {} first", d.name))
                        .variant(ButtonVariant::Neutral)
                        .on_press(start_first)
                        .build(k)
                        .key(format!("{KEY}/start-first")),
                ),
        );
    }
    let busy = d.job.is_some();
    let mut buttons = row().w_full().gap(8.0).center_y();
    if busy {
        buttons = buttons.child(Spinner::new().size(14.0).build(k));
    }
    buttons = buttons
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
        );
    body = body.child(buttons);
    vcx.layer.extend(pops);
    KitDialog::new(KEY, format!("Write .env for {}", d.name))
        .description(format!("In {}", abbreviate_home(&d.project)))
        .open(true)
        .fit()
        .width(480.0)
        .click_outside(!busy)
        .on_close(close)
        .child(body)
        .mount(k, vcx.layer);
}

/// The inspector for the last write: the file, the server and every variable.
pub fn inspector(s: &AppState, vcx: &ViewCtx<'_>) -> Option<Inspector> {
    let done = s.local_lifecycle.dotenv_done.as_ref()?;
    let k = vcx.th.kit;
    let line = |key: &str, label: &str, value: String| {
        row()
            .key(format!("local_lifecycle/inspector/{key}"))
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                text(label.to_owned())
                    .font(k.ty.ui)
                    .color(k.c.text_muted)
                    .w(72.0),
            )
            .child(
                text(value)
                    .font(k.ty.ui)
                    .color(k.c.text_base)
                    .selectable(true)
                    .selection_color(k.selection())
                    .truncate()
                    .shrink(),
            )
    };
    let vars = col()
        .key("local_lifecycle/inspector/vars")
        .role("list")
        .label("Variables written")
        .w_full()
        .gap(2.0)
        .padding(10.0)
        .radius(6.0)
        .fill(k.c.bg_deep)
        .border(1.0, k.c.border_muted)
        .children(done.result.vars.iter().map(|v| {
            text(format!("{}={}", v.key, v.value))
                .key(format!("local_lifecycle/inspector/var/{}", v.key))
                .role("listitem")
                .font(k.ty.mono)
                .color(k.c.text_base)
                .selectable(true)
                .selection_color(k.selection())
                .truncate()
        }));
    let body = col()
        .key("local_lifecycle/inspector")
        .w_full()
        .gap(8.0)
        .child(line("project", "Project", abbreviate_home(&done.project)))
        .child(line("file", "File", done.result.file.clone()))
        .child(line("server", "Server", done.result.server.clone()))
        .child(vars);
    Some(Inspector {
        title: format!("Wrote {}", done.result.file),
        body,
        commands: vec![done.command.clone()],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dotenv_never_passes_a_password() {
        let a = dotenv_args("default", true, "", "");
        assert_eq!(
            a,
            [
                "local",
                "clickhouse",
                "dotenv",
                "default",
                "--local",
                "--json"
            ]
        );
        let b = dotenv_args("dev", false, " app ", "events");
        assert_eq!(
            b,
            [
                "local",
                "clickhouse",
                "dotenv",
                "dev",
                "--user",
                "app",
                "--database",
                "events",
                "--json"
            ]
        );
        for args in [a, b] {
            assert!(!args.iter().any(|x| x.starts_with("--password")));
        }
    }
}
