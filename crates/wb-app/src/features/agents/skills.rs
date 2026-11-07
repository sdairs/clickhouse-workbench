//! The ClickHouse skills offer (WB-045). The first time a profile with a skills agent id is
//! launched in a project (remembered per project and profile in `settings.toml`,
//! `[agents.skills_offered]`), a banner above its terminal offers "Install ClickHouse skills for
//! Claude Code" with the command a person would type, `clickhousectl skills --agent claude`, and
//! the one "Install globally" runs (`… --global`); the app runs it with `--json` (FU-10), with
//! cwd = the project (non-TTY, so chctl installs into the project; the universal `.agents/skills`
//! target is always included). A toast names the paths chctl
//! reports, or shows the error envelope's message.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rune::{El, Tx, text};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Spinner};
use wb_chctl::models::skills::SkillsReport;
use wb_chctl::{Chctl, ChctlError, Invocation};
use wb_core::projects::abbreviate_home;

use super::profiles::AgentProfile;
use crate::feature::ViewCtx;
use crate::features::jobs::{ToastKind, ToastSpec};
use crate::features::terminal::SessionId;
use crate::state::AppState;

pub const KEY: &str = "agents/skills-offer";
/// `settings.toml`: `[agents.skills_offered]`, project path → profile ids.
const SETTINGS: &str = "agents";
const OFFERED: &str = "skills_offered";

/// The banner over one session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub session: SessionId,
    pub profile: String,
    /// "Claude Code".
    pub name: String,
    /// `--agent <agent>`.
    pub agent: &'static str,
    pub project: PathBuf,
    /// Installing: `Some(global)`.
    pub running: Option<bool>,
}

/// What an install came back with.
#[derive(Debug)]
pub struct Done {
    pub session: SessionId,
    pub result: Result<SkillsReport, String>,
}

/// `skills --agent <agent> [--global] --json`.
pub fn args(agent: &str, global: bool) -> Vec<String> {
    let mut a = vec!["skills".to_owned(), "--agent".to_owned(), agent.to_owned()];
    if global {
        a.push("--global".to_owned());
    }
    a.push("--json".to_owned());
    a
}

/// The command as the banner shows it: what a person would type, without the app's `--json`
/// (FU-10).
pub fn shown(agent: &str, global: bool) -> String {
    let mut a = args(agent, global);
    a.retain(|x| x != "--json");
    format!("clickhousectl {}", a.join(" "))
}

/// Whether `profile` was offered skills in `project` already.
pub fn offered(extra: &toml::Table, project: &Path, profile: &str) -> bool {
    extra
        .get(SETTINGS)
        .and_then(|a| a.get(OFFERED))
        .and_then(|o| o.get(project.to_string_lossy().as_ref()))
        .and_then(|l| l.as_array())
        .is_some_and(|l| l.iter().any(|v| v.as_str() == Some(profile)))
}

/// Remembers the offer in `extra`; false when it was there already.
pub fn remember(extra: &mut toml::Table, project: &Path, profile: &str) -> bool {
    if offered(extra, project, profile) {
        return false;
    }
    let agents = extra
        .entry(SETTINGS)
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    let Some(agents) = agents.as_table_mut() else {
        return false;
    };
    let o = agents
        .entry(OFFERED)
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    let Some(o) = o.as_table_mut() else {
        return false;
    };
    let list = o
        .entry(project.to_string_lossy().into_owned())
        .or_insert_with(|| toml::Value::Array(Vec::new()));
    match list.as_array_mut() {
        Some(l) => {
            l.push(toml::Value::String(profile.to_owned()));
            true
        }
        None => false,
    }
}

/// At launch: offers `p`'s skills over `session` the first time `p` runs in `project`.
pub fn maybe_offer(s: &mut AppState, session: SessionId, p: &AgentProfile, project: &Path) {
    let Some(agent) = p.skills_agent else {
        return;
    };
    if !remember(&mut s.store.settings.extra, project, &p.id) {
        return;
    }
    s.store.save_settings();
    s.agents.offer = Some(offer(session, p, agent, project));
}

fn offer(session: SessionId, p: &AgentProfile, agent: &'static str, project: &Path) -> Offer {
    Offer {
        session,
        profile: p.id.clone(),
        name: p.name.clone(),
        agent,
        project: project.to_owned(),
        running: None,
    }
}

/// "Install skills" from a session's menu or the palette: the banner again over `session`.
pub fn reoffer(s: &mut AppState, session: SessionId) {
    let Some(t) = s.terminal.session(session) else {
        return;
    };
    let Some(tp) = t.profile(&s.terminal.profiles) else {
        return;
    };
    let p = super::profiles::for_terminal(tp, &s.agents.profiles);
    let Some(agent) = p.skills_agent else {
        return;
    };
    let project = t.cwd.clone();
    s.agents.offer = Some(offer(session, &p, agent, &project));
    crate::features::terminal::dock::activate(s, session);
}

/// Runs the offer's command (`global` adds `--global`) through the app's chctl: on the worker
/// runtime in a window, answered at once by the fake headless and in tests.
pub fn install(s: &mut AppState, global: bool) {
    let Some(o) = s.agents.offer.as_mut() else {
        return;
    };
    if o.running.is_some() {
        return;
    }
    o.running = Some(global);
    let inv = Invocation::new(args(o.agent, global))
        .cwd(o.project.clone())
        .mutating()
        .label(format!("Install ClickHouse skills for {}", o.name));
    let session = o.session;
    let chctl: Option<Arc<dyn Chctl>> = s
        .services
        .chctl
        .clone()
        .or_else(|| s.services.fake().map(|f| f.clone() as Arc<dyn Chctl>));
    match (s.services.runtime_handle(), chctl) {
        (Some(h), Some(c)) => {
            let tx = s.agents.skills_tx.clone();
            let wake = crate::services::wake(&s.services);
            h.spawn(async move {
                let result = c.run(inv).await.map(|o| o.stdout);
                let _ = tx.send(Done {
                    session,
                    result: decode(result),
                });
                wake();
            });
        }
        _ => {
            let result = match s.services.fake() {
                Some(f) => decode(f.respond_now(&inv).map(|o| o.stdout)),
                None => Err("clickhousectl isn't available".to_owned()),
            };
            land(s, Done { session, result });
        }
    }
}

fn decode(r: Result<String, ChctlError>) -> Result<SkillsReport, String> {
    let out = r.map_err(|e| message(&e))?;
    wb_chctl::decode::<SkillsReport>(&out).map_err(|e| message(&e))
}

/// The envelope's message, else the error's own words.
fn message(e: &ChctlError) -> String {
    e.envelope()
        .map_or_else(|| e.to_string(), |env| env.message)
}

/// An install finished: the banner goes and a toast says where the skills went.
pub fn land(s: &mut AppState, d: Done) {
    if s.agents
        .offer
        .as_ref()
        .is_some_and(|o| o.session == d.session)
    {
        s.agents.offer = None;
    }
    s.agents.toast_seq += 1;
    let key = format!("agents-skills-{}", s.agents.toast_seq);
    let spec = match d.result {
        Ok(r) => {
            let paths: Vec<String> = r
                .paths()
                .iter()
                .map(|p| abbreviate_home(Path::new(p)))
                .collect();
            let n = r.skills.len();
            ToastSpec {
                key,
                title: format!(
                    "Installed {n} ClickHouse skill{}",
                    if n == 1 { "" } else { "s" }
                ),
                body: Some(format!("Into {}", paths.join(", "))),
                kind: ToastKind::Success,
                action: None,
            }
        }
        Err(e) => ToastSpec {
            key,
            title: "Couldn't install ClickHouse skills".to_owned(),
            body: Some(e),
            kind: ToastKind::Failure,
            action: None,
        },
    };
    s.toasts.push(spec);
    s.agents.generation += 1;
}

/// Drains installs that landed off the UI thread.
pub fn poll(s: &mut AppState) -> bool {
    let mut changed = false;
    while let Ok(d) = s.agents.skills_rx.try_recv() {
        land(s, d);
        changed = true;
    }
    changed
}

/// The banner over `session`'s terminal, when it has one.
pub fn banner(s: &AppState, session: SessionId, vcx: &ViewCtx<'_>) -> Option<El> {
    let o = s.agents.offer.as_ref().filter(|o| o.session == session)?;
    let k = vcx.th.kit;
    let cmd = shown(o.agent, false);
    let global = shown(o.agent, true);
    let lead = text(format!("Install ClickHouse skills for {}", o.name))
        .font(k.ty.small_medium)
        .color(k.c.text_strong)
        .a11y_hidden();
    let code = |key: String, line: &str| {
        text(format!("$ {line}"))
            .key(key)
            .font(k.ty.mono)
            .color(k.c.text_muted)
            .selectable(true)
            .selection_color(k.selection())
            .truncate()
            .help_when_truncated(line.to_owned())
            .shrink()
            .min_w(0.0)
    };
    // Both commands show: Install's, and the one "Install globally" runs (FU-10).
    let commands = rune::row()
        .gap(16.0)
        .min_w(0.0)
        .flex_wrap()
        .child(code(format!("{KEY}/command"), &cmd))
        .child(
            rune::row()
                .gap(6.0)
                .min_w(0.0)
                .center_y()
                .child(
                    text("globally")
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .a11y_hidden(),
                )
                .child(code(format!("{KEY}/global-command"), &global)),
        );
    let words = rune::col()
        .gap(2.0)
        .min_w(0.0)
        .shrink()
        .child(lead)
        .child(commands);
    let mut r = super::banner_row(k, KEY, &format!("Install ClickHouse skills for {}", o.name))
        .child(words)
        .child(rune::el().grow(1.0));
    match o.running {
        Some(global) => {
            r = r.child(Spinner::new().build(k)).child(
                text(if global {
                    "Installing globally…"
                } else {
                    "Installing…"
                })
                .font(k.ty.small)
                .color(k.c.text_muted),
            );
        }
        None => {
            r = r
                .child(
                    Button::new("Install")
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut AppState| install(s, false))
                        .build(k)
                        .key(format!("{KEY}/install")),
                )
                .child(
                    Button::new("Install globally")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .help(global.clone())
                        .on_press(|s: &mut AppState| install(s, true))
                        .build(k)
                        .key(format!("{KEY}/global")),
                )
                .child(
                    IconButton::new(k.glyph.close)
                        .variant(IconButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .label("Not now")
                        .on_press_tx(|s: &mut AppState, _: &mut Tx| s.agents.offer = None)
                        .build(k)
                        .key(format!("{KEY}/dismiss")),
                );
        }
    }
    Some(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_banner_shows_the_command_without_json() {
        assert_eq!(
            shown("claude", false),
            "clickhousectl skills --agent claude"
        );
        assert_eq!(
            shown("claude", true),
            "clickhousectl skills --agent claude --global"
        );
    }

    #[test]
    fn args_and_command() {
        assert_eq!(
            args("claude", false),
            ["skills", "--agent", "claude", "--json"]
        );
        assert_eq!(
            args("agents", true),
            ["skills", "--agent", "agents", "--global", "--json"]
        );
    }

    #[test]
    fn remembered_per_project_and_profile() {
        let mut t = toml::Table::new();
        let p = Path::new("/w/acme");
        assert!(!offered(&t, p, "claude-code"));
        assert!(remember(&mut t, p, "claude-code"));
        assert!(!remember(&mut t, p, "claude-code"));
        assert!(offered(&t, p, "claude-code"));
        assert!(!offered(&t, p, "codex"));
        assert!(!offered(&t, Path::new("/w/other"), "claude-code"));
        // It survives a round trip through settings.toml.
        let text = toml::to_string(&t).unwrap_or_default();
        let back: toml::Table = toml::from_str(&text).unwrap_or_default();
        assert!(offered(&back, p, "claude-code"));
    }
}
