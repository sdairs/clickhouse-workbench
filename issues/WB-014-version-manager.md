# WB-014 — Version manager: installed, available, install, use, remove

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M1 | wb-app | M | WB-010 | WB-051 |

## Summary

A "Versions" page for the ClickHouse binaries clickhousectl manages in `~/.clickhouse/versions/`: which version
is the default, which are installed and which running servers use them, which minor versions are downloadable,
and actions to install, set as default (`use`) and remove — each a Job that shows its command.

## Why

The Builder pins versions to match production and keeps several installed for testing. Today that is
`local list`, `local list --remote`, `local install`, `local use` and `local remove` with exact version strings;
the page makes the current state visible and stops the common mistakes (removing the default or an in-use build).

## User stories

- As a Builder, I see that 26.9.1.1312 is the default and that `default` in `~/acme` runs on it.
- As a Builder, I install 26.10 from the available list and watch the job until it finishes.
- As a Builder, I try to remove a version a server is running on and am told which server, with an explicit
  "force" path that says it will stop that server.

## Behaviour

- **Opening**: palette action `versions.open`, the toolbar settings menu, and the "Change…" link in WB-013's
  version field open one "Versions" tab (singleton; re-focus if open).
- **Header**: "Default: 26.9 (26.9.1.1312)" from `local which --json` and its `binary_path` (abbreviated to
  `~/.clickhouse/versions/…`). When `local which` fails with `version_selection_required` or
  `version_not_installed`: "No default version" plus "Use stable" (runs `local use stable`).
- **Installed** table (`local list --json` `versions[]`): Version (exact string, as `local remove` needs it),
  Default (badge), In use by (running servers whose `version` equals this exact string, from WB-012's global
  source and open projects' lists: "default · ~/acme"), Actions: Use, Reinstall (`--force`), Remove.
- **Available** table (`local list --remote --json` `versions[]`: minor `version`, `installed` bool), fetched
  when the page opens and on Refresh, cached 10 min. Three channel rows above it: `latest` (rolling master
  build, checked remotely on each install/use/start), `stable`, `lts`, each with Install and Use. An "Install
  exact version…" field accepts `25.12.9.61`-style strings. If the remote fetch fails (`network_error`,
  `version_unavailable`, timeout) the Available table shows the envelope `message` and Retry; Installed still works.
- **Install job** "Install 26.10": `local install <v> --json` → `{ version, set_as_default }`. Timeout 15 min.
  Progress is an indeterminate spinner with elapsed time: chctl hides its progress bar in JSON mode and has no
  machine-readable progress (CHG-06). Result toast "Installed 26.10.x.y" (+ "set as default" when the first
  install becomes the default). `version_already_installed` is an info toast, not a failure.
- **Use job**: `local use <v> --json` → `{ version }`, with a checkbox in a small popover "Update
  ~/.local/bin/clickhouse symlink" (on by default; off adds `--no-global`). `use` installs a missing version
  first, so the timeout is 15 min when the version is not installed, else 60 s. Explains in the popover that
  running servers keep their version; new starts without `--version` use the new default.
- **Remove**: confirmation `Dialog` "Remove 26.8.1.1760?" with "The exact build may not be re-downloadable."
  Runs `local remove <v> --json` → `{ version, was_default }`. Guards come from chctl, not app logic:

| Code | Shown as |
| --- | --- |
| `version_is_default` | "This is the default version." + "Choose another default" (focuses Installed) + "Remove anyway" (adds `--force`; says it clears the default and the `~/.local/bin/clickhouse` symlink) |
| `server_running` | "Servers are running this version:" + the list from "In use by" + "Stop them and remove" (adds `--force`; says servers in other projects are stopped too) |
| `invalid_version` | Inline (only for typed input) |

  The app may pre-disable nothing: chctl is the authority, the dialog just reacts. It does show the "In use by"
  list before the first attempt so the person is not surprised.
- **Refresh**: Installed and default are re-read on page open, window focus, and after any install/use/remove
  job (including jobs started from WB-013). No timer polling (versions change only through chctl).
- **Disk usage**: not shown. No clickhousectl command reports the size of an installed version, and the app
  does not read `~/.clickhouse/versions/` itself. Recorded as a gap in Notes.

## Data and commands

- `local which --json` → `{ version, binary_path }`.
- `local list --json` → `{ versions: [{ version, default }] }` (exact strings, newest first).
- `local list --remote --json` → `{ versions: [{ version /* minor, e.g. "26.10" */, installed }] }`.
- `local install <V> [--force] --json` → `{ version, set_as_default }`.
- `local use <V> [--no-global] --json` → `{ version }`.
- `local remove <V> [--force] --json` → `{ version, was_default }`.
- All are global (no project cwd needed); run with cwd = active project or the app home. Mark install, use and
  remove `mutating: true`.
- Models: `wb-chctl/src/models/local_versions.rs` — `Which`, `InstalledVersions`, `InstalledVersion`,
  `AvailableVersions`, `AvailableVersion`, `InstallOutcome`, `UseOutcome`, `RemoveOutcome`.
- `pub fn in_use_by(version: &str, inventory: &InventoryStore) -> Vec<TargetId>` — exact string match on
  running local ClickHouse targets' version.
- `pub fn short_version(exact: &str) -> &str` — `26.9.1.1312` → `26.9` (shared with WB-012).

## UI

- A main tab: `TabSpec { kind: "versions", singleton: true, .. }` in this feature's `Feature.tabs` (WB-003). Two
  `rune_kit::Table`s with `TableColumn`s (Version flex, Default fixed, In use by flex, Actions fixed),
  `Badge` for Default and channel names, `Button` (small) per action, `Popover` for Use options, `Dialog` for
  Remove, `Spinner` in rows with a running job, `TextInput` for exact install.
- Keys: `versions/tab`, `versions/default`, `versions/installed`, `versions/installed/<version>`,
  `versions/installed/<version>/use`, `/reinstall`, `/remove`; `versions/available`, `versions/available/<minor>`,
  `versions/available/<minor>/install`; `versions/channel/<latest|stable|lts>/install`, `/use`;
  `versions/install-exact`, `versions/remove-dialog`, `versions/remove-dialog/force`, `versions/remote-error`.
- Scenes: `versions-populated`, `versions-none-installed`, `versions-installing`, `versions-remote-offline`,
  `versions-remove-default`, `versions-remove-in-use`.

## Acceptance criteria

- [ ] Fixtures `local-which.json`, `local-list.json` (WB-005), `local-list-remote.json`, `local-install.json`,
      `local-use.json`, `local-remove.json` (captured on a dev machine, paths replaced with `/fixture/...`)
      decode — unit test per model.
- [ ] `short_version` and `in_use_by` behave as specified, including no match on a prefix
      (`26.9.1.585` ≠ `26.9.1.5`) — unit tests.
- [ ] Scenario `versions-basic`: Installed shows the default badge on the `default: true` row and "default ·
      /fixture/acme" in In use by — `--tree` assertion on `versions/installed/26.9.1.1312`.
- [ ] Scenario `versions-install-ok`: Install on `26.10` runs `local install 26.10 --json`, the row shows a
      spinner while the job runs, and Installed is re-read afterwards — scripted walkthrough with marks.
- [ ] Scenario `versions-remove-in-use`: a `server_running` envelope opens the in-use explanation, and only the
      explicit "Stop them and remove" issues `local remove <v> --force --json` — `rune::Runtime` test on recorded argv.
- [ ] Scenario `versions-remove-default`: `version_is_default` offers "Remove anyway"; no `--force` call happens
      without it — `rune::Runtime` test.
- [ ] Scenario `versions-remote-error`: a `network_error` on `local list --remote` shows `versions/remote-error`
      while the Installed table still renders — `--tree` assertion.
- [ ] Unchecking the symlink option adds `--no-global` to `local use` — unit test on argv.
- [ ] A job started from WB-013's Start (install step) triggers this page's re-read when it finishes —
      `rune::Runtime` test.
- [ ] Scenes reviewed — `--snap`.

## Out of scope

- Postgres image pulls (`local install postgres@18`) — WB-015 uses them implicitly through `postgres start`.
- Showing build dates or changelogs. Choosing versions inside the Start dialog (WB-013 reuses this issue's models).

## Files

- `workbench/crates/wb-app/src/features/versions/` (new): `mod.rs`, `page.rs`, `jobs.rs`, `remove.rs`, `scenes.rs`,
  `reads.rs` (the page's reads on the jobs driver), `use_popover.rs`, `tests.rs`; `wb-app/tests/versions.rs` and
  `tests/scripts/versions-install-ok.json`.
- `workbench/crates/wb-chctl/src/models/local_versions.rs` (new) + one line in `models/mod.rs`.
- Fixtures (new, under `fixtures/chctl/`): `local-list-remote.json`, `local-install.json`, `local-use.json`,
  `local-remove.json`, `local-list.after-install.json`, `errors/version-is-default.stderr`,
  `errors/server-running.version.stderr`, `errors/network-error.stderr`, `errors/version-selection-required.stderr`,
  `local-list.empty.json`, `local-clickhouse-list-global.versions.json`.
- Scenarios (new): `versions-basic`, `versions-install-ok`, `versions-remove-in-use`, `versions-remove-default`,
  `versions-remote-error`.
- Registration lines: `features/mod.rs`, `actions.rs`, `scenes.rs`.

## Notes

- Gap (not yet a CHG): no command reports installed size or which channel (`stable`/`lts`) a minor belongs to.
  `local list --remote` returns minors only. Candidate addition to CHG-06 or a new CHG.
- The CHG-06 dependency is why progress is indeterminate. If CHG-06 lands, parse its JSON-lines progress from
  `ChctlRunner::stream_lines` here and in WB-013's install step.
- `local remove --force` stops servers in every project. The force confirmation must say so in plain words.

## Log


- 2026-11-06 — merged. Landed: `local_versions` models, a read-only-captured `local-list-remote.json` and hand-written
  install/use/remove outputs and refusal envelopes; the Versions tab (default header, Installed table with default
  badge, "In use by" and Use / Reinstall / Remove, channel rows, install-exact field, Available table, remote-error
  state with Retry), install/use/remove as WB-010 jobs with a spinner (CHG-06 fallback), the `--no-global` checkbox, a
  remove dialog driven by chctl's `version_is_default` / `server_running` guards (only its buttons add `--force`),
  precise toasts, event-driven refresh (no timer), `versions.open` in the palette, five scenarios and seven scenes.
  No real version was installed or removed. Doc fixes: 03 output-shape rows for `local which/list/install/use/remove`.
- 2026-11-06 — merge fix: the first post-merge check failed (`opening_reads_the_three_lists_once_and_shows_the_default`,
  no re-read on focus) because the orchestrator's merge tooling had sorted `FEATURES` ignoring the `crate::` prefix,
  which moved `services` (it syncs visibility each frame) ahead of `versions`. Restored the convention — feature
  modules sorted, then `crate::persist`, `crate::services` last — and documented it in `features/mod.rs`.
