//! The Version and Row counts pages (WB-039 "Version tab", "Row counts tab"): `version()`,
//! `uptime()`, `timezone()` and the build options side by side with the major/minor gap, and
//! `total_rows` per table with "Count exactly" (both sides, 4 at a time, cancellable).

use rune::{Align, El, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize};

use super::{target_name, worker};
use crate::feature::ViewCtx;
use crate::features::connections::key_part;
use crate::state::AppState;

/// `"25.10"` and `"26.9"` → a sentence about the gap, `None` when the releases match.
pub fn version_gap(l: &str, r: &str) -> Option<String> {
    let mm = |v: &str| {
        let mut it = v.split('.').map(|x| x.parse::<i64>().ok());
        Some((it.next()??, it.next()??))
    };
    let ((lm, ln), (rm, rn)) = (mm(l)?, mm(r)?);
    if (lm, ln) == (rm, rn) {
        return (l != r).then(|| "Same release, different builds".to_owned());
    }
    let newer = if (lm, ln) > (rm, rn) { "left" } else { "right" };
    Some(if lm != rm {
        let n = (lm - rm).abs();
        format!(
            "{n} major version{} apart ({newer} is newer)",
            if n == 1 { "" } else { "s" }
        )
    } else {
        let n = (ln - rn).abs();
        format!(
            "{n} minor version{} apart ({newer} is newer)",
            if n == 1 { "" } else { "s" }
        )
    })
}

fn kv_row(key: String, name: &str, l: String, r: String, differ: bool, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let head = name.is_empty();
    let v = |t: String| {
        text(t)
            .font(if head { k.ty.small_medium } else { k.ty.mono })
            // A difference is told in words (the gap line), not amber: amber is for
            // transitions only (FU-10).
            .color(if head {
                k.c.text_muted
            } else if differ {
                k.c.text_strong
            } else {
                k.c.text_base
            })
            .truncate()
            .w(0.0)
            .grow(1.0)
    };
    row()
        .key(key)
        .w_full()
        .gap(12.0)
        .py(4.0)
        .child(
            text(name.to_owned())
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .w(160.0),
        )
        .child(v(l))
        .child(v(r))
}

pub fn version(s: &AppState, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let Some(r) = &s.compare.run else {
        return col();
    };
    let (Some(l), Some(rt)) = (r.sides[0].data(), r.sides[1].data()) else {
        return text("Both sides must load first.")
            .key("compare/version")
            .font(k.ty.ui)
            .color(k.c.text_muted);
    };
    let mut c = col().key("compare/version").w_full().gap(2.0).max_w(900.0);
    c = c.child(kv_row(
        "compare/version/head".into(),
        "",
        target_name(s, &r.pair.left),
        target_name(s, &r.pair.right),
        false,
        vcx,
    ));
    let gap = version_gap(&l.facts.version, &rt.facts.version);
    let fmt_up = span;
    let rows: [(&str, String, String); 3] = [
        (
            "version()",
            l.facts.version.clone(),
            rt.facts.version.clone(),
        ),
        ("uptime()", fmt_up(l.facts.uptime), fmt_up(rt.facts.uptime)),
        (
            "timezone()",
            l.facts.timezone.clone(),
            rt.facts.timezone.clone(),
        ),
    ];
    for (name, a, b) in rows {
        let differ = name == "version()" && a != b;
        c = c.child(kv_row(
            format!("compare/version/{name}"),
            name,
            a,
            b,
            differ,
            vcx,
        ));
    }
    for name in [
        "VERSION_DESCRIBE",
        "VERSION_GITHASH",
        "BUILD_TYPE",
        "SYSTEM",
    ] {
        let a = l.facts.build.get(name).cloned().unwrap_or_default();
        let b = rt.facts.build.get(name).cloned().unwrap_or_default();
        c = c.child(kv_row(
            format!("compare/version/{name}"),
            name,
            a,
            b,
            false,
            vcx,
        ));
    }
    if let Some(g) = gap {
        c = c.child(
            text(g)
                .key("compare/version/gap")
                .font(k.ty.small_medium)
                .color(k.c.text_muted)
                .pt(8.0),
        );
    }
    c
}

pub fn rows_page(s: &AppState, vcx: &ViewCtx<'_>) -> El {
    let k = vcx.th.kit;
    let Some(r) = &s.compare.run else {
        return col();
    };
    let Some(c) = &r.comparison else {
        return text("Both sides must load first.")
            .key("compare/rows")
            .font(k.ty.ui)
            .color(k.c.text_muted);
    };
    let running = r.counts.running;
    let button = Button::new(if running {
        "Stop counting"
    } else {
        "Count exactly"
    })
    .variant(ButtonVariant::Outline)
    .control_size(ControlSize::Small)
    .on_press(move |s: &mut AppState| {
        if running {
            worker::stop_counts(s);
        } else {
            worker::count_exact(s);
        }
    })
    .build(k)
    .key("compare/count");
    let mut out = col()
        .key("compare/rows")
        .w_full()
        .gap(2.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .pb(6.0)
                .child(
                    text("total_rows from system.tables; Count exactly runs SELECT count() on both sides, 4 at a time.")
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .wrap()
                        .w(0.0)
                        .grow(1.0),
                )
                .child(button),
        );
    let countable: Vec<&str> = c
        .objects
        .iter()
        .filter(|o| worker::countable(&o.engine))
        .map(|o| o.name.as_str())
        .collect();
    // Progress while counting (FU-19): how many tables have both sides' count back.
    let done = countable
        .iter()
        .filter(|n| (0..2).all(|i| r.counts.exact[i].contains_key(**n)))
        .count();
    if running {
        out = out.child(
            row()
                .key("compare/rows/progress")
                .w_full()
                .gap(6.0)
                .center_y()
                .pb(4.0)
                .child(
                    rune_kit::Spinner::new()
                        .size(12.0)
                        .color(vcx.th.t.status(crate::theme::StatusHue::Transition))
                        .build(k)
                        .a11y_hidden(),
                )
                .child(
                    text(format!(
                        "Counting… {done} of {} tables, 4 at a time",
                        countable.len()
                    ))
                    .font(k.ty.small)
                    .color(k.c.text_muted),
                ),
        );
    }
    let stopped = !running && r.counts.exact.iter().any(|m| !m.is_empty());
    // Each count cell says what it holds, or why there is none (FU-10).
    let exact = |i: usize, name: &str| -> (String, Option<String>) {
        let inv = if i == 0 { &c.left } else { &c.right };
        match r.counts.exact[i].get(name) {
            Some(Ok(n)) => (
                crate::features::connections::history_view::thousands(*n),
                None,
            ),
            Some(Err(e)) => ("failed".to_owned(), Some(e.clone())),
            None if !inv.objects.contains_key(name) => (
                "absent".to_owned(),
                Some("Not on this side, so there is nothing to count".to_owned()),
            ),
            None if r.counts.running => (
                "counting…".to_owned(),
                Some("Counting, 4 tables at a time".to_owned()),
            ),
            None if stopped => (
                "skipped".to_owned(),
                Some("Skipped: counting stopped before this table".to_owned()),
            ),
            None => (
                "not run".to_owned(),
                Some("Count exactly runs SELECT count() for every table".to_owned()),
            ),
        }
    };
    let (ln, rn) = (target_name(s, &r.pair.left), target_name(s, &r.pair.right));
    let head = |t: String, w: f32| {
        text(t)
            .font(k.ty.small_medium)
            .color(k.c.text_muted)
            .truncate()
            .w(w)
            .align(Align::End)
    };
    out = out.child(
        row()
            .key("compare/rows/head")
            .w_full()
            .gap(10.0)
            .py(3.0)
            .child(
                text("Table")
                    .font(k.ty.small_medium)
                    .color(k.c.text_muted)
                    .w(0.0)
                    .grow(1.0),
            )
            .child(
                text("Engine")
                    .font(k.ty.small_medium)
                    .color(k.c.text_muted)
                    .w(120.0),
            )
            .child(head(format!("{ln} total_rows"), 104.0))
            .child(head(format!("{rn} total_rows"), 104.0))
            .child(head(format!("{ln} count()"), 92.0))
            .child(head(format!("{rn} count()"), 92.0)),
    );
    for o in c.objects.iter().filter(|o| worker::countable(&o.engine)) {
        let lt = c.left.objects.get(&o.name).and_then(|x| x.total_rows);
        let rt = c.right.objects.get(&o.name).and_then(|x| x.total_rows);
        // A total_rows cell: the number, or "skipped" with why (FU-19: a bare "—" said nothing).
        let cell = |v: Option<u64>, w: f32| match v {
            Some(n) => text(crate::features::connections::history_view::thousands(n))
                .font(k.ty.mono)
                .color(k.c.text_base)
                .w(w)
                .align(Align::End),
            None => text("skipped")
                .font(k.ty.mono)
                .color(k.c.text_faint)
                .w(w)
                .align(Align::End)
                .help(format!(
                    "Skipped: system.tables reports no total_rows for {} tables",
                    o.engine
                )),
        };
        // A count cell: the count (or why none, muted, with the reason as its tooltip) and, on
        // an engine whose count() reads a remote source, a muted ⚠ inside the column.
        let count_cell = |i: usize, w: f32| {
            let inv = if i == 0 { &c.left } else { &c.right };
            let engine = inv.objects.get(&o.name).map(|x| x.engine.as_str());
            let (t, why) = exact(i, &o.name);
            let mut cr = row()
                .key(format!("compare/rows/{}/count/{i}", key_part(&o.name)))
                .w(w)
                .gap(4.0)
                .center_y()
                .justify_end();
            if engine.is_some_and(worker::reads_remote) {
                cr = cr.child(
                    text("⚠")
                        .key(format!("compare/rows/{}/remote/{i}", key_part(&o.name)))
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .label("count() reads this engine's remote source")
                        .help(
                            "A count() over this engine reads its remote source, which can be slow",
                        ),
                );
            }
            let v = text(t).font(k.ty.mono).color(if why.is_some() {
                k.c.text_faint
            } else {
                k.c.text_base
            });
            cr.child(match why {
                Some(h) => v.help(h),
                None => v,
            })
        };
        let engines = match (c.left.objects.get(&o.name), c.right.objects.get(&o.name)) {
            (Some(a), Some(b)) if a.engine != b.engine => format!("{} / {}", a.engine, b.engine),
            _ => o.engine.clone(),
        };
        out = out.child(
            row()
                .key(format!("compare/rows/{}", key_part(&o.name)))
                .w_full()
                .gap(10.0)
                .py(3.0)
                .center_y()
                .child(
                    text(o.name.clone())
                        .font(k.ty.ui)
                        .color(k.c.text_base)
                        .truncate()
                        .w(0.0)
                        .grow(1.0),
                )
                .child(
                    text(engines.clone())
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .truncate()
                        .w(120.0)
                        .help(engines),
                )
                .child(cell(lt, 104.0))
                .child(cell(rt, 104.0))
                .child(count_cell(0, 92.0))
                .child(count_cell(1, 92.0)),
        );
    }
    out
}

/// `90 s` → `1 min`: a coarse duration.
pub fn span(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs} s"),
        60..3600 => format!("{} min", secs / 60),
        3600..86_400 => format!("{} h", secs / 3600),
        _ => format!("{} d", secs / 86_400),
    }
}
