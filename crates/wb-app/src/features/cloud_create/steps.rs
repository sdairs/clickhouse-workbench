//! The wizard dialog: the step strip and each step's fields with their inline errors (Review and
//! the footer are in [`super::review`]).

use std::time::Duration;

use rune::{Cx, El, ScrollSpec, TextEdit, Tx, col, row, spacer, text};
use rune_kit::{
    Button, ButtonVariant, Combobox, ComboboxOption, ComboboxState, ControlSize, Dialog,
    SegmentedControl, Select, SelectAppearance, Switch, TextInput,
};

use super::args::{self, FieldError, FieldId, memory_hint};
use super::form::ack_blocks;
use super::form::{Mode, Step};
use super::regions::Provider;
use super::{ErrorKind, NEEDS_KEY, Wizard};
use crate::feature::ViewCtx;
use crate::features::cloud_auth::WriteAbility;
use crate::state::AppState;
use crate::widgets::modal::Modal as _;

/// The dialog (`cloud_create-dialog` in the tree); its body is `cloud_create/wizard`.
pub const KEY: &str = "cloud_create";
pub const WIDTH: f32 = 640.0;
/// The Region combobox's "use what I typed" option id prefix.
const CUSTOM: &str = "custom:";

fn wiz(s: &mut AppState) -> Option<&mut Wizard> {
    s.cloud_create.wizard.as_mut()
}

/// A text field of the wizard's form, or the scratch field when the wizard has gone.
pub(super) fn ed(
    s: &mut AppState,
    f: impl FnOnce(&mut Wizard) -> Option<&mut TextEdit>,
) -> &mut TextEdit {
    let st = &mut s.cloud_create;
    match st.wizard.as_mut().and_then(f) {
        Some(e) => e,
        None => &mut st.scratch,
    }
}

pub(super) fn edit_form(s: &mut AppState, f: impl FnOnce(&mut Wizard)) {
    if let Some(w) = wiz(s) {
        f(w);
    }
    s.cloud_create.changed();
}

/// Moves to `to`: back freely; forward only through steps without errors (the first step with
/// errors is where it stops, showing them).
pub fn goto(s: &mut AppState, to: Step) {
    edit_form(s, |w| {
        // Locked while the create is in flight (FU-18 9); past an unticked Anywhere, nothing
        // (FU-18 4).
        if w.creating.is_some() || ack_blocks(w, to) {
            return;
        }
        w.open_select = None;
        if to <= w.step {
            w.step = to;
            return;
        }
        let errs = args::errors(&w.form);
        for st in Step::ALL {
            if st < w.step || st >= to {
                continue;
            }
            if errs.iter().any(|e| e.field.step() == st) {
                w.shown.insert(st);
                w.step = st;
                return;
            }
        }
        w.step = to;
    });
}

pub(super) fn label(vcx: &ViewCtx<'_>, t: &str) -> El {
    let k = vcx.th.kit;
    text(t.to_owned())
        .font(k.ty.small_medium)
        .color(k.c.text_base)
}

pub(super) fn hint(vcx: &ViewCtx<'_>, t: &str) -> El {
    let k = vcx.th.kit;
    text(t.to_owned())
        .font(k.ty.small)
        .color(k.c.text_faint)
        .wrap()
}

/// The error a field shows (once its step's errors show).
pub(super) fn error_of(errs: &[FieldError], f: FieldId) -> Option<&str> {
    errs.iter()
        .find(|e| e.field == f)
        .map(|e| e.message.as_str())
}

pub(super) fn error_text(vcx: &ViewCtx<'_>, f: FieldId, msg: &str) -> El {
    let k = vcx.th.kit;
    text(msg.to_owned())
        .key(format!("cloud_create/{}/error", f.key()))
        .role("alert")
        .font(k.ty.small)
        .color(k.c.danger.fg)
        .wrap()
}

/// A labelled field: label, control, then its error or hint.
pub(super) fn field(
    vcx: &ViewCtx<'_>,
    title: &str,
    control: El,
    err: Option<(FieldId, &str)>,
    h: Option<&str>,
) -> El {
    let mut c = col()
        .w_full()
        .gap(6.0)
        .child(label(vcx, title))
        .child(control);
    if let Some((f, m)) = err {
        c = c.child(error_text(vcx, f, m));
    } else if let Some(h) = h {
        c = c.child(hint(vcx, h));
    }
    c
}

/// A text input bound to one of the form's fields.
pub(super) fn input(
    vcx: &ViewCtx<'_>,
    edit: &TextEdit,
    key: String,
    placeholder: &str,
    invalid: bool,
    access: impl for<'a> Fn(&'a mut Wizard) -> Option<&'a mut TextEdit> + Copy + 'static,
) -> El {
    TextInput::new(edit)
        .placeholder(placeholder)
        .label(placeholder)
        .invalid(invalid)
        .on_edit(move |s: &mut AppState| ed(s, access))
        .build(vcx.th.kit)
        .w_full()
        .key(key)
}

/// The dialog.
pub fn overlay(s: &AppState, w: &Wizard, _cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    let k = vcx.th.kit;
    let c = &k.c;
    // Pop-ups the fields open go above the dialog.
    let mut popups: Vec<El> = Vec::new();
    let errs: Vec<FieldError> = if w.shown.contains(&w.step) {
        args::step_errors(&w.form, w.step)
    } else {
        Vec::new()
    };
    let busy = w.creating.is_some();
    let mut body = col()
        .key("cloud_create/wizard")
        .w_full()
        .px(16.0)
        .pb(16.0)
        .gap(14.0);
    if let Some(b) = readonly_banner(s, vcx) {
        body = body.child(b);
    }
    if w.compact_form {
        body = body.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    text("Quick create with sensible defaults")
                        .font(k.ty.small)
                        .color(k.c.text_muted),
                )
                .child(spacer())
                .child(
                    Button::new("Step-by-step")
                        .variant(ButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .disabled(busy)
                        .on_press(|s: &mut AppState| {
                            edit_form(s, |w| {
                                w.compact_form = false;
                                w.open_select = None;
                            });
                        })
                        .build(k)
                        .key("cloud_create/mode-toggle"),
                ),
        );
        let all_errs: Vec<FieldError> = if w.shown.is_empty() {
            Vec::new()
        } else {
            args::errors(&w.form)
        };
        let quick = {
            let mut inner = ViewCtx {
                th: vcx.th,
                layer: &mut popups,
            };
            quick_form(s, w, &all_errs, &mut inner)
        };
        body = body.child(quick);
    } else {
        let titles: Vec<&str> = Step::ALL.iter().map(|st| st.title()).collect();
        let mut tabs = SegmentedControl::new(&titles, Some(w.step.index()));
        for (i, st) in Step::ALL.iter().enumerate() {
            if *st != w.step && (busy || ack_blocks(w, *st)) {
                tabs = tabs.segment_state(i, rune_kit::State::Disabled);
            }
        }
        body = body.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    tabs.label("Step")
                        .fit()
                        .on_pick(|s: &mut AppState, i: usize, tx: &mut Tx| {
                            if let Some(to) = Step::ALL.get(i) {
                                goto(s, *to);
                            }
                            tx.wake_after(Duration::ZERO);
                        })
                        .build(k)
                        .key("cloud_create/steps"),
                )
                .child(spacer())
                .child(
                    Button::new("Quick create")
                        .variant(ButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .disabled(busy)
                        .on_press(|s: &mut AppState| {
                            edit_form(s, |w| {
                                w.compact_form = true;
                                w.open_select = None;
                            });
                        })
                        .build(k)
                        .key("cloud_create/mode-toggle"),
                ),
        );
        let content = {
            let mut inner = ViewCtx {
                th: vcx.th,
                layer: &mut popups,
            };
            match w.step {
                Step::Basics => basics(s, w, &errs, &mut inner),
                Step::Size => size(s, w, &errs, &mut inner),
                Step::Idle => idle(w, &errs, &inner),
                Step::Network => super::rows::network(w, &errs, &inner),
                Step::Options => super::rows::options(w, &errs, &mut inner),
                Step::Review => super::review::review(s, w, &inner),
            }
        };
        body = body.child(
            col()
                .key(format!("cloud_create/step/{}", w.step.key()))
                .w_full()
                .min_h(260.0)
                .gap(14.0)
                .child(content),
        );
    }
    if let Some(e) = w.error.as_ref().filter(|e| e.kind == ErrorKind::Uncertain) {
        body = body.child(uncertain_card(vcx, "cloud_create/error", &e.message));
    } else if let Some(e) = w.error.as_ref().filter(|e| e.kind == ErrorKind::Found) {
        body = body.child(
            col()
                .key("cloud_create/error")
                .role("status")
                .label(e.message.clone())
                .w_full()
                .padding(10.0)
                .radius(6.0)
                .fill(c.layer_02)
                .border(1.0, c.border_muted)
                .child(
                    text(e.message.clone())
                        .font(k.ty.ui)
                        .color(c.text_base)
                        .wrap()
                        .a11y_hidden(),
                ),
        );
    } else if let Some(e) = &w.error {
        // The shared error envelope (FU-18 8): the API's reason, the raw text behind Details,
        // "Edit name" for a taken name, and the command to copy.
        let (message, details) = crate::widgets::error_envelope::split_api(&e.message);
        let mut actions = Vec::new();
        if w.name_conflict() {
            actions.push(
                Button::new("Edit name")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut AppState| goto(s, Step::Basics))
                    .build(k)
                    .key("cloud_create/error/edit-name"),
            );
        }
        if let Some(cmd) = super::review::preview(w) {
            actions.push(
                Button::new("Copy command")
                    .variant(ButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .on_press_tx(move |_: &mut AppState, tx: &mut Tx| tx.copy(cmd.clone()))
                    .build(k)
                    .key("cloud_create/error/copy"),
            );
        }
        body = body.child(crate::widgets::error_envelope::build(
            k,
            crate::widgets::error_envelope::Envelope {
                key: "cloud_create/error",
                title: "Couldn't create the service",
                message: &message,
                details: details.as_deref(),
                guidance: &[],
                open: w.details_open,
            },
            |s: &mut AppState| edit_form(s, |w| w.details_open = !w.details_open),
            actions,
        ));
    }
    body = body.child(super::review::footer(s, w, busy, vcx));
    if busy {
        // ✕ disabled too: nothing closes the wizard until the create answers (FU-18 9).
        crate::widgets::modal::mount_locked(
            KEY,
            "Create a Cloud service",
            WIDTH,
            vec![body],
            k,
            vcx.layer,
        );
    } else {
        Dialog::new(KEY, "Create a Cloud service")
            .open(true)
            .fit()
            .width(WIDTH)
            .click_outside(false)
            .on_close(super::close)
            .child(body)
            .mount(k, vcx.layer);
    }
    vcx.layer.extend(popups);
}

/// UX v2 streamlined one-form Quick create (`cloud_create/quick-form`): Name, Org, Provider,
/// Region, Size, and a collapsible "Advanced" section revealing Scaling mode / Profile, Idle
/// timeout, IP allowlist, Release channel, Tags, and MySQL endpoint (`07-ux-v2.md`).
fn quick_form(s: &AppState, w: &Wizard, errs: &[FieldError], vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let c = &k.c;
    let mut form_col = col()
        .key("cloud_create/quick-form")
        .w_full()
        .max_h(480.0)
        .gap(14.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(basics(s, w, errs, vcx))
        .child(quick_size(w, errs, vcx))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    Button::new(if w.advanced_open {
                        "▾ Advanced"
                    } else {
                        "▸ Advanced"
                    })
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut AppState| {
                        edit_form(s, |w| {
                            w.advanced_open = !w.advanced_open;
                            w.open_select = None;
                        });
                    })
                    .build(k)
                    .key("cloud_create/advanced-toggle"),
                )
                .child(
                    text("Scaling, idle timeout, IP allowlist, tags")
                        .font(k.ty.small)
                        .color(c.text_faint)
                        .truncate(),
                ),
        );
    if w.advanced_open {
        let adv = col()
            .key("cloud_create/advanced")
            .w_full()
            .padding(12.0)
            .gap(14.0)
            .radius(6.0)
            .fill(c.layer_01)
            .border(1.0, c.border_muted)
            .child(quick_scaling_advanced(s, w, vcx))
            .child(idle(w, errs, vcx))
            .child(super::rows::network(w, errs, vcx))
            .child(super::rows::options(w, errs, vcx));
        form_col = form_col.child(adv);
    }
    if let Some(cmd) = super::review::preview(w) {
        form_col = form_col.child(
            col()
                .key("cloud_create/preview")
                .role("group")
                .label(cmd.clone())
                .w_full()
                .gap(6.0)
                .child(label(vcx, "Command"))
                .child(super::review::wrapped_command(
                    k,
                    &cmd,
                    "cloud_create/preview/copy",
                )),
        );
    }
    form_col
}

/// Compact size row shown at the top of Quick create (no key overlap with Advanced).
fn quick_size(w: &Wizard, errs: &[FieldError], vcx: &ViewCtx<'_>) -> El {
    let f = &w.form;
    let num = |title: &str,
               fid: FieldId,
               edit: &TextEdit,
               access: fn(&mut Wizard) -> Option<&mut TextEdit>| {
        let e = error_of(errs, fid);
        let mem_hint = matches!(fid, FieldId::MinMem | FieldId::MaxMem | FieldId::HMem)
            .then(|| memory_hint(&edit.text))
            .flatten();
        field(
            vcx,
            title,
            input(
                vcx,
                edit,
                format!("cloud_create/{}", fid.key()),
                "Server default",
                e.is_some(),
                access,
            ),
            e.map(|m| (fid, m)),
            mem_hint,
        )
    };
    let row_el = match f.mode {
        Mode::Vertical => row()
            .w_full()
            .gap(12.0)
            .items_start()
            .child(col().w(0.0).grow(1.0).child(num(
                "Replicas",
                FieldId::Replicas,
                &f.replicas,
                |w| Some(&mut w.form.replicas),
            )))
            .child(col().w(0.0).grow(1.0).child(num(
                "Min memory (GiB)",
                FieldId::MinMem,
                &f.min_mem,
                |w| Some(&mut w.form.min_mem),
            )))
            .child(col().w(0.0).grow(1.0).child(num(
                "Max memory (GiB)",
                FieldId::MaxMem,
                &f.max_mem,
                |w| Some(&mut w.form.max_mem),
            ))),
        Mode::Horizontal => row()
            .w_full()
            .gap(12.0)
            .items_start()
            .child(col().w(0.0).grow(1.0).child(num(
                "Min replicas",
                FieldId::MinReplicas,
                &f.min_replicas,
                |w| Some(&mut w.form.min_replicas),
            )))
            .child(col().w(0.0).grow(1.0).child(num(
                "Max replicas",
                FieldId::MaxReplicas,
                &f.max_replicas,
                |w| Some(&mut w.form.max_replicas),
            )))
            .child(col().w(0.0).grow(1.0).child(num(
                "Memory / replica (GiB)",
                FieldId::HMem,
                &f.h_mem,
                |w| Some(&mut w.form.h_mem),
            ))),
    };
    col()
        .key("cloud_create/quick-size")
        .w_full()
        .gap(6.0)
        .child(row_el)
}

/// Autoscaling mode and optional instance profile inside Quick create's Advanced section.
fn quick_scaling_advanced(s: &AppState, w: &Wizard, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let f = &w.form;
    let mode = SegmentedControl::new(
        &["Vertical", "Horizontal"],
        Some(usize::from(f.mode == Mode::Horizontal)),
    )
    .label("Autoscaling")
    .fit()
    .on_pick(|s: &mut AppState, i: usize, _: &mut Tx| {
        edit_form(s, |w| {
            w.form.mode = if i == 1 {
                Mode::Horizontal
            } else {
                Mode::Vertical
            };
        });
    })
    .build(k)
    .key("cloud_create/mode");
    let mut c = col().w_full().gap(12.0).child(field(
        vcx,
        "Autoscaling",
        mode,
        None,
        Some(match f.mode {
            Mode::Vertical => "Vertical: a fixed number of replicas whose memory scales.",
            Mode::Horizontal => "Horizontal: a fixed memory per replica; the replica count scales.",
        }),
    ));
    if let Some(el) = profile_field(s, w, vcx) {
        c = c.child(el);
    }
    c
}

fn profile_field(s: &AppState, w: &Wizard, vcx: &mut ViewCtx<'_>) -> Option<El> {
    let k = vcx.th.kit;
    let f = &w.form;
    let list = super::profiles(s).filter(|p| !p.is_empty())?;
    let mut labels = vec!["No profile".to_owned()];
    let mut details: Vec<Option<String>> = vec![Some("The service's default".into())];
    for p in list {
        labels.push(p.profile.clone().unwrap_or_default());
        let mut d = Vec::new();
        if let Some(cpu) = p.cpu_cores {
            d.push(format!("{cpu} CPU"));
        }
        if let Some(m) = p.memory_gi {
            d.push(format!("{m} GiB"));
        }
        details.push((!d.is_empty()).then(|| d.join(" · ")));
    }
    let profile = Select::new("cloud_create/profile-select", &labels)
        .appearance(SelectAppearance::Field)
        .label("Instance profile")
        .width(360.0)
        // Anchored to the field's left edge, under it (FU-18 27).
        .placement(rune_kit::Placement::BottomStart)
        .details(&details)
        .current(Some(f.profile.as_deref().unwrap_or("No profile")))
        .open(w.open_select == Some("profile"))
        .on_toggle(|s: &mut AppState| select_toggle(s, "profile"))
        .on_close(|s: &mut AppState| edit_form(s, |w| w.open_select = None))
        .on_choose(|s: &mut AppState, v: &str, _: &mut Tx| {
            let v = (v != "No profile").then(|| v.to_owned());
            edit_form(s, |w| {
                w.form.profile = v;
                w.open_select = None;
            });
        })
        .build(k, vcx.layer);
    Some(field(
        vcx,
        "Instance profile",
        keyed("cloud_create/profile", profile),
        None,
        Some("Enterprise and BYOC organizations: from clickhousectl cloud service profile list."),
    ))
}

fn readonly_banner(s: &AppState, vcx: &ViewCtx<'_>) -> Option<El> {
    let k = vcx.th.kit;
    let c = &k.c;
    let why = match s.cloud_auth.write_ability() {
        WriteAbility::NeedsApiKey => "You're signed in with OAuth, which is read-only.",
        WriteAbility::SignedOut => "You're not signed in to ClickHouse Cloud.",
        WriteAbility::Yes | WriteAbility::Unknown => return None,
    };
    let use_key = crate::features::cloud_auth::USE_API_KEY.run;
    Some(
        row()
            .key("cloud_create/readonly-banner")
            .role("alert")
            .label(format!("{NEEDS_KEY}. {why}"))
            .w_full()
            .padding(10.0)
            .gap(10.0)
            .center_y()
            .radius(6.0)
            .fill(c.layer_02)
            .border(1.0, c.border_muted)
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .gap(2.0)
                    .a11y_hidden()
                    .child(text(NEEDS_KEY).font(k.ty.ui_medium).color(c.text_strong))
                    .child(text(why).font(k.ty.small).color(c.text_muted).wrap()),
            )
            .child(
                Button::new("Use API key…")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press_tx(move |s: &mut AppState, tx: &mut Tx| use_key(s, tx))
                    .build(k)
                    .key("cloud_create/readonly-banner/use-key"),
            ),
    )
}

/// Keys a built `Select` or `Combobox` from outside: their own key anchors the pop-up.
pub(super) fn keyed(key: &str, control: El) -> El {
    col().key(key.to_owned()).w_full().child(control)
}

pub(super) fn select_toggle(s: &mut AppState, which: &'static str) {
    edit_form(s, |w| {
        w.open_select = if w.open_select == Some(which) {
            None
        } else {
            Some(which)
        };
    });
}

fn basics(s: &AppState, w: &Wizard, errs: &[FieldError], vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let f = &w.form;
    let taken = w
        .name_conflict()
        .then(|| format!("A service named {} already exists", f.name().trim()));
    let name_err = error_of(errs, FieldId::Name).or(taken.as_deref());
    let name = input(
        vcx,
        &f.name,
        "cloud_create/name".into(),
        "analytics-staging",
        name_err.is_some(),
        |w| Some(&mut w.form.name),
    );
    // Organizations by name; a name two orgs share gets its id.
    let orgs = crate::features::cloud_services::orgs::sorted(&s.inventory);
    let labels: Vec<String> = orgs
        .iter()
        .map(|o| {
            let shared = orgs.iter().filter(|x| x.name == o.name).count() > 1;
            if o.name.is_empty() || shared {
                format!("{} ({})", o.name, o.id)
            } else {
                o.name.clone()
            }
        })
        .collect();
    let ids: Vec<String> = orgs.iter().map(|o| o.id.clone()).collect();
    let current = f
        .org
        .as_ref()
        .and_then(|id| ids.iter().position(|i| i == id))
        .and_then(|i| labels.get(i).cloned());
    let pick = (labels.clone(), ids);
    let org_err = error_of(errs, FieldId::Org);
    let org = Select::new("cloud_create/org-select", &labels)
        .appearance(SelectAppearance::Field)
        .label("Organization")
        .width(360.0)
        .placeholder(if labels.is_empty() {
            "No organizations"
        } else {
            "Choose an organization"
        })
        .current(current.as_deref())
        .invalid(org_err.is_some())
        .open(w.open_select == Some("org"))
        .on_toggle(|s: &mut AppState| select_toggle(s, "org"))
        .on_close(|s: &mut AppState| edit_form(s, |w| w.open_select = None))
        .on_choose(move |s: &mut AppState, label: &str, _: &mut Tx| {
            let id = pick
                .0
                .iter()
                .position(|l| l == label)
                .and_then(|i| pick.1.get(i).cloned());
            edit_form(s, |w| {
                w.form.org = id;
                w.form.profile = None;
                w.open_select = None;
            });
        })
        .build(k, vcx.layer);
    let providers: Vec<&str> = Provider::ALL.iter().map(|p| p.as_str()).collect();
    let provider = Select::new("cloud_create/provider-select", &providers)
        .appearance(SelectAppearance::Field)
        .label("Provider")
        .width(180.0)
        .current(Some(f.provider.as_str()))
        .open(w.open_select == Some("provider"))
        .on_toggle(|s: &mut AppState| select_toggle(s, "provider"))
        .on_close(|s: &mut AppState| edit_form(s, |w| w.open_select = None))
        .on_choose(|s: &mut AppState, v: &str, _: &mut Tx| {
            edit_form(s, |w| {
                if let Some(p) = Provider::parse(v) {
                    w.form.set_provider(p);
                }
                w.open_select = None;
            });
        })
        .build(k, vcx.layer);
    let region_err = error_of(errs, FieldId::Region);
    let region = region_combobox(w, vcx);
    col()
        .w_full()
        .gap(14.0)
        .child(field(
            vcx,
            "Name",
            name,
            name_err.map(|m| (FieldId::Name, m)),
            None,
        ))
        .child(field(
            vcx,
            "Organization",
            keyed("cloud_create/org", org),
            org_err.map(|m| (FieldId::Org, m)),
            None,
        ))
        .child(
            row()
                .w_full()
                .gap(12.0)
                .child(col().w(180.0).child(field(
                    vcx,
                    "Provider",
                    keyed("cloud_create/provider", provider),
                    None,
                    None,
                )))
                .child(col().grow(1.0).shrink().child(field(
                    vcx,
                    "Region",
                    region,
                    region_err.map(|m| (FieldId::Region, m)),
                    Some("Pick one, or type another: clickhousectl checks it."),
                ))),
        )
}

fn region_combobox(w: &Wizard, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let f = &w.form;
    let mut options: Vec<ComboboxOption> = f
        .provider
        .regions()
        .iter()
        .map(|r| ComboboxOption::new(*r, *r))
        .collect();
    let typed = w.region_combo.search().text.trim().to_owned();
    if !typed.is_empty() && !f.provider.regions().contains(&typed.as_str()) {
        options.push(ComboboxOption::new(
            format!("{CUSTOM}{typed}"),
            format!("Use “{typed}”"),
        ));
    }
    let current = (!f.region.is_empty()).then_some(f.region.as_str());
    let shown = if f.region.is_empty() {
        "Choose a region".to_owned()
    } else {
        f.region.clone()
    };
    let trigger = row()
        .w_full()
        .h(28.0)
        .px(10.0)
        .gap(6.0)
        .center_y()
        .radius(6.0)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(
            text(shown)
                .font(k.ty.ui)
                .color(k.c.text_base)
                .grow(1.0)
                .shrink()
                .truncate(),
        )
        .child(
            rune::icon(k.glyph.chevron_down, 16.0)
                .color(k.c.icon_muted)
                .a11y_hidden(),
        );
    let combo = Combobox::new(
        "cloud_create/region-combo",
        &w.region_combo,
        &options,
        |s: &mut AppState| match s.cloud_create.wizard.as_mut() {
            Some(w) => &mut w.region_combo,
            None => &mut s.cloud_create.scratch_combo,
        },
    )
    .label("Region")
    .current(current)
    .search_placeholder("Search or type a region")
    .empty_message("Type a region")
    .width(280.0)
    .trigger(trigger)
    .on_choose(|s: &mut AppState, id: &str, _: &mut Tx| {
        let region = id.strip_prefix(CUSTOM).unwrap_or(id).to_owned();
        edit_form(s, |w| {
            w.form.region = region;
            w.form.profile = None;
            w.region_combo = ComboboxState::default();
        });
    })
    .build(k, vcx.layer);
    keyed("cloud_create/region", combo)
}

fn size(s: &AppState, w: &Wizard, errs: &[FieldError], vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let f = &w.form;
    let mode = SegmentedControl::new(
        &["Vertical", "Horizontal"],
        Some(usize::from(f.mode == Mode::Horizontal)),
    )
    .label("Autoscaling")
    .fit()
    .on_pick(|s: &mut AppState, i: usize, _: &mut Tx| {
        edit_form(s, |w| {
            w.form.mode = if i == 1 {
                Mode::Horizontal
            } else {
                Mode::Vertical
            };
        });
    })
    .build(k)
    .key("cloud_create/mode");
    let mut c = col().w_full().gap(14.0).child(field(
        vcx,
        "Autoscaling",
        mode,
        None,
        Some(match f.mode {
            Mode::Vertical => "Vertical: a fixed number of replicas whose memory scales.",
            Mode::Horizontal => "Horizontal: a fixed memory per replica; the replica count scales.",
        }),
    ));
    let num = |vcx: &ViewCtx<'_>,
               title: &str,
               fid: FieldId,
               edit: &TextEdit,
               ph: &str,
               h: Option<&str>,
               access: fn(&mut Wizard) -> Option<&mut TextEdit>| {
        let e = error_of(errs, fid);
        let mem_hint = matches!(fid, FieldId::MinMem | FieldId::MaxMem | FieldId::HMem)
            .then(|| memory_hint(&edit.text))
            .flatten();
        field(
            vcx,
            title,
            input(
                vcx,
                edit,
                format!("cloud_create/{}", fid.key()),
                ph,
                e.is_some(),
                access,
            ),
            e.map(|m| (fid, m)),
            mem_hint.or(h),
        )
    };
    match f.mode {
        Mode::Vertical => {
            c = c
                .child(num(
                    vcx,
                    "Replicas",
                    FieldId::Replicas,
                    &f.replicas,
                    "Server default",
                    Some("1–50. The first service in a warehouse needs at least 2."),
                    |w| Some(&mut w.form.replicas),
                ))
                .child(
                    row()
                        .w_full()
                        .gap(12.0)
                        .items_start()
                        .child(col().w(0.0).grow(1.0).child(num(
                            vcx,
                            "Min memory per replica (GiB)",
                            FieldId::MinMem,
                            &f.min_mem,
                            "Server default",
                            Some("A multiple of 4, at least 8."),
                            |w| Some(&mut w.form.min_mem),
                        )))
                        .child(col().w(0.0).grow(1.0).child(num(
                            vcx,
                            "Max memory per replica (GiB)",
                            FieldId::MaxMem,
                            &f.max_mem,
                            "Server default",
                            Some("A multiple of 4, at most 356 GiB."),
                            |w| Some(&mut w.form.max_mem),
                        ))),
                );
        }
        Mode::Horizontal => {
            c = c
                .child(
                    row()
                        .w_full()
                        .gap(12.0)
                        .items_start()
                        .child(col().w(0.0).grow(1.0).child(num(
                            vcx,
                            "Min replicas",
                            FieldId::MinReplicas,
                            &f.min_replicas,
                            "Server default",
                            Some("1–50."),
                            |w| Some(&mut w.form.min_replicas),
                        )))
                        .child(col().w(0.0).grow(1.0).child(num(
                            vcx,
                            "Max replicas",
                            FieldId::MaxReplicas,
                            &f.max_replicas,
                            "Server default",
                            Some("1–50, at least the minimum."),
                            |w| Some(&mut w.form.max_replicas),
                        ))),
                )
                .child(num(
                    vcx,
                    "Memory per replica (GiB)",
                    FieldId::HMem,
                    &f.h_mem,
                    "Server default",
                    Some("A multiple of 4, at least 8: every replica gets this much."),
                    |w| Some(&mut w.form.h_mem),
                ));
        }
    }
    if let Some(el) = profile_field(s, w, vcx) {
        c = c.child(el);
    }
    c
}

fn idle(w: &Wizard, errs: &[FieldError], vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let f = &w.form;
    let sw = Switch::new(f.idle_scaling)
        .label("Scale to zero when idle")
        .description("An idle service stops billing compute and wakes on the next query.")
        .on_toggle(|s: &mut AppState| edit_form(s, |w| w.form.idle_scaling = !w.form.idle_scaling))
        .build(k)
        .key("cloud_create/idle");
    let mut c = col().w_full().gap(14.0).child(sw);
    if f.idle_scaling {
        let e = error_of(errs, FieldId::IdleTimeout);
        c = c.child(col().w(260.0).child(field(
            vcx,
            "Idle after (minutes)",
            input(
                vcx,
                &f.idle_timeout,
                "cloud_create/idle-timeout".into(),
                "Server default",
                e.is_some(),
                |w| Some(&mut w.form.idle_timeout),
            ),
            e.map(|m| (FieldId::IdleTimeout, m)),
            Some("At least 5. Blank: the server default."),
        )));
    } else {
        c = c.child(hint(
            vcx,
            "The service keeps running (and billing) when nobody queries it.",
        ));
    }
    c
}

/// A create that may have been accepted: not a failure, so not the red banner. WB-019's
/// unknown-outcome card (faint ?, "Unknown — check the list", the reason). Cloud ClickHouse and
/// Cloud Postgres create both use it.
pub fn uncertain_card(vcx: &ViewCtx<'_>, key: &str, message: &str) -> El {
    let k = vcx.th.kit;
    let state = wb_core::JobState::Unknown {
        reason: message.to_owned(),
    };
    col()
        .key(key.to_owned())
        .role("status")
        .label(format!("Unknown: {message}"))
        .w_full()
        .padding(10.0)
        .gap(6.0)
        .radius(6.0)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(
            rune::row()
                .gap(6.0)
                .center_y()
                .child(crate::features::jobs::status_icon(vcx.th, &state))
                .child(
                    text("Unknown — check the list")
                        .font(k.ty.ui_medium)
                        .color(k.c.text_strong)
                        .a11y_hidden(),
                ),
        )
        .child(
            text(message.to_owned())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .wrap()
                .a11y_hidden(),
        )
}
