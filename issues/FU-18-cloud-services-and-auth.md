# FU-18 — Cloud services, Cloud auth, and local/versions/projects fixes

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M1/M2 | wb-core, wb-app | L | FU-15, FU-12, FU-13 | — |

## Summary

Findings from the post-wave-8 snapshot review of the Cloud scenes (groups 3 and 3b), plus the local server, versions,
projects and shell items from group 1. The two high items:

- A Postgres create never shows the service it created.
- A Cloud `env=prod` tag isn't treated as prod, so the prod service is counted as untagged, and Stop offers no typed
  confirmation.

The rest:

- Dialogs dim only part of the window.
- The create wizard lets the user past the Anywhere acknowledgement and stays editable while creating.
- Start stays available while an outcome is unknown.
- Auth states offer the wrong primary action (Sign in for a missing binary, OAuth for a rejected API key).
- Auth labels differ between the chip popover, the sidebar and Fleet.
- Some local and versions scenes contradict themselves.

Settled conventions (FU-04, FU-05, FU-08, FU-12, FU-13) apply. Nothing here changes a decision or a public type. Not
in scope: ClickHouse yellow for primary buttons, focus, selection and the active tab (`theme/brand.rs`).
"Hibernating" stays `?`. Amber is not a status colour.

Runs in parallel with FU-16, FU-17 and FU-19, so it must not touch:

- **`features/fleet` (FU-17).** That covers the Fleet Cloud card for orgs-failed, spawn-failed, rejected, signed-out,
  stale Postgres and empty Postgres (FU-17 item 11). It also covers the Attention strip: unknown `?` for "Stop etl" and
  "Start events" (FU-17 item 8), the login-required and rejected-key texts, and refresh-failure entries (FU-17
  item 9). Fleet replica grouping and suggestion chips are FU-17 item 10.
- **`features/jobs` (FU-19).** The toast tray covering cards and dock rows, and the Jobs dock "×" tooltip, are FU-19
  items 15 and 23.
- **`features/{activity,commandlog}` (FU-17).** Failure wording in Recent activity is FU-17 item 2.

The labels fixed in item 13 are copied verbatim into FU-17, so both issues land the same strings.

Size L: if it doesn't fit one branch, build Parts A–B and C–D as two branches (one catalogue row, as WB-024 does).


> **Note (2026-11-07):** FU-21 (D-18) changes the sidebar's Cloud section, the active organization and what the
> Map/Fleet/pickers list. Build on FU-21 once it has merged; drop any item here that FU-21 made moot.

## Part A — Cloud services and Postgres

1. **Postgres create shows the new service (high).** In `cloud-pg-password`, the reveal dialog is for `pg-analytics`,
   but `pg-analytics` is in neither the sidebar nor Fleet, and no job runs. After `cloud postgres create` succeeds,
   add the row at once from the create response (state `creating`, shown as provisioning). Then start the
   `pg_job_for` wait job, as the ClickHouse create flow does. Re-snap with the row and the job visible behind the
   dialog. `features/cloud_postgres`. Test (WB-020's `cloud-pg-create-ok`): the reveal dialog, the row, and a job
   that ends done.
2. **A Cloud `env=prod` tag is prod (high).** In `cloud-service-overview-running` and
   `cloud-lifecycle-actions-running`, Overview lists Cloud tags `env=prod team=data` for prod-eu. Yet the sidebar draws
   the inferred dashed "prod?" badge, and Attention counts prod-eu as untagged. Stop is a plain "Stop" with no typed
   confirmation, which WB-019 `cloud-stop-prod` requires.
   Fix:
   - Treat a Cloud `env` tag as a confirmed tag: solid badge, and `SafetyPolicy` sees prod.
   - Route Stop, Scale… and Delete… on prod targets through the typed-name confirm, and label it "Stop…".

   `features/env_tags` (suggestion and resolution), `wb-core` env-tag resolution if that's where it lives, and
   `features/cloud_lifecycle`. Tests:
   - prod-eu resolves as prod;
   - Stop on prod-eu opens the typed confirm and runs nothing until the name is typed.

   FU-17's Attention count follows through the shared helper.
3. **One full-window scrim (medium).** `cloud-create-password`, `cloud-pg-password`, `cloud-reset-password`,
   `cloud-delete-confirm` and `cloud-pg-delete` dim only the main pane: the sidebar and inspector stay bright and
   look interactive. Every modal uses FU-12 item 9's scrim over the whole window except the dialog. Long dialogs
   (`cloud-pg-create-error`, footer at about 1190 of 1250) scroll their body and keep the footer pinned.
   `widgets/modal.rs` and its callers in the Cloud features. Runtime test: for each scene, the scrim rect equals the
   window rect, and the dialog footer lies inside the window.
4. **Anywhere needs the acknowledgement (medium).** In `cloud-create-network-anywhere`, with the box unticked, Next is
   enabled and Review can be clicked. Disable Next and the Options/Review tabs until the box is ticked, as FU-08
   item 16 did for Postgres. Show the red hint only after a Next attempt. `features/cloud_create`. Test.
5. **No second start while the outcome is unknown (medium).** In `cloud-job-unknown`, the inspector offers an enabled
   Start while the start job reads "Unknown — re-check". Disable the target's lifecycle actions, with the tooltip
   "Re-check first", until the job is re-checked. Re-check is then the only action. `features/cloud_lifecycle`. Test.
   The Attention glyph is FU-17 item 8.
6. **Awaking is shown (medium).** `cloud-service-awaking` renders the same as `cloud-service-overview-idle`: an "idle"
   badge, Wake still offered, no transition glyph. Drive the scene's awaking state, show "awaking" in the header
   badge and inspector, and disable Wake while it runs. `features/cloud_lifecycle` and its scene. Test.
7. **Size defaults within the limit (medium).** In `cloud-create-size-profiles`, Max memory defaults to 128 while the
   hint says "up to 120 GB". Default inside the limit (or to the server default), say "GiB" in the hint, and warn
   "may be rejected on unpaid organizations" above it. `features/cloud_create`. Test.
8. **Create error envelope (medium).** `cloud-create-error` shows the raw "API error (400 Bad Request): A service named
   analytics-staging already exists…". Use the shared error envelope: short message, Details with the raw text, and
   a copy command. For a name conflict, mark the Name field and offer "Edit name" (jumps to Basics).
   `features/cloud_create`. Test.
9. **Wizard locked while creating (medium).** In `cloud-create-creating`, Back, the step tabs and ✕ stay enabled while
   the button reads "Creating…". Disable them while `create` is in flight. Test.
10. **Postgres can be created from empty (medium).** In `cloud-pg-empty`, neither the sidebar nor anything else offers
    "Create Postgres…". Add "+ Create Postgres…" beside "+ Create service" in the sidebar, and a quiet "No Postgres
    services" line. In `cloud-services-empty`, "Create a service" opens the wizard, so label it "Create a service…".
    `features/{cloud_services,cloud_postgres}`. The Fleet card side is FU-17 item 11.
11. **Stale lists say when they last worked (low).** The `cloud-services-stale` inspector says "The last service list
    failed: transport / Showing what it listed just now", and `local-servers-error` says "Showing what it listed just
    now (io_error)". Say "Showing the last successful list (from HH:MM)", with a human message and Details instead of
    the raw code. `features/{cloud_services,local_servers}/inspector.rs`.

## Part B — Cloud auth

12. **Spawn failure offers what can work (medium).** In `cloud-auth-spawn-failed` and
    `cloud-auth-spawn-failed-popover`, the failure is "could not start clickhousectl: No such file or directory", yet
    the primary action is "Sign in to Cloud". On spawn_failed, make Retry primary with Locate… (the nochctl page's
    action), and hide Sign in, Use API key… and the login command cards. Use the nochctl page's wording, "Couldn't
    run clickhousectl". `features/cloud_auth/{section,chip}.rs`. Test. The Fleet card side is FU-17 item 11.
13. **One set of auth labels (medium).**
    - The popover reads "Sign in" / "Use API key"; the sidebar and Fleet read "Sign in to Cloud" / "Use API key…".
      Use "Sign in to Cloud" and "Use API key…" everywhere, with "…" on any button that opens a dialog.
    - Use the signed-out heading "Not signed in to ClickHouse Cloud" and the rejected heading "Cloud needs you to
      sign in again".
    - In `cloud-auth-checking`, the popover shows a disabled "Checking..." button under "Checking credentials...".
      Use one spinner line with "Checking credentials…".

    `features/cloud_auth`. Test: the popover and sidebar buttons carry the same labels in `cloud-auth-signed-out`.
14. **Orgs failure uses the envelope (medium).** In `cloud-auth-orgs-failed`, the sidebar shows only "network_error".
    Use the shared error envelope (message, Details, Retry). `features/cloud_services`. Test. The Fleet card is
    FU-17 item 11.
15. **Rejected API key: fix the key (medium).** In `cloud-auth-rejected`, the failure is "401 … invalid API key or
    secret", yet the primary action is "Sign in" (OAuth, read-only). When the rejected credential was an API key,
    make "Use API key…" primary in the sidebar card and the popover, and put the raw message in Details.
    `features/cloud_auth`. Test. The Attention row and Fleet heading are FU-17 items 9 and 11.
16. **Credential source is visible (medium).** `cloud-auth-api-key` and `cloud-auth-env` render identically. Show the
    source ("API key (saved)" / "API key (environment)" / "OAuth") in the chip popover or sidebar card, and open the
    popover in both scenes. `features/cloud_auth`. Test.
17. **Schema inline error readable (medium).** In `schema-error` and `schema-error-notice`, the inline row cuts the
    cause to "ACCESS_DENI…" beside Details and Retry. Show a short label ("No access (497)") or wrap to a second
    line. `features/schema`. Runtime test: in `schema-error`, the label is unclipped inside the side pane's rect.

## Part C — local, versions, projects

18. **dotenv scene agrees with itself (medium).** In `local-dotenv-not-running`, the sidebar, Fleet and inspector show
    dev running (PID 5252, :8124), while the dialog says "Server 'dev' is not running". Make the scenario list dev as
    stopped (or use another server). `fixtures/scenarios/local-dotenv-not-running.toml`, `features/local_lifecycle`
    scene.
19. **Install shows success (medium).** `versions-install-ok` is byte-identical to `versions-populated`. Drive the
    install to completion in the scene: 26.10 shows "installed", the toast says "Installed 26.10", and the build
    count updates. `features/versions` scene and `fixtures/scenarios/versions-install-ok.toml`. Test.
20. **Removing the default when servers use it (medium).** In `versions-remove-default`, 26.9.1.1312 is used by the
    running `default · /fixture/acme`, but the dialog only talks about clearing the default. Show the same "Servers
    are running this version" block and "Stop them and remove" action as `versions-remove-in-use`.
    `features/versions/remove.rs`. Test.
21. **Local server menu fits (medium).** In `local-servers-menu`, "Stop all on this mac…" and "Start Postgres insta…"
    are ellipsized. Size the menu to its longest item, or shorten the labels to "Stop all on this Mac…" and "Start
    Postgres…". Order the items like the inspector's actions (FU-12 item 11). `features/local_servers/actions.rs`.
    Runtime test: every item's label is unclipped inside the menu rect.
22. **Versions and projects wording (low).**
    - `versions-none-installed`: "No default version" is amber; use neutral text. The CTA "Use stable" becomes "Use
      latest" (project convention). The fixture's sidebar shows `default 26.9` running with 0 builds installed;
      make them agree.
    - `projects-three-open-with-recents`: the "missing" label is amber; use the faint/red status treatment.

    `features/{versions,projects}`.
23. **Docker-down Postgres rows distinguishable (low).** In `local-pg-docker-down`, the two rows read "default ·
    Docker? · PG · dev?" twice. Keep the last-known version or port in the detail. `features/local_postgres`.
24. **projects-none buttons grouped (low).** The three CTAs sit far left, centre and right, and the command card sits
    under only one of them. Centre them as one group, or give each its command. `features/projects`. (Correction:
    that empty state is the Fleet's first-run card, `features/fleet/empty.rs`, which FU-17 owns, so it moves there.)
25. **Dock bar shortcut legible (low).** In every collapsed-dock scene, the bottom-right "⌃`" hint now reads as a bare
    "^" beside a tilted tick that looks like a broken icon. Keep FU-11 item 15's faint text, not the old filled
    keycaps, but render the backtick so it reads (mono font, or "Ctrl+`"). `shell/dock.rs`. The palette's shortcut
    column uses the same formatter; FU-19 item 21 covers only the palette's layout.

## Part D — Cloud low items

26. **nochctl pages (low).**
    - `nochctl-broken`: replace "--version printed no clickhousectl version" with "/usr/local/bin/clickhousectl ran
      but didn't print a version", and add Details with the output tail.
    - `nochctl-too-old`: collapse the "Searched" list once a binary was found.
    - `nochctl-update-failed`: add Details and Retry, per the shared envelope.

    `features/nochctl`.
27. **Create review (low).**
    - `cloud-create-review`, `-creating`, `-readonly`: the Review step cuts the create command at "--num…". Wrap it
      or add expand, since Review is where the user checks what will run. Replace "server-default memory" with
      "memory: Cloud default".
    - `cloud-create-size-profiles`: anchor the Profile dropdown to the field's left edge at the field's width (it
      covers the hint).
28. **Endpoints and inspector (low).**
    - `cloud-service-overview-idle`/`-awaking`: the endpoint rows have two or three unlabeled copy icons. Give each a
      tooltip (host / URL / user).
    - `cloud-create-job-provisioning`: the inspector HTTPS endpoint is cut with no copy button.
    - Pick one size format for both the Fleet rows and the inspector: "3 × 8–16 GiB" or "3 replicas · 8–16 GiB".
29. **Row menus (low).**
    - `cloud-lifecycle-actions-running`: add a separator before Stop / Reset password… / Delete….
    - `cloud-lifecycle-readonly`: the menu gives the reason but no "Use API key…" item, which the inspector has. Add it.
    - `cloud-lifecycle-actions-stopped`: open the menu in the scene so the stopped-state menu is snapped.
30. **Postgres read-only header (low).** In `cloud-pg-readonly`, the header greys out Restart…, Reset password… and
    Delete… with no reason. Add the line "Needs an API key — OAuth is read-only · Use API key…" under the header
    actions (FU-08 item 4).
31. **Postgres overview (low).**
    - `cloud-pg-overview-loading`: select the target as soon as its page opens. The inspector shows "Nothing
      selected" and the row isn't highlighted.
    - Pick one header-actions behaviour while loading, matching `cloud-service-overview-loading`.
    - `cloud-pg-overview`: show Storage in GiB, drop the Status card's repeated "State running", and add a Replicas
      row listing pg-prod-replica.
32. **Postgres create layout (low).** In `cloud-pg-create`:
    - Nest the access-rule rows under "Only these rules", not "Block public access".
    - Give the rule fields column labels (Source / Ports / Description).
    - Make Region a select, as in the ClickHouse wizard.
    - Make Cancel a bordered button, as in the wizard.
33. **Reset password wording (low).** `cloud-reset-password` copies the create dialog word for word. Say that the old
    password no longer works. When a keychain entry exists, label the button "Replace keychain entry".
34. **One Postgres marker (low).** In `cloud-pg-rows`, `cloud-pg-delete`, `cloud-pg-stale` and `cloud-pg-replica`,
    pg-new and pg-odd get a "PG" badge, while pg-prod and pg-prod-replica show only "pg17". Show the PG badge on every
    Postgres row (version as detail when known). `features/cloud_postgres` rows. Fleet follows through its row data.
35. **Read replicas under their org (low).** In `cloud-job-waking`, `cloud-pg-rows` and `cloud-pg-delete`, the sidebar
    "Read replicas 1" header sits at section-header level. Indent it and its rows under "Cloud · Acme Example".
    `features/{cloud_services,cloud_postgres}` sidebar. Fleet's grouping is FU-17 item 10.

## Acceptance criteria

- [ ] Items 1 and 2: their tests, run against `cloud-pg-password` / `cloud-pg-create-ok` and
      `cloud-lifecycle-actions-running` / `cloud-stop-prod`.
- [ ] Item 3: the scrim-equals-window and footer-inside-window runtime test over the five listed scenes and
      `cloud-pg-create-error`, at 1280×800.
- [ ] Items 4–10 and 12–21: each has its named test, on the named scene.
- [ ] Items 11 and 22–35: before/after PNGs looked at.
- [ ] `scripts/check.sh` green.

## Files

`features/{cloud_auth,cloud_services,cloud_create,cloud_lifecycle,cloud_postgres,env_tags,local_servers,
local_lifecycle,local_postgres,versions,projects,nochctl,schema}`, `widgets/modal.rs`, `shell/dock.rs`, `wb-core`
env-tag resolution (item 2 only), and `fixtures/scenarios/{local-dotenv-not-running,versions-install-ok,
versions-basic,cloud-service-awaking,cloud-pg-create-ok}.toml` plus new `fixtures/chctl/` files. Not
`features/fleet`, `features/activity` or `features/commandlog` (FU-17), and not `features/jobs` (FU-19).

## Log

- 2026-11-08 — merged. High: a Postgres create shows the new row and its wait job; a Cloud env/environment/stage tag
  is a confirmed tag (wb-core `cloud_tag`; a stored app tag still wins), so prod services get the prod badge and
  Stop/Scale/Delete go through the typed-name confirm. Mediums 3–21 and lows done (create wizard gates, size
  defaults, error envelopes, awaking state, stale notes, auth labels and actions, credential source, install
  completes, remove-default block, local menu). Item 35 verified as done by FU-21. Not done: item 24 (lives in
  fleet/empty.rs, FU-17's), item 27 dropdown width (rune-kit Select). Passed round 1.
