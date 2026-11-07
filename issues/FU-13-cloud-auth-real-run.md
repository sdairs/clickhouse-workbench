# FU-13 — Cloud auth in a real run: missing home dir, silent spawn failures, external logins

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M1 | wb-app | S | WB-016, WB-017 | — |

## Summary

Found by the user running the real app (`CLICKHOUSECTL=<main build>`, fresh `WB_HOME`, no project open). Every Cloud
invocation (`cloud auth status`, `cloud org list`) ended `spawn_failed` in `commands.jsonl`, because their cwd
`$WB_HOME/home` did not exist: `cloud_auth::follow_project` only creates it under some conditions (real backend with
`bin: Some`, and only when the cwd changes), and the first checks run before or without that. The UI showed no
error, so there was no signed-out state and no visible Sign in; a `cloud auth login` run in a terminal was never
noticed. With the directory created by hand, both commands run.

Separate, environmental (no code change, but the UI must handle it well): a login saved by released clickhousectl
0.5.1 is unusable by a `main` build (PR 1082). `cloud auth status --json` then returns OAuth "Login required" with
`oauth_warning` set, and Cloud commands exit 4 `auth_required`.

## Fixes

1. **The Cloud cwd always exists before use.** Create `$WB_HOME/home` (or `~/.clickhouse/workbench/home`) once at
   startup, and in whatever function hands out the Cloud cwd for a real run, before any Cloud invocation is spawned.
   Covers the scheduler's org/service refresh, auth status, login, logout and one-off invocations.
2. **A spawn failure is visible.** When a Cloud invocation can't start (missing binary, bad cwd, permission), the
   auth chip and the sidebar Cloud section say so ("Couldn't run clickhousectl" + the reason in details + Retry),
   using the shared error envelope, instead of staying silent. Same for the inventory refresh row.
3. **Sign in is always reachable.** Whenever status is not "signed in" (signed out, login required, unknown, error),
   the sidebar Cloud section shows a **Sign in to Cloud** button that starts the OAuth device flow (`cloud auth login
   --json`, WB-016's dialog), with "Use API key…" beside it. The `oauth_warning` text ("Saved OAuth login can't be
   used…") is shown in the section when present.
4. **Logins outside the app are noticed.** Re-check `cloud auth status` on window focus whenever the last check was
   not "signed in" (keep the 5-minute rule only while signed in), and when `~/.clickhouse/tokens.json` or
   `.clickhouse/credentials.json` in the Cloud cwd changes (mtime check on poll is enough; no new dependency). When
   the state turns usable, resume Cloud and refresh orgs and services.

## Acceptance criteria

- [ ] Runtime test: a fresh `WB_HOME` with no `home/` and a real-style backend → the directory exists before the first
      Cloud spawn, and no invocation fails with a cwd error.
- [ ] Runtime test: a spawn failure shows the error state with Retry in the sidebar Cloud section and the chip.
- [ ] Runtime test: status "Login required" with `oauth_warning` shows the warning and a Sign in button that starts
      the OAuth dialog.
- [ ] Runtime test: tokens file mtime changes (or focus while signed out) → status re-checked → Cloud resumes.
- [ ] New scenes for items 2 and 3, PNGs looked at. `scripts/check.sh` green.
- [ ] Manual check by the orchestrator: launch the real binary against a fresh `WB_HOME` with the `main` clickhousectl
      and confirm `commands.jsonl` shows `cloud auth status` with outcome `ok` (no `spawn_failed`).

## Files

`features/cloud_auth` (mod.rs, status.rs, chip.rs, state.rs, scenes), `features/cloud_services` (sidebar section),
the inventory refresh hook if it owns the cwd, `wb-chctl` only if the spawn error needs a clearer variant.

## Log

## Log


- 2026-11-07 — merged. Found by the user running the real app: every Cloud invocation was `spawn_failed` because
  `$WB_HOME/home` didn't exist, and the UI stayed silent. Landed: `status::app_cloud_cwd` creates the Cloud cwd before
  handing it out in a real run (old conditional creation in `follow_project` removed); spawn failures show "Couldn't
  run clickhousectl" with details and Retry in the chip, popover and sidebar; new `section.rs` panel with Sign in to
  Cloud / Use API key… and chctl's `oauth_warning` whenever Cloud isn't usable; re-check on focus when not signed in
  and when `tokens.json`/`credentials.json` mtimes change, resuming Cloud on a usable answer. Five runtime tests,
  three scenes. Manual check: chwb + main clickhousectl + fresh WB_HOME → `cloud auth status` ok, no spawn_failed.
  Passed round 1.
