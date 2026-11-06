//! The app's whole state.
//!
//! Registration point (design/06-swarm-playbook.md): each feature appends one field line to
//! `AppState`, sorted, holding its own state struct (`pub <feature>: <feature>::State,`), and
//! makes that struct `Default` (or adds its line to a hand-written `Default` here).

#[derive(Default)]
pub struct AppState {}
