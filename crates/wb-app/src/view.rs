//! The root view. WB-003 replaces the placeholder with the shell. The kit is the dark brand
//! theme (WB-002), whatever the system appearance (D-16).

use rune::{Cx, El, col, text};

use crate::state::AppState;

/// The window's root element: one centred placeholder on the brand kit.
pub fn view(_s: &AppState, _cx: &mut Cx<AppState>) -> El {
    if crate::scenes::theme_gallery::shown() {
        return rune_kit::root(crate::scenes::theme_gallery::view(), Vec::new());
    }
    let k = crate::theme::kit();
    let title = text("ClickHouse Workbench")
        .key("placeholder")
        .font(k.ty.ui_medium)
        .color(k.c.text_base);
    let body = col()
        .key("app")
        .w_full()
        .h_full()
        .center()
        .fill(k.c.page)
        .child(title);
    rune_kit::root(body, Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    #[test]
    fn the_placeholder_renders() {
        let env = Env {
            system_dark: true,
            scale: 2.0,
        };
        let mut rt = Runtime::new(AppState::default(), view, (1280.0, 800.0), env);
        rt.frame(0.0);
        assert!(rt.find("app/placeholder").is_some());
    }
}
