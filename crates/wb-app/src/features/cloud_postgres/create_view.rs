//! The create dialog: one `Dialog` with the fields of WB-020's table, the exact command Create
//! runs, and the envelope message when the create failed. Read-only credentials disable Create
//! with WB-016's tooltip.

use std::time::Duration;

use rune::{Cx, El, TextEdit, Tx, col, row, spacer, text};
use rune_kit::{
    Button, ButtonVariant, Checkbox, ControlSize, Dialog as KitDialog, IconButton,
    IconButtonVariant, RadioItem, Select, SelectAppearance, Spinner, TextInput,
};

use super::can_write;
use super::create::{
    Access, Dialog, Field, FieldError, HA_TYPES, PORT_HINT, Provider, RuleRow, TagRow, VERSIONS,
    close, create_args, refresh_list, start_create,
};
use crate::feature::ViewCtx;
use crate::features::cloud_create::ErrorKind;
use crate::shell;
use crate::state::AppState;
use crate::widgets::modal::Modal as _;

/// The dialog's body key; rune-kit keys the panel `cloud_postgres/create-dialog`.
pub const KEY: &str = "cloud_postgres/create";
const DEFAULT: &str = "Server default";

fn dlg(s: &mut AppState) -> Option<&mut Dialog> {
    s.cloud_postgres.create.as_mut()
}

fn edit(s: &mut AppState, f: impl FnOnce(&mut Dialog)) {
    if let Some(d) = dlg(s) {
        f(d);
    }
    s.cloud_postgres.changed();
}

fn ed(s: &mut AppState, f: impl FnOnce(&mut Dialog) -> Option<&mut TextEdit>) -> &mut TextEdit {
    let st = &mut s.cloud_postgres;
    match st.create.as_mut().and_then(f) {
        Some(e) => e,
        None => &mut st.scratch,
    }
}

fn input(
    vcx: &ViewCtx<'_>,
    e: &TextEdit,
    key: String,
    placeholder: &str,
    invalid: bool,
    access: impl for<'a> Fn(&'a mut Dialog) -> Option<&'a mut TextEdit> + Copy + 'static,
) -> El {
    TextInput::new(e)
        .placeholder(placeholder)
        .label(placeholder)
        .invalid(invalid)
        .on_edit(move |s: &mut AppState| ed(s, access))
        .build(vcx.th.kit)
        .w_full()
        .key(key)
}

fn label(vcx: &ViewCtx<'_>, t: &str) -> El {
    let k = vcx.th.kit;
    text(t.to_owned())
        .font(k.ty.small_medium)
        .color(k.c.text_base)
}

fn hint(vcx: &ViewCtx<'_>, t: &str) -> El {
    let k = vcx.th.kit;
    text(t.to_owned())
        .font(k.ty.small)
        .color(k.c.text_faint)
        .wrap()
}

fn error_of(errs: &[FieldError], f: Field) -> Option<&str> {
    errs.iter()
        .find(|e| e.field == f)
        .map(|e| e.message.as_str())
}

fn error_text(vcx: &ViewCtx<'_>, f: Field, msg: &str) -> El {
    let k = vcx.th.kit;
    text(msg.to_owned())
        .key(format!("{KEY}/{}/error", f.key()))
        .role("alert")
        .font(k.ty.small)
        .color(k.c.danger.fg)
        .wrap()
}

fn field(vcx: &ViewCtx<'_>, title: &str, control: El, err: Option<(Field, &str)>, h: &str) -> El {
    let mut c = col()
        .w_full()
        .gap(6.0)
        .child(label(vcx, title))
        .child(control);
    match err {
        Some((f, m)) => c = c.child(error_text(vcx, f, m)),
        None if !h.is_empty() => c = c.child(hint(vcx, h)),
        None => {}
    }
    c
}

fn toggle(s: &mut AppState, which: &'static str) {
    edit(s, |d| {
        d.open_select = if d.open_select == Some(which) {
            None
        } else {
            Some(which)
        };
    });
}

fn select(
    vcx: &mut ViewCtx<'_>,
    d: &Dialog,
    which: &'static str,
    title: &str,
    options: &[&str],
    current: &str,
    choose: fn(&mut Dialog, &str),
) -> El {
    let k = vcx.th.kit;
    let sel = Select::new(format!("{KEY}/{which}-select"), options)
        .appearance(SelectAppearance::Field)
        .label(title.to_owned())
        // A quarter of the 600 pt dialog's row: (600 − 2 × 16 − 3 × 12) / 4.
        .width(133.0)
        .current(Some(current))
        .open(d.open_select == Some(which))
        .on_toggle(move |s: &mut AppState| toggle(s, which))
        .on_close(|s: &mut AppState| edit(s, |d| d.open_select = None))
        .on_choose(move |s: &mut AppState, v: &str, _: &mut Tx| {
            edit(s, |d| {
                choose(d, v);
                d.open_select = None;
            });
        })
        .build(k, vcx.layer);
    col().key(format!("{KEY}/{which}")).child(sel)
}

pub fn overlay(s: &AppState, d: &Dialog, cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    let k = vcx.th.kit;
    let c = &k.c;
    let mut popups: Vec<El> = Vec::new();
    let errs: Vec<FieldError> = if d.shown {
        create_args(&d.form).err().unwrap_or_default()
    } else {
        Vec::new()
    };
    let f = &d.form;
    let busy = d.creating.is_some();
    let mut body = col().key(KEY).w_full().px(16.0).pb(16.0).gap(14.0);
    let readonly = can_write(s).err();
    if let Some(why) = readonly {
        body = body.child(
            row()
                .key(format!("{KEY}/readonly"))
                .role("alert")
                .label(format!(
                    "{why}. Creating a Postgres service needs an API key."
                ))
                .w_full()
                .padding(10.0)
                .radius(6.0)
                .fill(c.layer_02)
                .border(1.0, c.border_muted)
                .child(
                    text("Creating a Postgres service needs an API key (OAuth is read-only).")
                        .font(k.ty.ui)
                        .color(c.text_base)
                        .wrap()
                        .a11y_hidden(),
                ),
        );
    }
    let org = f
        .org
        .as_ref()
        .and_then(|id| s.inventory.orgs.iter().find(|o| &o.id == id))
        .map_or_else(|| "No organization".to_owned(), |o| o.name.clone());
    body = body.child(hint(
        vcx,
        &format!("Organization: {org} · Postgres is in Beta"),
    ));
    let content = {
        let mut inner = ViewCtx {
            th: vcx.th,
            layer: &mut popups,
        };
        fields(d, &errs, &mut inner)
    };
    body = body.child(content);
    // The command once it can be built; until then, what's missing (no `$`: it isn't one).
    let card = match create_args(f) {
        Ok(a) => {
            let cmd = format!("clickhousectl {}", a.join(" "));
            (
                cmd.clone(),
                shell::command_card(k, &cmd, format!("{KEY}/preview/copy")),
            )
        }
        Err(errs) => {
            let why = missing(&errs);
            (
                why.clone(),
                text(why)
                    .key(format!("{KEY}/preview/missing"))
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .wrap()
                    .w_full(),
            )
        }
    };
    body = body.child(
        col()
            .key(format!("{KEY}/preview"))
            .role("group")
            .label(card.0)
            .w_full()
            .gap(6.0)
            .child(label(vcx, "Command"))
            .child(card.1),
    );
    if let Some(e) = d.error.as_ref().filter(|e| e.kind == ErrorKind::Uncertain) {
        body = body.child(crate::features::cloud_create::steps::uncertain_card(
            vcx,
            &format!("{KEY}/error"),
            &e.message,
        ));
    } else if let Some(e) = d.error.as_ref().filter(|e| e.kind == ErrorKind::Found) {
        body = body.child(
            col()
                .key(format!("{KEY}/error"))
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
    } else if let Some(e) = &d.error {
        // The shared error envelope (FU-12 6): the API's reason, its raw text behind Details.
        let (message, details) = crate::widgets::error_envelope::split_api(&e.message);
        let key = format!("{KEY}/error");
        body = body.child(crate::widgets::error_envelope::build(
            k,
            crate::widgets::error_envelope::Envelope {
                key: &key,
                title: "Couldn't create the service",
                message: &message,
                details: details.as_deref(),
                guidance: &[],
                open: d.details_open,
            },
            |s: &mut AppState| {
                if let Some(d) = s.cloud_postgres.create.as_mut() {
                    d.details_open = !d.details_open;
                    s.cloud_postgres.changed();
                }
            },
            Vec::new(),
        ));
    }
    // The fields scroll and the footer stays pinned, so Create is in the window however long the
    // form grows (FU-18 3).
    let body = crate::widgets::modal::scroll_body(cx, format!("{KEY}/scroll"), body);
    KitDialog::new(KEY, "Create a Cloud Postgres service")
        .open(true)
        .fit()
        .width(600.0)
        .click_outside(false)
        .on_close(close)
        .child(body)
        .child(
            footer(d, busy, readonly, vcx)
                .key(format!("{KEY}/footer"))
                .px(16.0)
                .pb(16.0),
        )
        .mount(k, vcx.layer);
    vcx.layer.extend(popups);
}

/// What the command waits for: the acknowledgement alone, or the fields marked above.
fn missing(errs: &[FieldError]) -> String {
    if !errs.is_empty() && errs.iter().all(|e| e.field == Field::Ack) {
        "Tick the acknowledgement above to see the command.".to_owned()
    } else {
        "Fill in the fields marked above to see the command.".to_owned()
    }
}

/// Create waits for the allow-all acknowledgement, as WB-018's wizard does.
pub fn needs_ack(f: &super::create::PgCreateForm) -> bool {
    f.access == Access::AllowAll && !f.ack
}

fn footer(d: &Dialog, busy: bool, readonly: Option<&'static str>, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let mut r = row().w_full().gap(8.0).center_y();
    if busy {
        r = r
            .child(Spinner::new().size(14.0).build(k))
            .child(text("Creating…").font(k.ty.ui).color(k.c.text_muted));
    }
    r = r.child(spacer()).child(
        Button::new("Cancel")
            .variant(ButtonVariant::Outline)
            .disabled(busy)
            .on_press(close)
            .build(k)
            .key(format!("{KEY}/cancel")),
    );
    let found = d.error.as_ref().is_some_and(|e| e.kind == ErrorKind::Found);
    if d.uncertain {
        return r.child(
            Button::new(if d.refresh.is_some() {
                "Refreshing…"
            } else {
                "Refresh list"
            })
            .variant(ButtonVariant::Submit)
            .disabled(d.refresh.is_some())
            .on_press_tx(refresh_list)
            .build(k)
            .key(format!("{KEY}/refresh")),
        );
    }
    if found {
        return r;
    }
    let ack = needs_ack(&d.form);
    let mut create = Button::new("Create")
        .variant(ButtonVariant::Submit)
        .disabled(busy || readonly.is_some() || ack);
    if let Some(why) = readonly {
        create = create.help(why);
    } else if ack {
        create = create.help("Tick the acknowledgement first");
    }
    r.child(
        create
            .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                if start_create(s) {
                    tx.wake_after(Duration::ZERO);
                }
            })
            .build(k)
            .key(format!("{KEY}/submit")),
    )
}

fn fields(d: &Dialog, errs: &[FieldError], vcx: &mut ViewCtx<'_>) -> El {
    let f = &d.form;
    let e = |fl| error_of(errs, fl).map(|m| (fl, m));
    let name = field(
        vcx,
        "Name",
        input(
            vcx,
            &f.name,
            format!("{KEY}/name"),
            "pg-analytics",
            e(Field::Name).is_some(),
            |d| Some(&mut d.form.name),
        ),
        e(Field::Name),
        "",
    );
    let providers: Vec<&str> = Provider::ALL.iter().map(|p| p.as_str()).collect();
    let provider = select(
        vcx,
        d,
        "provider",
        "Provider",
        &providers,
        f.provider.as_str(),
        |d, v| {
            if let Some(p) = Provider::ALL.into_iter().find(|p| p.as_str() == v) {
                d.form.provider = p;
            }
        },
    );
    // A select, as in the ClickHouse wizard (FU-18 32): the provider's regions, plus what the
    // form holds if it isn't one of them.
    let mut regions: Vec<&str> =
        crate::features::cloud_create::regions::Provider::parse(f.provider.as_str())
            .map_or(&[][..], |p| p.regions())
            .to_vec();
    let current_region = f.region.text.trim().to_owned();
    if !current_region.is_empty() && !regions.contains(&current_region.as_str()) {
        regions.insert(0, current_region.as_str());
    }
    let region = select(
        vcx,
        d,
        "region",
        "Region",
        &regions,
        if current_region.is_empty() {
            "Choose a region"
        } else {
            current_region.as_str()
        },
        |d, v| d.form.region = TextEdit::new(v),
    );
    let region = field(vcx, "Region", region, e(Field::Region), "");
    let size = field(
        vcx,
        "Size",
        input(
            vcx,
            &f.size,
            format!("{KEY}/size"),
            "c6gd.xlarge",
            e(Field::Size).is_some(),
            |d| Some(&mut d.form.size),
        ),
        e(Field::Size),
        "Size and region are checked by ClickHouse Cloud.",
    );
    let mut versions = vec![DEFAULT];
    versions.extend(VERSIONS);
    let version = select(
        vcx,
        d,
        "version",
        "Version",
        &versions,
        f.version.unwrap_or(DEFAULT),
        |d, v| d.form.version = VERSIONS.into_iter().find(|x| *x == v),
    );
    let mut has = vec![DEFAULT];
    has.extend(HA_TYPES);
    let ha = select(
        vcx,
        d,
        "ha",
        "High availability",
        &has,
        f.ha.unwrap_or(DEFAULT),
        |d, v| d.form.ha = HA_TYPES.into_iter().find(|x| *x == v),
    );
    let quarter = |e: El| e.grow(1.0).shrink().min_w(0.0).w(10.0);
    let two = |a: El, b: El| {
        let half = |e: El| e.grow(1.0).shrink().min_w(0.0).w(10.0);
        row().w_full().gap(12.0).child(half(a)).child(half(b))
    };
    col()
        .w_full()
        .gap(12.0)
        .child(two(name, size))
        // Location and engine on one row, so the dialog fits an 800 pt window with an error
        // envelope under the command (FU-12 6).
        .child(
            row()
                .w_full()
                .gap(12.0)
                .items_start()
                .child(quarter(field(vcx, "Provider", provider, None, "")))
                .child(quarter(region))
                .child(quarter(field(vcx, "Version", version, None, "")))
                .child(quarter(field(vcx, "High availability", ha, None, ""))),
        )
        .child(access(d, errs, vcx))
        .child(tags(d, errs, vcx))
}

fn access(d: &Dialog, errs: &[FieldError], vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let c = &k.c;
    let f = &d.form;
    let item = |label: &str, desc: &str, a: Access, key: &str| {
        RadioItem::new(label.to_owned(), f.access == a)
            .description(desc.to_owned())
            .on_select(move |s: &mut AppState| edit(s, |d| d.form.access = a))
            .build(k)
            .key(format!("{KEY}/access/{key}"))
    };
    // The rule rows hang under "Only these rules", indented, with column labels (FU-18 32).
    let rules = (f.access == Access::Only).then(|| rule_rows(f, errs, vcx));
    let mut group = col()
        .key(format!("{KEY}/access"))
        .role("radiogroup")
        .label("Access")
        .focus_group()
        .gap(8.0)
        .child(label(vcx, "Access"))
        .child(item(
            "Only these rules",
            "IPv4 addresses or CIDRs with their ports (--ip-allow).",
            Access::Only,
            "only",
        ));
    if let Some(r) = rules {
        group = group.child(r.pl(28.0).pb(4.0));
    }
    group = group
        .child(item(
            "Allow all on 5432 and 6432",
            "What clickhousectl does without --ip-allow: any address may connect.",
            Access::AllowAll,
            "all",
        ))
        .child(item(
            "Block public access",
            "No access rules at all (--block-public-access).",
            Access::Block,
            "block",
        ));
    let mut out = col().w_full().gap(10.0).child(group);
    match f.access {
        Access::Only => {}
        Access::AllowAll => {
            // Neutral, with no line repeating the checkbox: Create stays disabled until it is
            // ticked and says why in its tooltip (FU-12 6).
            let ack = col()
                .w_full()
                .padding(12.0)
                .gap(8.0)
                .radius(6.0)
                .fill(c.layer_01)
                .border(1.0, c.border_muted)
                .child(
                    Checkbox::new(f.ack)
                        .label("I understand any address may connect on 5432 and 6432")
                        .on_toggle(|s: &mut AppState| edit(s, |d| d.form.ack = !d.form.ack))
                        .build(k)
                        .key(format!("{KEY}/access/ack")),
                );
            out = out.child(ack);
        }
        Access::Block => {
            out = out.child(hint(
                vcx,
                "Nothing can connect until you add a rule (cloud postgres update --add-ip-allow).",
            ))
        }
    }
    out
}

/// The rule rows under "Only these rules": Source / Ports / Description labels, then a row per
/// rule with its errors, then Add rule with the ports hint.
fn rule_rows(f: &super::create::PgCreateForm, errs: &[FieldError], vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let head = |t: &str| text(t.to_owned()).font(k.ty.small).color(k.c.text_muted);
    let mut rows = col().key(format!("{KEY}/rules")).w_full().gap(8.0);
    if !f.rules.is_empty() {
        rows = rows.child(
            row()
                .key(format!("{KEY}/rules/head"))
                .w_full()
                .gap(8.0)
                .child(col().w(170.0).child(head("Source")))
                .child(col().w(110.0).child(head("Ports")))
                .child(col().grow(1.0).shrink().child(head("Description"))),
        );
    }
    for (i, r) in f.rules.iter().enumerate() {
        let se = error_of(errs, Field::Source(i));
        let pe = error_of(errs, Field::Ports(i));
        rows = rows.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(col().w(170.0).child(input(
                    vcx,
                    &r.source,
                    format!("{KEY}/rule/{i}"),
                    "203.0.113.0/24",
                    se.is_some(),
                    move |d| d.form.rules.get_mut(i).map(|r| &mut r.source),
                )))
                .child(col().w(110.0).child(input(
                    vcx,
                    &r.ports,
                    format!("{KEY}/rule/{i}/ports"),
                    "5432",
                    pe.is_some(),
                    move |d| d.form.rules.get_mut(i).map(|r| &mut r.ports),
                )))
                .child(col().grow(1.0).shrink().child(input(
                    vcx,
                    &r.description,
                    format!("{KEY}/rule/{i}/description"),
                    "Description (optional)",
                    false,
                    move |d| d.form.rules.get_mut(i).map(|r| &mut r.description),
                )))
                .child(remove(
                    vcx,
                    format!("{KEY}/rule/{i}/remove"),
                    "rule",
                    move |d| {
                        if i < d.form.rules.len() {
                            d.form.rules.remove(i);
                        }
                    },
                )),
        );
        if let Some(m) = se {
            rows = rows.child(error_text(vcx, Field::Source(i), m));
        }
        if let Some(m) = pe {
            rows = rows.child(error_text(vcx, Field::Ports(i), m));
        }
    }
    rows = rows.child(
        row()
            .gap(8.0)
            .center_y()
            .child(add(vcx, format!("{KEY}/rule/add"), "Add rule", |d| {
                d.form.rules.push(RuleRow::new("", "5432", ""))
            }))
            .child(hint(vcx, &format!("Ports: {PORT_HINT}"))),
    );
    if let Some(m) = error_of(errs, Field::Rules) {
        rows = rows.child(error_text(vcx, Field::Rules, m));
    }
    rows
}

fn remove(vcx: &ViewCtx<'_>, key: String, what: &str, f: impl Fn(&mut Dialog) + 'static) -> El {
    let k = vcx.th.kit;
    IconButton::new(k.glyph.close)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label(format!("Remove {what}"))
        .help(format!("Remove {what}"))
        .on_press(move |s: &mut AppState| edit(s, &f))
        .build(k)
        .key(key)
}

fn add(vcx: &ViewCtx<'_>, key: String, title: &str, f: impl Fn(&mut Dialog) + 'static) -> El {
    Button::new(title.to_owned())
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .on_press(move |s: &mut AppState| edit(s, &f))
        .build(vcx.th.kit)
        .key(key)
}

fn tags(d: &Dialog, errs: &[FieldError], vcx: &ViewCtx<'_>) -> El {
    let f = &d.form;
    let mut out = col()
        .key(format!("{KEY}/tags"))
        .w_full()
        .gap(8.0)
        .child(label(vcx, "Tags"));
    for (i, t) in f.tags.iter().enumerate() {
        let e = error_of(errs, Field::Tag(i));
        out = out.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(col().w(170.0).child(input(
                    vcx,
                    &t.key,
                    format!("{KEY}/tag/{i}"),
                    "Key",
                    e.is_some(),
                    move |d| d.form.tags.get_mut(i).map(|t| &mut t.key),
                )))
                .child(col().grow(1.0).shrink().child(input(
                    vcx,
                    &t.value,
                    format!("{KEY}/tag/{i}/value"),
                    "Value (optional)",
                    false,
                    move |d| d.form.tags.get_mut(i).map(|t| &mut t.value),
                )))
                .child(remove(
                    vcx,
                    format!("{KEY}/tag/{i}/remove"),
                    "tag",
                    move |d| {
                        if i < d.form.tags.len() {
                            d.form.tags.remove(i);
                        }
                    },
                )),
        );
        if let Some(m) = e {
            out = out.child(error_text(vcx, Field::Tag(i), m));
        }
    }
    out.child(
        row().child(add(vcx, format!("{KEY}/tag/add"), "Add tag", |d| {
            d.form.tags.push(TagRow::default())
        })),
    )
}
