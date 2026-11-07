# WB-050 — macOS app bundle and locating chctl

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M5 | wb-app | S | WB-003, WB-004, WB-007 | — |

## Summary

Produce `ClickHouse Workbench.app` with Rune's `scripts/mac-app` (ad hoc signed, placeholder icon rendered by the
app itself), and make the app find `clickhousectl` and a usable `PATH` when launched from Finder, the Dock or
Spotlight, where the inherited `PATH` is only `/usr/bin:/bin:/usr/sbin:/sbin`. Add the "no chctl" page with
install instructions and a "Locate…" file dialog.

## Why

M5's demo ([05-roadmap.md](../design/05-roadmap.md)) and [D-09](../design/04-decisions.md) (macOS first). The
installer puts chctl in `~/.local/bin` (`install.sh`), which a Finder-launched app never sees; chctl in turn
needs Docker on `PATH` for local Postgres.

## User stories

- As a colleague, I unzip the app, open it from Finder, and it finds my `clickhousectl` and my servers.
- As a person without chctl, I see how to install it, or point the app at a binary I already have.

## Behaviour

- **Build script** `workbench/scripts/bundle-mac.sh [--install] [--zip]`:
  1. `cargo build --release -p wb-app` (binary `target/release/chwb`).
  2. Render the icon: `chwb --snap target/bundle/icon-1024.png --scene app-icon --size 512x512 --scale 2`, then
     `sips` to the iconset sizes (16…512 @1x/@2x) and `iconutil -c icns` → `target/bundle/AppIcon.icns`.
  3. Find Rune's checkout from `cargo metadata --format-version 1` (the `rune` package's `manifest_path`, two
     directories up) and run its `scripts/mac-app --name "ClickHouse Workbench" --id com.clickhouse.workbench
     --exe chwb --bin target/release/chwb --icon target/bundle/AppIcon.icns`, which stages, ad hoc signs
     (`MAC_APP_SIGN` unset), installs to `~/Applications/ClickHouse Workbench.app`, and waits for Rune's ready
     receipt. Without `--install`, stop after step 2 and print the command.
  4. `--zip`: `ditto -c -k --keepParent` the installed bundle to `target/bundle/ClickHouse-Workbench.zip` and
     print the Gatekeeper note (right-click → Open, or `xattr -dr com.apple.quarantine`).
- **App-side Mac hooks** (`wb-app/src/platform/mac.rs`, no `cfg(target_os)` elsewhere per D-09):
  `rune_mac::launch()` first in `main`, then `rune::prewarm_gpu()` (launch removes an environment variable, so it
  must run before prewarm starts its thread; both skipped or no-ops headless); `AppSpec::size` from
  `rune_mac::saved_size("main")`; `rune_mac::remember_frame("main")` called from `poll` until it returns true;
  `rune_mac::busy(true)` while any job is running so a dev relaunch doesn't cut it (WB-010).
- **Icon placeholder**: scene `app-icon` draws a rounded square in the ClickHouse yellow with the four-bar
  ClickHouse-style mark in near-black, centred; no text. A designer replaces it later.
- **Locating chctl** (extends WB-004's `locate` through `extra_dirs` and `RunnerConfig::base_env`):
  1. `settings.chctl_path`, `$CLICKHOUSECTL`, inherited `PATH` (unchanged order from WB-004).
  2. Login-shell `PATH`: run `$SHELL -l -i -c 'printf "\n__WB_PATH__%s__WB_END__\n" "$PATH"'` (fallback
     `/bin/zsh`) with stdin null, a 3 s timeout, and `TERM=dumb`; take the text between the markers (shell rc
     output before it is ignored). Failure or timeout → skip, logged.
  3. Well-known dirs: `~/.local/bin`, `/opt/homebrew/bin`, `/usr/local/bin`, `~/.cargo/bin`.
  The **child PATH** for every chctl invocation = login-shell PATH (if found) ∪ well-known dirs ∪ inherited PATH,
  de-duplicated in that order; set through `base_env` so `local postgres` finds `docker`. The terminal dock
  (WB-042) should reuse the same resolved PATH.
  This runs in `on_ready` off the UI thread; inventory refresh starts when it resolves (typically < 300 ms).
- **No chctl page** (full window: the root view returns `features::nochctl::page` in place of the shell, keys `nochctl/*`): what was searched (paths list), the install
  command `curl -fsSL https://clickhouse.com/cli | sh` (the root README's install line; also mention
  `npm install -g clickhousectl` and `pip install clickhousectl`), a copy button, "Locate…" (Rune's native file dialog, `native-file-dialog` feature) which validates the
  pick with `--version` and saves `settings.chctl_path` (WB-007), and "Try again". **Too old** shows the found
  version, the minimum, and "Update clickhousectl" (`clickhousectl update --json`, streamed, then re-locate).
- No code signing, notarization, auto-update, DMG or universal binary yet.

## Data and commands

`clickhousectl --version`, `clickhousectl update --json`. Rust surface:

```rust
// wb-app/src/platform/mod.rs
pub struct ResolvedPath { pub path_var: String, pub login_shell: Option<String>, pub searched: Vec<PathBuf> }
pub async fn resolve_path(inherited: &str, home: &Path, shell: Option<&str>) -> ResolvedPath;
pub fn well_known_dirs(home: &Path) -> Vec<PathBuf>;
pub fn parse_marked_path(output: &str) -> Option<String>;
```

## UI

Keys: `nochctl/page`, `nochctl/searched`, `nochctl/install-command`, `nochctl/copy`, `nochctl/locate`,
`nochctl/retry`, `nochctl/update` (plus `nochctl/locate-error`, `nochctl/update-output`, `nochctl/update-status`).
Scenes: `app-icon`, `nochctl-missing`, `nochctl-too-old`, `nochctl-updating`, `nochctl-update-failed`,
`nochctl-broken` (`--version` can't run: FU-13's "Couldn't run clickhousectl" headline).

`--version` runs with the resolved child PATH too (an npm or pip install is a script whose interpreter is only on
the login PATH), so the app does its own version check with WB-004's `parse_version` and `MIN_VERSION`.

## Acceptance criteria

- [ ] Unit tests: `parse_marked_path` with rc noise before and after the markers, missing markers, empty PATH.
- [ ] Unit test: child PATH ordering and de-duplication; `~/.local/bin` present even when the login shell fails.
- [ ] Unit test with a fake `$SHELL` script that sleeps 10 s: `resolve_path` returns within 3.5 s without
      `login_shell`.
- [ ] `--snap` reviewed: `app-icon` at 1024 px is crisp; `nochctl-missing` and `nochctl-too-old`.
- [ ] `rune::Runtime` test: with a locate result of `NotFound`, the app shows `nochctl/page`; a scripted
      `file-dialog` pick of a stub binary printing `clickhousectl 0.5.0` dismisses it and saves `chctl_path`.
- [ ] Scripted check by a person (recorded in `## Log`): `scripts/bundle-mac.sh --install`, quit Terminal, open the
      app from Finder: the inventory shows local servers; `ps eww` on a chctl child shows `~/.local/bin` in PATH.
- [ ] `scripts/bundle-mac.sh --zip` output opens on a second Mac after removing quarantine (person, recorded).

## Out of scope

Signing and notarization, Sparkle-style updates, Linux/Windows packaging, URL scheme handling (`--scheme` is
available in mac-app when the bridge or deep links need it).

## Files

`workbench/scripts/bundle-mac.sh`, `wb-app/src/platform/{mod,mac,tests}.rs`, `wb-app/src/features/nochctl/`,
`wb-app/src/scenes/app_icon.rs`. Registration points: `features/mod.rs` (+3: `nochctl` mod and FEATURE, and
`platform::mac::FEATURE` with the app-level features), `scenes.rs` (+7: `app_icon` mod, `app-icon`, five
`nochctl-*`), `state.rs` (+1), `view.rs` (the `app-icon` and page hooks), `main.rs` (the Mac hooks). `services.rs`
hands its `locate` call to `nochctl::start` and keeps the runner wiring as `attach_runner`; wb-app's tokio gains
the `process` feature.

## Notes

- `scripts/mac-app` requires the app to write Rune's ready receipt within 15 s of launch; Rune writes it after the
  first `on_ready` when `RUNE_READY_DIR` is set, so keep `on_ready` from blocking (PATH probing is async).
- `mac-app` always installs into `~/Applications`; `--bundle` installs an existing bundle. A colleague's copy is
  the zipped installed bundle.
- The locate work extends WB-004's surface (no file ownership change) and relies on WB-007 for `chctl_path`.

## Log

- 2026-11-07 — merged. `scripts/bundle-mac.sh` builds `chwb`, renders the `app-icon` scene to AppIcon.icns and wraps it
  with Rune's mac-app script, ad-hoc signed only (no notarizing); `--zip`, `--install`. `platform/` resolves the login
  shell's PATH (3 s timeout) plus well-known dirs for a Finder launch; mac hooks (saved frame, busy while jobs run).
  `features/nochctl`: not-found / too-old screen with five scenes. Doc drift: launch-before-prewarm order, Files list,
  contract version-check note. Passed round 1.
