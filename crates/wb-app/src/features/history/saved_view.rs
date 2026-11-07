//! The Saved pane's views: the list, the Save / Update dialog and the delete confirm (WB-028).

use std::collections::BTreeMap;

use rune::{Cx, El, TextEdit, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Dialog, Kit, TextInput};
use wb_chctl::models::saved_query::SavedQueryItem;

use super::saved::{
    ErrorView, ListState, SaveDialog, SavedRef, delete, open, open_dialog, refresh, service_name,
    service_of, submit, write_block,
};
use crate::feature::ViewCtx;
use crate::shell::{self, TabId};
use crate::state::AppState;

/// The error envelope (02-ux; as Connections draws it): ✕ and a title, the message, the
/// expandable details, the guidance, and Retry where a read can run again.
fn envelope(k: &Kit, key: &str, title: &str, e: &ErrorView, open: bool, retry: Option<El>) -> El {
    let mut card = rune_kit::Card::new()
        .title(title.to_owned(), Some(k.glyph.close))
        .description(e.message.clone());
    if let Some(d) = &e.details {
        card = card.child(
            rune_kit::Collapsible::new("Details", open)
                .child(
                    text(d.clone())
                        .key(format!("{key}/details"))
                        .font(k.ty.mono)
                        .color(k.c.text_muted)
                        .wrap()
                        .selectable(true),
                )
                .on_toggle(|s: &mut AppState| {
                    s.history.saved.details_open = !s.history.saved.details_open;
                })
                .build(k),
        );
    }
    for g in &e.guidance {
        card = card.child(
            text(g.clone())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .wrap()
                .w_full(),
        );
    }
    if let Some(r) = retry {
        card = card.action(r);
    }
    rune::el()
        .key(key.to_owned())
        .role("alert")
        .label(format!("{title}: {}", e.message))
        .w_full()
        .child(card.accent(k.c.danger.fg).build(k))
}

/// The pane.
pub fn view(s: &AppState, tab: TabId, vcx: &mut ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let pane = col()
        .key("history/saved/pane")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(8.0);
    let Some((org, service)) = service_of(s, tab) else {
        return pane.child(shell::empty_state(
            k,
            "history/saved/state",
            "Saved queries are for Cloud services",
            shell::empty_detail(
                k,
                "Pick a ClickHouse Cloud service for this tab to see its saved queries.",
            ),
        ));
    };
    let name = service_name(s, &org, &service);
    let st = &s.history.saved;
    let block = write_block(s);
    let busy = st.write.is_some();
    let (o, sv) = (org.clone(), service.clone());
    let header = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            text(name.clone())
                .font(k.ty.ui_medium)
                .color(k.c.text_strong)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .child(
            Button::new("Refresh")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .disabled(st.fetch.is_some())
                .on_press(move |s: &mut AppState| refresh(s, &o, &sv))
                .build(k)
                .key("history/saved/refresh"),
        );
    let save_label = match st.refs.get(&tab) {
        Some(r) => format!("Update “{}”…", r.name),
        None => "Save to Cloud…".to_owned(),
    };
    let mut save = Button::new(save_label)
        .variant(ButtonVariant::Submit)
        .control_size(ControlSize::Small)
        .disabled(block.is_some() || busy)
        .on_press(|s: &mut AppState| open_dialog(s));
    if let Some(why) = block {
        save = save.help(why);
    }
    let mut out = pane
        .child(header)
        .child(save.build(k).key("history/saved/save"));
    if let Some(why) = block {
        // The reason once, and the way out (as the Cloud service inspector offers it).
        let use_key = crate::features::cloud_auth::USE_API_KEY.run;
        out = out.child(
            col()
                .w_full()
                .gap(6.0)
                .child(
                    text(why)
                        .key("history/saved/readonly")
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .wrap()
                        .w_full(),
                )
                .child(
                    Button::new("Use API key…")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press_tx(move |s: &mut AppState, tx: &mut Tx| use_key(s, tx))
                        .build(k)
                        .key("history/saved/use-key"),
                ),
        );
    }
    if let Some(e) = &st.error {
        out = out.child(envelope(
            k,
            "history/saved/error",
            "Couldn't open or delete it",
            e,
            st.details_open,
            None,
        ));
    }
    let body = match st.lists.get(&service) {
        None | Some(ListState::Loading) => shell::empty_state(
            k,
            "history/saved/state",
            "Loading saved queries…",
            shell::empty_detail(k, &format!("Reading {name}'s saved queries.")),
        ),
        Some(ListState::Failed(e)) => {
            let (o, sv) = (org.clone(), service.clone());
            let retry = Button::new("Retry")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .disabled(st.fetch.is_some())
                .on_press(move |s: &mut AppState| refresh(s, &o, &sv))
                .build(k)
                .key("history/saved/retry");
            col().key("history/saved/state").w_full().child(envelope(
                k,
                "history/saved/list-error",
                "Couldn't read saved queries",
                e,
                st.details_open,
                Some(retry),
            ))
        }
        Some(ListState::Ready { items, .. }) if items.is_empty() => shell::empty_state(
            k,
            "history/saved/state",
            &format!("No saved queries on {name}"),
            shell::empty_detail(
                k,
                "Save the current query to share it with the Cloud console.",
            ),
        ),
        Some(ListState::Ready { items, .. }) => {
            let rows: Vec<El> = items
                .iter()
                .map(|it| item_row(s, &org, &service, &name, it, block, vcx))
                .collect();
            col()
                .key("history/saved/list")
                .role("list")
                .label(format!("Saved queries on {name}"))
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .gap(2.0)
                .scroll(rune::ScrollSpec {
                    stick_bottom: false,
                })
                // A row cut at the pane's edge fades, so it reads as more below (FU-08).
                .scroll_edge_fade(24.0)
                .children(rows)
        }
    };
    out.child(body)
}

fn item_row(
    s: &AppState,
    org: &str,
    service: &str,
    service_name: &str,
    it: &SavedQueryItem,
    block: Option<&'static str>,
    vcx: &mut ViewCtx<'_>,
) -> El {
    let k = vcx.th.kit;
    let key = format!("history/saved/row/{}", it.id);
    let selected = s.history.saved.cursor.as_deref() == Some(it.id.as_str());
    let id = it.id.clone();
    let mut body = col()
        .w_full()
        .gap(2.0)
        .child(
            text(it.name.clone())
                .font(k.ty.ui_medium)
                .color(k.c.text_base)
                .truncate()
                .w_full(),
        )
        .child(
            text(it.database.clone().unwrap_or_else(|| "default".into()))
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
    if selected {
        let (o, sv, i) = (org.to_owned(), service.to_owned(), id.clone());
        let rf = SavedRef {
            org: org.to_owned(),
            service: service.to_owned(),
            id: id.clone(),
            name: it.name.clone(),
        };
        let mut del = Button::new("Delete…")
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .disabled(block.is_some())
            .on_press(move |s: &mut AppState| s.history.saved.confirm_delete = Some(rf.clone()));
        if let Some(why) = block {
            del = del.help(why);
        }
        body = body.child(
            row()
                .gap(4.0)
                .child(
                    Button::new("Open")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut AppState| open(s, &o, &sv, &i))
                        .build(k)
                        .key(format!("{key}/open")),
                )
                .child(del.build(k).key(format!("{key}/delete"))),
        );
    }
    let (o, sv, i) = (org.to_owned(), service.to_owned(), id.clone());
    let mut out = col()
        .key(key)
        .role("listitem")
        .label(format!("{} on {service_name}", it.name))
        .w_full()
        .padding(8.0)
        .radius(k.radius.md)
        .on_press(move |s: &mut AppState| s.history.saved.cursor = Some(id.clone()))
        .on_double_press(move |s: &mut AppState| open(s, &o, &sv, &i))
        .child(body);
    if selected {
        out = out
            .fill(crate::theme::brand::PRIMARY_800)
            .border(1.0, k.c.border_focus);
    }
    out
}

pub fn overlays(s: &AppState, _cx: &mut Cx<AppState>, vcx: &mut ViewCtx<'_>) {
    dialog(s, vcx);
    confirm_delete(s, vcx);
}

fn dialog(s: &AppState, vcx: &mut ViewCtx<'_>) {
    let k = vcx.th.kit;
    let Some(d) = &s.history.saved.dialog else {
        return;
    };
    let busy = s.history.saved.write.is_some();
    let block = write_block(s);
    let ready = !d.name.text.trim().is_empty() && !d.database.text.trim().is_empty();
    let label = |t: &str| {
        text(t.to_owned())
            .font(k.ty.small_medium)
            .color(k.c.text_muted)
            .a11y_hidden()
    };
    let preview: String = d.sql.lines().take(6).collect::<Vec<_>>().join("\n");
    let spans = crate::features::query::highlight::spans(&preview, k);
    let mut body = col()
        .key("history/saved/dialog/body")
        .w_full()
        .px(16.0)
        .pb(16.0)
        .gap(8.0)
        .child(
            text("Saved queries are shared with everyone who can see the service in the Cloud console.")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap()
                .w_full(),
        )
        .child(label("Name"))
        .child(
            TextInput::new(&d.name)
                .placeholder("Order count")
                .label("Saved query name")
                .width(None)
                .on_edit(|s: &mut AppState| {
                    &mut s
                        .history
                        .saved
                        .dialog
                        .get_or_insert_with(placeholder_dialog)
                        .name
                })
                .on_submit(|s: &mut AppState, _tx: &mut Tx| submit(s))
                .build(k)
                .key("history/saved/dialog/name"),
        )
        .child(label("Database"))
        .child(
            TextInput::new(&d.database)
                .placeholder("default")
                .label("Database")
                .width(None)
                .on_edit(|s: &mut AppState| {
                    &mut s
                        .history
                        .saved
                        .dialog
                        .get_or_insert_with(placeholder_dialog)
                        .database
                })
                .build(k)
                .key("history/saved/dialog/database"),
        )
        .child(label("SQL"))
        .child(
            rune::rich(preview, spans)
                .key("history/saved/dialog/sql")
                .font(k.ty.mono)
                .color(k.c.text_base)
                .wrap()
                .w_full()
                .padding(8.0)
                .radius(k.radius.md)
                .fill(k.c.layer_02),
        );
    if !d.params.is_empty() {
        let list = d
            .params
            .iter()
            .map(|(n, v)| format!("{n} = {v}"))
            .collect::<Vec<_>>()
            .join("\n");
        body = body
            .child(label("Parameters"))
            .child(
                text(list)
                    .key("history/saved/dialog/params")
                    .font(k.ty.mono)
                    .color(k.c.text_base)
                    .wrap()
                    .w_full(),
            )
            .child(
                text(
                    "Parameter values are saved as the query's defaults, in plain text: anyone \
                     in the organization who can see the service can read them.",
                )
                .font(k.ty.small)
                .color(k.c.text_muted)
                .wrap()
                .w_full(),
            );
    }
    if let Some(e) = &d.error {
        body = body.child(envelope(
            k,
            "history/saved/dialog/error",
            "Couldn't save",
            e,
            s.history.saved.details_open,
            None,
        ));
    }
    if let Some(why) = block {
        body = body.child(
            text(why)
                .font(k.ty.small)
                .color(k.c.text_muted)
                .wrap()
                .w_full(),
        );
    }
    let submit_label = match (&d.update, busy) {
        (_, true) => "Saving…".to_owned(),
        (Some(_), false) => "Update".to_owned(),
        (None, false) => "Save".to_owned(),
    };
    let buttons = row()
        .w_full()
        .gap(8.0)
        .child(rune::spacer())
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Outline)
                .on_press(|s: &mut AppState| s.history.saved.dialog = None)
                .build(k)
                .key("history/saved/dialog/cancel"),
        )
        .child(
            Button::new(submit_label)
                .variant(ButtonVariant::Submit)
                .disabled(!ready || busy || block.is_some())
                .on_press(|s: &mut AppState| submit(s))
                .build(k)
                .key("history/saved/dialog/submit"),
        );
    let title = match &d.update {
        Some(r) => format!("Update “{}” on {}", r.name, d.service_name),
        None => format!("Save to {}", d.service_name),
    };
    Dialog::new("history/saved/dialog", title)
        .open(true)
        .fit()
        .width(480.0)
        .click_outside(false)
        .child(body.child(buttons))
        .on_close(|s: &mut AppState| s.history.saved.dialog = None)
        .build(k, vcx.layer);
}

/// A dialog that is never shown: `on_edit` accessors need a place to write if the dialog
/// closed between the frame and the edit.
fn placeholder_dialog() -> SaveDialog {
    SaveDialog {
        tab: TabId(0),
        org: String::new(),
        service: String::new(),
        service_name: String::new(),
        name: TextEdit::new(""),
        database: TextEdit::new(""),
        sql: String::new(),
        params: BTreeMap::new(),
        update: None,
        error: None,
    }
}

fn confirm_delete(s: &AppState, vcx: &mut ViewCtx<'_>) {
    let k = vcx.th.kit;
    let Some(r) = &s.history.saved.confirm_delete else {
        return;
    };
    let name = service_name(s, &r.org, &r.service);
    let rf = r.clone();
    let buttons = row()
        .gap(8.0)
        .child(
            Button::new("Cancel")
                .on_press(|s: &mut AppState| s.history.saved.confirm_delete = None)
                .build(k)
                .key("history/saved/confirm-delete/cancel"),
        )
        .child(
            Button::new("Delete")
                .variant(ButtonVariant::Danger)
                .on_press(move |s: &mut AppState| {
                    s.history.saved.confirm_delete = None;
                    delete(s, rf.clone());
                })
                .build(k)
                .key("history/saved/confirm-delete/confirm"),
        );
    Dialog::new(
        "history/saved/confirm-delete",
        format!("Delete “{}” from {name}?", r.name),
    )
    .open(true)
    .description("The saved query is removed for everyone in the organization.")
    .child(buttons)
    .on_close(|s: &mut AppState| s.history.saved.confirm_delete = None)
    .build(k, vcx.layer);
}
