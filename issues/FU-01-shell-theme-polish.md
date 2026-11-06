# FU-01 — Shell and theme-gallery polish (review of waves 1–2)

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M0 | wb-app | S | WB-002, WB-003 | — |

## Summary

Small visual fixes found by the post-wave snapshot review after waves 1–2 (all 7 scenes in `target/snaps/all`).
Nothing here changes behaviour, a decision or a public type.

## Fixes

Fix next wave:

1. `theme-gallery`: the box-drawing sample's header row overlaps its text ("h" and "count()" sit on the top rule).
   Owner: `scenes/theme_gallery.rs` (or the mono line height if that is the cause; keep WB-041-B's grid in mind).
2. `theme-gallery`: the sample command `clickhousectl local server list --json` does not exist; use
   `clickhousectl local clickhouse list --json`.
3. `shell-empty` / `empty`: the three empty states (sidebar, main, inspector) sit at different heights and the sidebar's
   title is grey while main's is white. Use one empty-state component and one vertical rule (centre in the pane body
   below its header) everywhere. Owner: `shell/mod.rs`, `shell/inspector.rs`.
4. All shell scenes: the dock row's ⌃\` keybind chips are much smaller than the ⌘K chips; the backtick is a speck.
   Size them like the main empty state's chips. Owner: `shell/dock.rs`.

Nits (do them if cheap):

5. `shell-inspector`: demo data offers `local clickhouse start prod-eu` for a running "prod" target that is shown as
   local. Make the demo row and its command agree (Cloud prod target with a `cloud service get` command, or a stopped
   local one with `start`). Owner: the demo inspector data.
6. `shell-inspector`: command cards wrap mid-command at the default inspector width; truncate with a tooltip or widen
   the default a little. Owner: `shell/inspector.rs`.
7. Sidebar-toggle icon at x≈135 vs sidebar content at x≈25: if that is traffic-light space it is fine; otherwise align.
   Owner: `shell/toolbar.rs`.
8. Pane headers: inspector "INSPECTOR" (uppercase grey) vs sidebar "Demo · acme 3" (mixed case). Pick one style.

## Acceptance criteria

- [ ] Each fix above done (or, for a nit, a one-line reason in the Log why not), checked by `--snap` review of the
      affected scenes against `theme-gallery.png` and each other.
- [ ] Existing `--tree`/Runtime tests still pass; no key changes.

## Files

`wb-app/src/scenes/theme_gallery.rs`, `wb-app/src/shell/{mod,inspector,dock,toolbar,tabs}.rs` (`tabs.rs` holds the main
pane's empty state), demo inspector data (`features/demo/mod.rs`, and its copy assertion in `shell/tests.rs`).

## Log


- 2026-11-06 — merged. Fixes 1–4 done: theme-gallery box sample is a joined table; its command is
  `local clickhouse list --json`; one shared empty-state component, all three centred below a 36 pt header band (titles
  at the same y in `--tree`); dock ⌃\` chips sized like Keybind's. Nits: 5 done (demo inspector rows and commands
  agree: Cloud targets use `cloud service list/get`, local-dev offers `stop`); 6 done (one-line command cards cut with
  "…" and a tooltip, copy copies all); 7 not changed — the sidebar toggle sits in the traffic-light inset, where
  rune-kit's SplitView docs put it; 8 done (uppercase pane headers INVENTORY / INSPECTOR). Before/after snaps
  reviewed. Left: no automated test pins the equal empty-state heights.
