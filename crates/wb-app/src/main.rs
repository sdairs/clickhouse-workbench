//! `chwb`, ClickHouse Workbench: a native ClickHouse IDE and agent companion (design/00-vision.md).

mod action;
mod actions;
mod feature;
mod features;
mod persist;
mod platform;
mod scenes;
mod services;
mod shell;
mod snap_all;
mod state;
mod theme;
mod view;
mod widgets;

use std::process::ExitCode;

use rune::{App, AppSpec};

fn main() -> ExitCode {
    // Before any thread: it may remove an environment variable (WB-050).
    platform::mac::launch();
    let extra = rune::extra_args();
    if extra.iter().any(|a| a == "--snap-all") {
        let Some((dir, only)) = snap_all::parse_snap_all(extra) else {
            eprintln!("chwb: --snap-all needs a directory: --snap-all DIR [--only PREFIX]");
            return ExitCode::from(2);
        };
        return snap_all::run_snap_all(&dir, only.as_deref());
    }
    if let Err(e) = services::preflight() {
        eprintln!("chwb: {}: {e}", wb_chctl::fake::ENV);
        return ExitCode::from(2);
    }
    platform::mac::prewarm();
    let spec = AppSpec {
        min_size: Some((900.0, 560.0)),
        scenes: scenes::SCENES,
        fonts: theme::FONTS,
        families: theme::FAMILIES,
        setup: Some(services::setup),
        poll: Some(shell::poll),
        on_key: Some(shell::on_key),
        ..AppSpec::new(
            "ClickHouse Workbench",
            platform::mac::window_size((1280.0, 800.0)),
            persist::initial,
            view::view,
        )
    };
    persist::install(services::install(scenes::app_icon::canvas(
        App::new(spec).on_ime(features::terminal::on_ime),
    )))
    .run();
    ExitCode::SUCCESS
}
