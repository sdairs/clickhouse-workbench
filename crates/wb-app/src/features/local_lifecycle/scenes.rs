//! Scenes over the `local-start-*`, `local-stop-all-partial`, `local-dotenv-*` and
//! `local-servers-mixed` scenarios, with `/fixture/acme` open and active (fake folders).
//! Everything is read and landed before the first frame, so `--tree` is the same on every run;
//! the walkthrough scenes pace mutating answers so a job shows running.
//!
//! - `local-start-dialog`: the Start dialog, blank, its version and config lists read.
//! - `local-start-ok`: the dialog with `stable` chosen (the start of the scripted walkthrough
//!   `tests/scripts/local-start-ok.json`, which types `dev` and presses Start).
//! - `local-start-port-in-use`: `dev` on HTTP port 8123 came back `port_in_use`.
//! - `local-start-running-job`: `dev` on `stable` mid-start (the row says Starting).
//! - `local-start-installs`: `dev` on 25.12 mid-install, the Jobs tab open on its two steps.
//! - `local-remove-confirm`: Remove on the stopped `test`.
//! - `local-dotenv-done`: `.env.local` written for `default`, its variables in the inspector.
//! - `local-dotenv-not-running`: Write .env for `dev`, which chctl says isn't running.
//! - `local-stop-all-partial`: Stop all in `/fixture/acme`, `dev` failed to stop.

use crate::features::local_servers::scenes::{PROJECT, server};
use crate::state::AppState;

use super::{dotenv, start, stop};

/// Seconds mutating answers are held in the walkthrough scenes.
pub const PACE: f64 = 1.5;

/// Selects a server row, as pressing it does.
fn select(s: &mut AppState, key: String) {
    s.shell.selection = crate::feature::Selection::Item {
        feature: crate::features::local_servers::FEATURE_ID,
        id: key,
    };
}

fn on(s: &mut AppState, scenario: &str) {
    crate::features::local_servers::scenes::on(s, scenario);
}

/// Steps this feature, the job runner, the Versions reads and the inventory at `now` until
/// nothing is left to land.
pub fn settle(s: &mut AppState, now: f64) {
    for _ in 0..6 {
        super::step(s, now);
        if let Some(mut d) = s.services.jobs_driver.take() {
            crate::features::jobs::step(s, now, d.as_mut());
            s.services.jobs_driver = Some(d);
        }
        super::step(s, now);
        crate::features::versions::step(s, now);
        crate::services::tick_now(s, now);
    }
}

fn open_start(s: &mut AppState, name: Option<&str>) {
    start::open(s, PROJECT.into(), name);
    settle(s, 0.0);
}

fn set_text(edit: &mut rune::TextEdit, t: &str) {
    *edit = rune::TextEdit::new(t);
}

fn fill(s: &mut AppState, name: &str, version: Option<&str>, http: &str) {
    if let Some(d) = s.local_lifecycle.start.as_mut() {
        set_text(&mut d.name, name);
        d.version = version.map(str::to_owned);
        set_text(&mut d.http, http);
    }
}

pub fn dialog(s: &mut AppState) {
    on(s, "local-start-ok");
    open_start(s, None);
}

/// The walkthrough's start: `stable` chosen, the name still blank.
pub fn ok(s: &mut AppState) {
    on(s, "local-start-ok");
    s.local_lifecycle.tap.set_pace(Some(PACE));
    open_start(s, None);
    if let Some(d) = s.local_lifecycle.start.as_mut() {
        d.version = Some("stable".to_owned());
    }
}

pub fn port_in_use(s: &mut AppState) {
    on(s, "local-start-port-in-use");
    open_start(s, None);
    fill(s, "dev", None, "8123");
    start::submit(s);
    settle(s, 0.0);
}

pub fn running_job(s: &mut AppState) {
    on(s, "local-start-ok");
    s.local_lifecycle.tap.set_pace(Some(600.0));
    open_start(s, None);
    fill(s, "dev", Some("stable"), "");
    start::submit(s);
    settle(s, 0.0);
}

pub fn installs(s: &mut AppState) {
    on(s, "local-start-installs");
    s.local_lifecycle.tap.set_pace(Some(600.0));
    open_start(s, None);
    fill(s, "dev", Some("25.12"), "");
    start::submit(s);
    settle(s, 0.0);
    start::close(s);
    crate::features::jobs::open_dock(s);
    if let Some(id) = s.local_lifecycle.tracked.keys().next().copied() {
        crate::features::jobs::select(s, id);
        s.shell.inspector.set_open(true);
    }
}

pub fn remove_confirm(s: &mut AppState) {
    on(s, "local-servers-mixed");
    select(s, server("test").key());
    if let Some(t) = s.inventory.store.get(&server("test")).cloned() {
        super::remove::remove(s, &t);
    }
}

fn dotenv_for(s: &mut AppState, scenario: &str, name: &str) {
    on(s, scenario);
    select(s, server(name).key());
    dotenv::open(s, &server(name));
    dotenv::submit(s);
    settle(s, 0.0);
}

pub fn dotenv_done(s: &mut AppState) {
    dotenv_for(s, "local-dotenv-ok", "default");
}

pub fn dotenv_not_running(s: &mut AppState) {
    dotenv_for(s, "local-dotenv-not-running", "dev");
}

pub fn stop_all_partial(s: &mut AppState) {
    on(s, "local-stop-all-partial");
    select(s, server("default").key());
    stop::stop_all(s, std::path::Path::new(PROJECT));
    crate::features::env_tags::confirm::resolve(s, true);
    settle(s, 0.0);
    crate::features::jobs::open_dock(s);
}
