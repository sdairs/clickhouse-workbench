//! `chwb`, ClickHouse Workbench: a native ClickHouse IDE and agent companion (design/00-vision.md).

mod actions;
mod feature;
mod features;
mod scenes;
mod shell;
mod snap_all;
mod state;
mod theme;
mod view;

use std::process::ExitCode;

use rune::{App, AppSpec};

use crate::state::AppState;

fn main() -> ExitCode {
    let extra = rune::extra_args();
    if extra.iter().any(|a| a == "--snap-all") {
        let Some((dir, only)) = snap_all::parse_snap_all(extra) else {
            eprintln!("chwb: --snap-all needs a directory: --snap-all DIR [--only PREFIX]");
            return ExitCode::from(2);
        };
        return snap_all::run_snap_all(&dir, only.as_deref());
    }
    let spec = AppSpec {
        min_size: Some((900.0, 560.0)),
        scenes: scenes::SCENES,
        fonts: theme::FONTS,
        families: theme::FAMILIES,
        poll: Some(shell::poll),
        on_key: Some(shell::on_key),
        ..AppSpec::new(
            "ClickHouse Workbench",
            (1280.0, 800.0),
            AppState::default,
            view::view,
        )
    };
    App::new(spec).run();
    ExitCode::SUCCESS
}
