//! The root view: the shell (WB-003) on the dark brand kit (WB-002), whatever the system
//! appearance (D-16), or the theme gallery when its scene is on.

use rune::{Cx, El};

use crate::state::AppState;

/// The window's root element.
pub fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    if crate::scenes::theme_gallery::shown() {
        return rune_kit::root(crate::scenes::theme_gallery::view(), Vec::new());
    }
    if crate::scenes::app_icon::shown() {
        return crate::scenes::app_icon::view();
    }
    if let Some(page) = crate::features::nochctl::page(s, cx) {
        return page;
    }
    crate::shell::view(s, cx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    #[test]
    fn the_shell_renders() {
        let env = Env {
            system_dark: true,
            scale: 2.0,
        };
        let mut rt = Runtime::new(AppState::default(), view, (1280.0, 800.0), env);
        rt.frame(0.0);
        for key in ["app", "shell/sidebar", "shell/main/empty", "shell/dock"] {
            assert!(rt.find(key).is_some(), "no {key}");
        }
    }
}
