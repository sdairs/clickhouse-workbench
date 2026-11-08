//! Empty states that teach: each button names the clickhousectl command it runs, in the shell's
//! one-line command card (with copy) under it (00-vision principle 2; FU-11). Every button goes
//! through a registered action id, so the palette, the sidebar and the Fleet start the same
//! flows.
//!
//! - Nothing at all (no project, Cloud signed out, no remotes): `fleet/empty`, three ways in.
//!   A failed Cloud check is not "nothing": the Local "No project open" card and the Cloud card
//!   titled with the failure show instead.
//! - A project with no servers, an org with no services, Cloud signed out, no remotes: inside
//!   the card (`fleet/card/<id>/empty`).
//! - Filters that match nothing: `fleet/empty/filtered`, with Clear filters.

use std::time::Duration;

use rune::{Align, El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant};
use wb_core::projects::ProjectId;

use crate::feature::{Selection, ViewCtx};
use crate::features::cloud_auth::WriteAbility;
use crate::features::cloud_services::sidebar::NEEDS_KEY;
use crate::state::AppState;

/// WB-013's Start (it opens the Start dialog when no stopped server is selected).
pub const START_ACTION: &str = "local.start";
/// WB-018's create wizard.
pub const CREATE_ACTION: &str = "cloud.create";
pub const SIGN_IN_ACTION: &str = "cloud.sign-in";
pub const API_KEY_ACTION: &str = "cloud.use-api-key";
/// WB-020's Postgres create dialog.
pub const CREATE_PG_ACTION: &str = "cloud.pg.create";
/// WB-016's status re-check (the failed check's Retry).
pub const CHECK_ACTION: &str = "cloud.auth-status";
/// WB-021's Register dialog.
pub const REGISTER_ACTION: &str = "remotes.add";
/// WB-011's folder dialog.
pub const OPEN_PROJECT_ACTION: &str = "projects.open";

/// An entry with a command card is this wide, so the card shows the whole subcommand
/// (`cloud auth login --interactive` included, FU-17). Entries wrap inside their card.
const COMMAND_W: f32 = 380.0;

/// The remotes note in place of a command (CHG-03 isn't built).
pub const REMOTES_NOTE: &str = "(stored by Workbench until clickhousectl supports remotes)";

/// What an entry's button does.
#[derive(Clone, Debug, PartialEq)]
pub enum Run {
    /// A registered action, by id.
    Action(&'static str),
    /// Start a server in this project (it becomes the active one).
    StartIn(ProjectId),
    /// The create wizard on this org.
    CreateIn(String),
    ClearFilters,
    /// Point Workbench at a clickhousectl binary: the no-chctl page's Locate… file dialog.
    Locate,
}

/// One way in: a button, and the command (or note) under it.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// The button's key suffix.
    pub slug: &'static str,
    pub label: &'static str,
    pub run: Run,
    /// A clickhousectl command, in mono.
    pub command: Option<String>,
    /// A plain note instead of a command.
    pub note: Option<&'static str>,
    /// Why the button is disabled.
    pub disabled: Option<&'static str>,
}

impl Entry {
    fn new(slug: &'static str, label: &'static str, run: Run) -> Entry {
        Entry {
            slug,
            label,
            run,
            command: None,
            note: None,
            disabled: None,
        }
    }

    fn command(mut self, c: &str) -> Entry {
        self.command = Some(c.to_owned());
        self
    }
}

/// Starts a server in `project`: activates it and runs `local.start` with no server selected,
/// so it opens WB-013's Start dialog there.
pub fn start_in(s: &mut AppState, project: &ProjectId, tx: &mut Tx) {
    if s.projects.active().map(|p| &p.id) != Some(project) {
        crate::features::projects::activate(s, project);
    }
    if matches!(&s.shell.selection, Selection::Item { feature, .. }
        if *feature == crate::features::local_servers::FEATURE_ID)
    {
        s.shell.selection = Selection::None;
    }
    run_action(s, START_ACTION, tx);
}

/// Opens the create wizard on `org` (`cloud.create`'s flow, with the org chosen).
pub fn create_in(s: &mut AppState, org: Option<String>, tx: &mut Tx) {
    let Some(a) = crate::action::find(CREATE_ACTION) else {
        return;
    };
    if (a.enabled)(s).is_err() {
        return;
    }
    crate::features::cloud_create::open(s, org);
    tx.wake_after(Duration::ZERO);
}

fn run_action(s: &mut AppState, id: &str, tx: &mut Tx) {
    if let Some(a) = crate::action::find(id)
        && (a.enabled)(s).is_ok()
    {
        (a.run)(s, tx);
        tx.wake_after(Duration::ZERO);
    }
}

pub fn run(s: &mut AppState, r: &Run, tx: &mut Tx) {
    match r {
        Run::Action(id) => run_action(s, id, tx),
        Run::StartIn(p) => start_in(s, p, tx),
        Run::CreateIn(org) => create_in(s, Some(org.clone()), tx),
        Run::ClearFilters => super::filters::clear(s),
        Run::Locate => {
            crate::features::nochctl::locate_pick(s, tx);
            tx.wake_after(Duration::ZERO);
        }
    }
}

pub fn start_entry(project: &ProjectId) -> Entry {
    let mut e = Entry::new("start", "Start one", Run::StartIn(project.clone()))
        .command("clickhousectl local clickhouse start");
    if crate::action::find(START_ACTION).is_none() {
        e.disabled = Some("Starting servers needs the local lifecycle actions");
    }
    e
}

pub fn create_entry(s: &AppState, org: &str) -> Entry {
    let mut e = Entry::new("create", "Create a service", Run::CreateIn(org.to_owned()))
        .command("clickhousectl cloud service create --name <name>");
    if s.cloud_auth.write_ability() == WriteAbility::NeedsApiKey {
        e.disabled = Some(NEEDS_KEY);
    }
    e
}

/// The sidebar's sign-in labels and headings (`cloud_auth/section`, FU-18), so both say the
/// same thing.
pub const SIGN_IN_LABEL: &str = "Sign in to Cloud";
pub const API_KEY_LABEL: &str = "Use API key…";
pub const SIGNED_OUT_TITLE: &str = "Not signed in to ClickHouse Cloud";
pub const REJECTED_TITLE: &str = "Cloud needs you to sign in again";

/// Retry a Cloud check that couldn't run (no sign-in: the problem is clickhousectl itself).
pub fn retry_check_entry() -> Entry {
    Entry::new("retry", "Retry", Run::Action(CHECK_ACTION))
}

/// Locate clickhousectl, as the no-chctl page does (its file dialog and check).
pub fn locate_entry() -> Entry {
    Entry::new("locate", "Locate…", Run::Locate)
}

pub fn sign_in_entries() -> Vec<Entry> {
    vec![
        Entry::new("sign-in", SIGN_IN_LABEL, Run::Action(SIGN_IN_ACTION))
            .command("clickhousectl cloud auth login"),
        Entry::new("api-key", API_KEY_LABEL, Run::Action(API_KEY_ACTION))
            .command("clickhousectl cloud auth login --interactive"),
    ]
}

/// Open a project folder (no command: the folder is the app's own state).
pub fn open_project_entry() -> Entry {
    Entry::new(
        "open-project",
        "Open a project folder…",
        Run::Action(OPEN_PROJECT_ACTION),
    )
}

pub fn register_entry() -> Entry {
    Entry {
        note: Some(REMOTES_NOTE),
        ..Entry::new(
            "register",
            "Register a server",
            Run::Action(REGISTER_ACTION),
        )
    }
}

/// The three ways in on a first run.
pub fn first_run_entries() -> Vec<Entry> {
    vec![
        open_project_entry(),
        Entry::new("sign-in", SIGN_IN_LABEL, Run::Action(SIGN_IN_ACTION))
            .command("clickhousectl cloud auth login"),
        Entry::new(
            "register",
            "Register a server",
            Run::Action(REGISTER_ACTION),
        ),
    ]
}

/// The shell's command card, but wrapping between words instead of cutting the end (FU-17: a
/// narrow card showed "…--intera…"); flags never break inside themselves.
fn command_block(k: &rune_kit::Kit, cmd: &str, copy_key: String) -> El {
    let copy = cmd.to_owned();
    row()
        .w_full()
        .gap(6.0)
        .center_y()
        .padding(8.0)
        .radius(6.0)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(
            text(crate::shell::no_break(&format!("$ {cmd}")))
                .label(cmd.to_owned())
                .font(k.ty.mono)
                .color(k.c.text_base)
                .selectable(true)
                .selection_color(k.selection())
                .wrap()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .child(
            IconButton::new(k.glyph.copy)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label("Copy command")
                .help("Copy command")
                .on_press_tx(move |_: &mut AppState, tx: &mut Tx| tx.copy(copy.clone()))
                .build(k)
                .key(copy_key),
        )
}

fn entry_view(key: &str, e: &Entry, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let r = e.run.clone();
    let mut b = Button::new(e.label)
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Small);
    b = match e.disabled {
        Some(why) => b.disabled(true).help(why),
        None => b.on_press_tx(move |s: &mut AppState, tx: &mut Tx| run(s, &r, tx)),
    };
    let ekey = format!("{key}/{}", e.slug);
    let mut c = col()
        .key(ekey.clone())
        .gap(6.0)
        .items_center()
        .max_w(260.0)
        .child(b.build(k).key("button"));
    if let Some(cmd) = &e.command {
        // The shell's one command card: one line, cut at the end, copy beside it. It gives way
        // to a narrower card rather than running past its edge (FU-17).
        c = c
            .w(COMMAND_W)
            .max_w(COMMAND_W)
            .shrink()
            .min_w(0.0)
            .child(command_block(k, cmd, format!("{ekey}/copy")).key("command"));
    } else if let Some(note) = e.note {
        c = c.child(
            text(note)
                .key("note")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .wrap()
                .align(Align::Center),
        );
    }
    c
}

/// An empty state: the title, then each entry's button over its command. `key` keys it.
pub fn state(vcx: &mut ViewCtx<'_>, key: &str, title: &str, entries: Vec<Entry>) -> El {
    let k = vcx.th.kit;
    let mut buttons = row()
        .w_full()
        .gaps(12.0, 20.0)
        .flex_wrap()
        .justify_center()
        .items_start();
    for e in &entries {
        buttons = buttons.child(entry_view(key, e, vcx));
    }
    let mut c = col()
        .key(key.to_owned())
        .w_full()
        .px(12.0)
        .py(14.0)
        .gap(12.0)
        .items_center()
        .child(
            text(title.to_owned())
                .font(k.ty.body_medium)
                .color(k.c.text_strong)
                .wrap()
                .align(Align::Center),
        );
    if !entries.is_empty() {
        c = c.child(buttons);
    }
    c
}

/// The first-run page: nothing set up anywhere.
pub fn first_run(vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let inner = state(
        vcx,
        "fleet/empty",
        "Workbench shows every ClickHouse you have.",
        first_run_entries(),
    );
    col()
        .w_full()
        .py(48.0)
        .gap(8.0)
        .items_center()
        .child(inner.max_w(720.0))
        .child(
            text("Local servers, ClickHouse Cloud services and self-hosted servers appear here.")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap()
                .align(Align::Center),
        )
}

/// Filters that leave nothing.
pub fn filtered_none(vcx: &mut ViewCtx<'_>) -> El {
    let e = Entry::new("clear", "Clear filters", Run::ClearFilters);
    col().w_full().py(32.0).items_center().child(state(
        vcx,
        "fleet/empty/filtered",
        "No targets match these filters",
        vec![e],
    ))
}
