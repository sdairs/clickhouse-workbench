//! `env_picker`: a `Select` of None, dev, test, staging, prod (and the target's custom label, when
//! it has one) for the inspector and WB-021's dialog. Custom labels are set from the menu.

use rune::{El, Tx};
use rune_kit::Select;
use wb_core::{EnvTag, TargetId};

use crate::feature::ViewCtx;
use crate::state::AppState;

const NONE: &str = "None";

/// The picker for `id`, keyed `env_tags/picker`.
pub fn env_picker(s: &AppState, vcx: &mut ViewCtx<'_>, id: &TargetId) -> El {
    let current = s.env_tags.tags.get(id);
    let mut options: Vec<String> = std::iter::once(NONE.to_owned())
        .chain(EnvTag::BUILT_IN.iter().map(|t| t.label().to_owned()))
        .collect();
    if let Some(EnvTag::Custom(l)) = current {
        options.push(l.clone());
    }
    let current_label = current.map_or(NONE, EnvTag::label).to_owned();
    let open = s.env_tags.picker.as_ref() == Some(id);
    let (toggle_id, choose_id) = (id.clone(), id.clone());
    Select::new("env_tags/picker", &options)
        .label("Environment")
        .current(Some(&current_label))
        .open(open)
        .width(160.0)
        .on_toggle(move |s: &mut AppState| {
            s.env_tags.picker = if s.env_tags.picker.as_ref() == Some(&toggle_id) {
                None
            } else {
                Some(toggle_id.clone())
            };
        })
        .on_close(|s: &mut AppState| s.env_tags.picker = None)
        .on_choose(move |s: &mut AppState, v: &str, _: &mut Tx| {
            s.env_tags.picker = None;
            super::set(s, &choose_id, choice(v));
        })
        .build(vcx.th.kit, vcx.layer)
}

/// The tag an option names.
fn choice(v: &str) -> Option<EnvTag> {
    if v == NONE {
        return None;
    }
    EnvTag::custom(v).ok()
}
