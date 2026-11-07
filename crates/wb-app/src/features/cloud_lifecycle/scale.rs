//! Scale…: a dialog prefilled from the service's last `get` (autoscaling mode; vertical memory
//! min/max and `numReplicas`, or horizontal `minReplicas`/`maxReplicas` and per-replica memory;
//! idle scaling and idle timeout), validated as WB-018 does (memory a multiple of 4, at least 8;
//! replicas 1–50). Only changed fields become flags ([`scale_flags`]); with none, Apply is
//! disabled. Apply asks first (before → after, WB-022's level, typed for prod), then runs the
//! Scale job; when it ends, [`scale_mismatch`] compares what was asked with the last `get`.
//!
//! `cloud service scale` has no `--profile` (checked against `--help` at 0.5.x), so the instance
//! profile is shown, not edited.

use rune::{El, TextEdit, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Dialog, SegmentedControl, Switch, TextInput};
use wb_chctl::models::cloud_services::Service;

use super::ui::{self, FieldError};
use crate::feature::ViewCtx;
use crate::state::AppState;
use crate::widgets::modal::Modal as _;

pub const KEY: &str = "cloud_lifecycle/scale-dialog";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Vertical,
    Horizontal,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Vertical => "vertical",
            Mode::Horizontal => "horizontal",
        }
    }

    fn of(svc: &Service) -> Mode {
        match svc.autoscaling_mode.as_deref() {
            Some("horizontal") => Mode::Horizontal,
            _ => Mode::Vertical,
        }
    }
}

/// What the dialog edits, one value per flag.
#[derive(Clone, Debug, Default)]
pub struct ScaleForm {
    pub mode: Mode,
    pub min_mem: TextEdit,
    pub max_mem: TextEdit,
    pub replicas: TextEdit,
    pub min_replicas: TextEdit,
    pub max_replicas: TextEdit,
    /// Horizontal: every replica's memory.
    pub h_mem: TextEdit,
    pub idle: bool,
    pub idle_timeout: TextEdit,
}

fn num(v: Option<f64>) -> String {
    v.map(|x| format!("{}", x.round() as i64))
        .unwrap_or_default()
}

fn int(v: Option<i64>) -> String {
    v.map(|x| x.to_string()).unwrap_or_default()
}

impl ScaleForm {
    /// Prefilled from `svc`.
    pub fn from_service(svc: &Service) -> Self {
        let h_mem = svc.replica_memory_gb.or(svc.min_replica_memory_gb);
        Self {
            mode: Mode::of(svc),
            min_mem: TextEdit::new(num(svc.min_replica_memory_gb)),
            max_mem: TextEdit::new(num(svc.max_replica_memory_gb)),
            replicas: TextEdit::new(int(svc.num_replicas)),
            min_replicas: TextEdit::new(int(svc.min_replicas)),
            max_replicas: TextEdit::new(int(svc.max_replicas)),
            h_mem: TextEdit::new(num(h_mem)),
            idle: svc.idle_scaling.unwrap_or(true),
            idle_timeout: TextEdit::new(num(svc.idle_timeout_minutes)),
        }
    }
}

/// What a scale asked for: the values its flags carry.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScaleRequest {
    pub mode: Option<String>,
    pub min_mem: Option<i64>,
    pub max_mem: Option<i64>,
    pub replicas: Option<i64>,
    pub min_replicas: Option<i64>,
    pub max_replicas: Option<i64>,
    pub idle: Option<bool>,
    pub idle_timeout: Option<i64>,
}

impl ScaleRequest {
    /// Reads the flags [`scale_flags`] built.
    pub fn from_flags(flags: &[String]) -> Self {
        let mut r = Self::default();
        for pair in flags.chunks(2) {
            let [flag, v] = pair else { continue };
            let n = v.parse::<i64>().ok();
            match flag.as_str() {
                "--autoscaling-mode" => r.mode = Some(v.clone()),
                "--min-replica-memory-gb" => r.min_mem = n,
                "--max-replica-memory-gb" => r.max_mem = n,
                "--num-replicas" => r.replicas = n,
                "--min-replicas" => r.min_replicas = n,
                "--max-replicas" => r.max_replicas = n,
                "--idle-scaling" => r.idle = Some(v == "true"),
                "--idle-timeout-minutes" => r.idle_timeout = n,
                _ => {}
            }
        }
        r
    }
}

fn parse(text: &str) -> Result<Option<i64>, &'static str> {
    let t = text.trim();
    if t.is_empty() {
        return Ok(None);
    }
    t.parse::<i64>()
        .map(Some)
        .map_err(|_| "Enter a whole number")
}

fn memory(field: &'static str, text: &str, errs: &mut Vec<FieldError>) -> Option<i64> {
    match parse(text) {
        Ok(Some(v)) if v % 4 != 0 || v < 8 => {
            errs.push(FieldError::new(field, "A multiple of 4, at least 8"));
            None
        }
        Ok(Some(v)) if v > 356 => {
            errs.push(FieldError::new(field, "At most 356"));
            None
        }
        Ok(v) => v,
        Err(m) => {
            errs.push(FieldError::new(field, m));
            None
        }
    }
}

fn replicas(field: &'static str, text: &str, errs: &mut Vec<FieldError>) -> Option<i64> {
    match parse(text) {
        Ok(Some(v)) if !(1..=50).contains(&v) => {
            errs.push(FieldError::new(field, "1–50"));
            None
        }
        Ok(v) => v,
        Err(m) => {
            errs.push(FieldError::new(field, m));
            None
        }
    }
}

fn round(v: Option<f64>) -> Option<i64> {
    v.map(|x| x.round() as i64)
}

fn flag(out: &mut Vec<String>, name: &str, v: impl ToString) {
    out.push(name.to_owned());
    out.push(v.to_string());
}

/// The flags for what `form` changes against `current`, or its field errors. Pairs chctl needs
/// together go together: `--min-replicas` with `--max-replicas`, and horizontal memory as equal
/// `--min-replica-memory-gb` and `--max-replica-memory-gb`.
pub fn scale_flags(current: &Service, form: &ScaleForm) -> Result<Vec<String>, Vec<FieldError>> {
    let mut errs = Vec::new();
    let mut out = Vec::new();
    if form.mode != Mode::of(current) {
        flag(&mut out, "--autoscaling-mode", form.mode.as_str());
    }
    match form.mode {
        Mode::Vertical => {
            let min = memory("min-mem", &form.min_mem.text, &mut errs);
            let max = memory("max-mem", &form.max_mem.text, &mut errs);
            let n = replicas("replicas", &form.replicas.text, &mut errs);
            if let (Some(a), Some(b)) = (min, max)
                && a > b
            {
                errs.push(FieldError::new("max-mem", "At least the minimum"));
            }
            if let Some(a) = min.filter(|a| Some(*a) != round(current.min_replica_memory_gb)) {
                flag(&mut out, "--min-replica-memory-gb", a);
            }
            if let Some(b) = max.filter(|b| Some(*b) != round(current.max_replica_memory_gb)) {
                flag(&mut out, "--max-replica-memory-gb", b);
            }
            if let Some(n) = n.filter(|n| Some(*n) != current.num_replicas) {
                flag(&mut out, "--num-replicas", n);
            }
        }
        Mode::Horizontal => {
            let a = replicas("min-replicas", &form.min_replicas.text, &mut errs);
            let b = replicas("max-replicas", &form.max_replicas.text, &mut errs);
            let mem = memory("min-mem", &form.h_mem.text, &mut errs);
            if let (Some(a), Some(b)) = (a, b) {
                if a > b {
                    errs.push(FieldError::new("max-replicas", "At least the minimum"));
                } else if Some(a) != current.min_replicas || Some(b) != current.max_replicas {
                    flag(&mut out, "--min-replicas", a);
                    flag(&mut out, "--max-replicas", b);
                }
            } else if a.is_some() != b.is_some() {
                errs.push(FieldError::new("max-replicas", "Set both, or neither"));
            }
            if let Some(m) = mem
                && (Some(m) != round(current.min_replica_memory_gb)
                    || Some(m) != round(current.max_replica_memory_gb))
            {
                flag(&mut out, "--min-replica-memory-gb", m);
                flag(&mut out, "--max-replica-memory-gb", m);
            }
        }
    }
    if Some(form.idle) != current.idle_scaling {
        flag(&mut out, "--idle-scaling", form.idle);
    }
    // With scale-to-zero off the timeout means nothing: the dialog disables it, no flag goes.
    let timeout = if form.idle {
        form.idle_timeout.text.as_str()
    } else {
        ""
    };
    match parse(timeout) {
        Ok(Some(t)) if t < 5 => errs.push(FieldError::new("idle-timeout", "At least 5")),
        Ok(Some(t)) if Some(t) != round(current.idle_timeout_minutes) => {
            flag(&mut out, "--idle-timeout-minutes", t);
        }
        Ok(_) => {}
        Err(m) => errs.push(FieldError::new("idle-timeout", m)),
    }
    if errs.is_empty() { Ok(out) } else { Err(errs) }
}

/// `cloud service scale <id> <changed flags> --org-id <org> --json`.
pub fn scale_args(
    org: &str,
    current: &Service,
    form: &ScaleForm,
) -> Result<Vec<String>, Vec<FieldError>> {
    let flags = scale_flags(current, form)?;
    Ok(super::jobs::args("scale", org, &current.id, &flags))
}

fn gib(a: i64, b: i64) -> String {
    if a == b {
        format!("{a} GiB")
    } else {
        format!("{a}–{b} GiB")
    }
}

/// What the service reports that differs from what was asked: a warning on the job's result,
/// not a failure ("Requested 32 GiB, service reports 16 GiB").
pub fn scale_mismatch(req: &ScaleRequest, svc: &Service) -> Option<String> {
    let mut out = Vec::new();
    if let Some(m) = &req.mode {
        let got = svc
            .autoscaling_mode
            .clone()
            .unwrap_or_else(|| "vertical".into());
        if *m != got {
            out.push(format!("Requested {m} autoscaling, service reports {got}"));
        }
    }
    if req.min_mem.is_some() || req.max_mem.is_some() {
        let (gmin, gmax) = (
            round(svc.min_replica_memory_gb),
            round(svc.max_replica_memory_gb),
        );
        let want = (req.min_mem.or(gmin), req.max_mem.or(gmax));
        if let ((Some(a), Some(b)), (Some(c), Some(d))) = (want, (gmin, gmax))
            && (a, b) != (c, d)
        {
            out.push(format!(
                "Requested {}, service reports {}",
                gib(a, b),
                gib(c, d)
            ));
        }
    }
    let count = |w: Option<i64>, g: Option<i64>, what: &str, out: &mut Vec<String>| {
        if let (Some(w), g) = (w, g)
            && Some(w) != g
        {
            let g = g.map_or("nothing".to_owned(), |g| g.to_string());
            out.push(format!("Requested {w} {what}, service reports {g}"));
        }
    };
    count(req.replicas, svc.num_replicas, "replicas", &mut out);
    count(req.min_replicas, svc.min_replicas, "min replicas", &mut out);
    count(req.max_replicas, svc.max_replicas, "max replicas", &mut out);
    if let Some(i) = req.idle
        && Some(i) != svc.idle_scaling
    {
        let w = |b: bool| if b { "on" } else { "off" };
        let got = svc.idle_scaling.map_or("nothing", w);
        out.push(format!(
            "Requested idle scaling {}, service reports {got}",
            w(i)
        ));
    }
    count(
        req.idle_timeout,
        round(svc.idle_timeout_minutes),
        "min idle timeout",
        &mut out,
    );
    (!out.is_empty()).then(|| out.join("; "))
}

/// The confirm dialog's "before → after" lines.
pub fn before_after(current: &Service, req: &ScaleRequest) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(m) = &req.mode {
        let was = current.autoscaling_mode.as_deref().unwrap_or("vertical");
        out.push(format!("Autoscaling: {was} → {m}"));
    }
    if req.min_mem.is_some() || req.max_mem.is_some() {
        let (a, b) = (
            round(current.min_replica_memory_gb),
            round(current.max_replica_memory_gb),
        );
        if let (Some(a), Some(b)) = (a, b) {
            let (c, d) = (req.min_mem.unwrap_or(a), req.max_mem.unwrap_or(b));
            out.push(format!("Memory per replica: {} → {}", gib(a, b), gib(c, d)));
        }
    }
    let show = |v: Option<i64>| v.map_or("—".to_owned(), |v| v.to_string());
    if let Some(n) = req.replicas {
        out.push(format!("Replicas: {} → {n}", show(current.num_replicas)));
    }
    if req.min_replicas.is_some() {
        out.push(format!(
            "Replicas: {}–{} → {}–{}",
            show(current.min_replicas),
            show(current.max_replicas),
            show(req.min_replicas),
            show(req.max_replicas)
        ));
    }
    if let Some(i) = req.idle {
        let w = |b: bool| if b { "on" } else { "off" };
        out.push(format!(
            "Idle scaling: {} → {}",
            current.idle_scaling.map_or("—", w),
            w(i)
        ));
    }
    if let Some(t) = req.idle_timeout {
        out.push(format!(
            "Idle after: {} min → {t} min",
            show(round(current.idle_timeout_minutes))
        ));
    }
    out
}

// ── the dialog ───────────────────────────────────────────────────────────────

fn form(s: &mut AppState) -> Option<&mut ScaleForm> {
    s.cloud_lifecycle
        .scale
        .as_mut()
        .and_then(|d| d.form.as_mut())
}

fn edit(s: &mut AppState, f: impl FnOnce(&mut ScaleForm)) {
    if let Some(x) = form(s) {
        f(x);
    }
    s.cloud_lifecycle.changed();
}

fn ed(s: &mut AppState, f: fn(&mut ScaleForm) -> &mut TextEdit) -> &mut TextEdit {
    let st = &mut s.cloud_lifecycle;
    match st.scale.as_mut().and_then(|d| d.form.as_mut()) {
        Some(x) => f(x),
        None => &mut st.scratch,
    }
}

fn input(
    vcx: &ViewCtx<'_>,
    edit: &TextEdit,
    key: &str,
    title: &str,
    errs: &[FieldError],
    hint: &str,
    access: fn(&mut ScaleForm) -> &mut TextEdit,
) -> El {
    input_if(vcx, edit, key, title, errs, hint, access, true)
}

/// [`input`], disabled when `enabled` is false (Idle after, with scale-to-zero off).
#[allow(clippy::too_many_arguments)]
fn input_if(
    vcx: &ViewCtx<'_>,
    edit: &TextEdit,
    key: &str,
    title: &str,
    errs: &[FieldError],
    hint: &str,
    access: fn(&mut ScaleForm) -> &mut TextEdit,
    enabled: bool,
) -> El {
    let err = ui::error_of(errs, key);
    let control = TextInput::new(edit)
        .placeholder("Unchanged")
        .label(title)
        .disabled(!enabled)
        .invalid(err.is_some())
        .on_edit(move |s: &mut AppState| ed(s, access))
        .build(vcx.th.kit)
        .w_full()
        .key(format!("{KEY}/{key}"));
    ui::field(
        vcx,
        title,
        control,
        err.map(|m| (format!("{KEY}/{key}"), m)),
        Some(hint),
    )
}

/// The dialog, while open.
pub fn overlay(s: &AppState, vcx: &mut ViewCtx<'_>) {
    let Some(d) = &s.cloud_lifecycle.scale else {
        return;
    };
    let k = vcx.th.kit;
    let mut body = col().key(KEY).w_full().px(16.0).pb(16.0).gap(14.0);
    let (Some(f), Some(cur)) = (&d.form, &d.current) else {
        body = body.child(ui::loading_or_error(vcx, KEY, d.error.as_deref()));
        body = body.child(ui::footer(vcx, KEY, None, close));
        return build(vcx, &d.name, body);
    };
    let res = scale_flags(cur, f);
    let errs: Vec<FieldError> = res.as_ref().err().cloned().unwrap_or_default();
    let mode = SegmentedControl::new(
        &["Vertical", "Horizontal"],
        Some(usize::from(f.mode == Mode::Horizontal)),
    )
    .label("Autoscaling")
    .fit()
    .on_pick(|s: &mut AppState, i: usize, _: &mut Tx| {
        edit(s, |f| {
            f.mode = if i == 1 {
                Mode::Horizontal
            } else {
                Mode::Vertical
            };
        });
    })
    .build(k)
    .key(format!("{KEY}/mode"));
    body = body.child(ui::field(vcx, "Autoscaling", mode, None, None));
    match f.mode {
        Mode::Vertical => {
            body = body
                .child(input(
                    vcx,
                    &f.replicas,
                    "replicas",
                    "Replicas",
                    &errs,
                    "1–50.",
                    |f| &mut f.replicas,
                ))
                .child(
                    row()
                        .w_full()
                        .gap(12.0)
                        .items_start()
                        .child(col().w(0.0).grow(1.0).child(input(
                            vcx,
                            &f.min_mem,
                            "min-mem",
                            "Min memory per replica (GiB)",
                            &errs,
                            "A multiple of 4, at least 8.",
                            |f| &mut f.min_mem,
                        )))
                        .child(col().w(0.0).grow(1.0).child(input(
                            vcx,
                            &f.max_mem,
                            "max-mem",
                            "Max memory per replica (GiB)",
                            &errs,
                            "A multiple of 4, at most 356.",
                            |f| &mut f.max_mem,
                        ))),
                );
        }
        Mode::Horizontal => {
            body = body
                .child(
                    row()
                        .w_full()
                        .gap(12.0)
                        .items_start()
                        .child(col().w(0.0).grow(1.0).child(input(
                            vcx,
                            &f.min_replicas,
                            "min-replicas",
                            "Min replicas",
                            &errs,
                            "1–50.",
                            |f| &mut f.min_replicas,
                        )))
                        .child(col().w(0.0).grow(1.0).child(input(
                            vcx,
                            &f.max_replicas,
                            "max-replicas",
                            "Max replicas",
                            &errs,
                            "1–50, at least the minimum.",
                            |f| &mut f.max_replicas,
                        ))),
                )
                .child(input(
                    vcx,
                    &f.h_mem,
                    "min-mem",
                    "Memory per replica (GiB)",
                    &errs,
                    "A multiple of 4, at least 8: every replica gets this much.",
                    |f| &mut f.h_mem,
                ));
        }
    }
    let idle = Switch::new(f.idle)
        .label("Scale to zero when idle")
        .on_toggle(|s: &mut AppState| edit(s, |f| f.idle = !f.idle))
        .build(k)
        .key(format!("{KEY}/idle"));
    let idle_hint = if f.idle {
        "At least 5."
    } else {
        "Turn on scale to zero to set it."
    };
    body = body.child(idle).child(col().w(260.0).child(input_if(
        vcx,
        &f.idle_timeout,
        "idle-timeout",
        "Idle after (minutes)",
        &errs,
        idle_hint,
        |f| &mut f.idle_timeout,
        f.idle,
    )));
    if let Some(p) = cur.profile.as_deref().filter(|p| !p.is_empty()) {
        body = body.child(
            text(format!(
                "Instance profile: {p} (clickhousectl can't change it with scale)"
            ))
            .key(format!("{KEY}/profile"))
            .font(k.ty.small)
            .color(k.c.text_faint)
            .wrap(),
        );
    }
    let apply = match &res {
        Ok(flags) if !flags.is_empty() => scale_args(&d.org, cur, f).ok(),
        _ => None,
    };
    if let Some(a) = &apply {
        body = body.child(ui::command(
            vcx,
            &wb_core::jobs::InvocationSpec::read(a.clone()).display(),
            format!("{KEY}/command"),
        ));
    } else if res.as_ref().is_ok_and(Vec::is_empty) {
        body = body.child(
            text("Nothing changed yet.")
                .key(format!("{KEY}/unchanged"))
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
    }
    let apply_btn = Button::new("Apply…")
        .variant(ButtonVariant::Submit)
        .disabled(apply.is_none())
        .on_press(|s: &mut AppState| super::confirm_scale(s))
        .build(k)
        .key(format!("{KEY}/apply"));
    body = body.child(ui::footer(vcx, KEY, Some(apply_btn), close));
    build(vcx, &d.name, body);
}

fn build(vcx: &mut ViewCtx<'_>, name: &str, body: El) {
    Dialog::new(KEY, format!("Scale {name}"))
        .open(true)
        .fit()
        .width(520.0)
        .click_outside(false)
        .on_close(close)
        .child(body)
        .mount(vcx.th.kit, vcx.layer);
}

pub fn close(s: &mut AppState) {
    s.cloud_lifecycle.scale = None;
    s.cloud_lifecycle.changed();
}
