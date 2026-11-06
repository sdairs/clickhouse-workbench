# FU-04 — Visual consistency after waves 3–4

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M1 | wb-app | S | FU-01, WB-008, WB-010, WB-011, WB-014, WB-016, WB-022, WB-025 | — |

## Summary

Fixes from the post-wave snapshot review of all 68 scenes after waves 3–4. Visual and wording only; no behaviour,
decision or public type changes. Reference: `theme-gallery.png` (WB-002), the 02-ux status vocabulary, and FU-01's
shell conventions (uppercase pane headers, one shared empty-state component, one-line command cards).

## Fixes

Fix this wave:

1. **Yellow is not a status colour.** The sidebar's "active" project badge and the versions "default" badge are solid
   yellow; WB-002 reserves yellow for the primary action, focus and selection. Use a neutral or outline badge.
   Owners: `features/projects`, `features/versions`.
2. **Status vocabulary.** "running" is green ● in 02-ux; amber ◐ means a transition. A running query statement
   (`query-running`) and a running job (`jobs-running`) show "running" in amber: say "in progress" (or the step's verb)
   with the amber spinner, or keep "running" with green. The amber "Query API" route chip (`query-api-route`) reads as
   a status: make it a neutral chip. Owners: `features/query`, `features/jobs`.
3. **One empty state.** `commandlog-empty`, `jobs-empty`, `terminal-empty`, `env-tags-empty`, `versions-none-installed`
   use a smaller grey title; use FU-01's shared empty-state component (white title, muted detail, centred). Owners: the
   dock panes, `features/env_tags`, `features/versions`.
4. **One command card.** Use the inspector's one-line card (cut with "…", tooltip, copy icon) in the Cloud auth popover
   and its offline/checking states, the command-log inspector and the env-tags typed-confirm dialog, which wrap
   `--json` and use a text "Copy" button. Owners: `features/cloud_auth`, `features/commandlog`, `features/env_tags`.
5. **Toast overlap.** In `jobs-toasts` the "+N more" chip sits on the inspector's empty-state title; keep the stack
   clear of pane content. Owner: the toast stack (`features/jobs/toasts.rs`).
6. **Clipped content.** The inspector cuts fields off with no scroll ("Invocation id" in `commandlog-populated`,
   "Steps" in `jobs-finished`): make the inspector body scroll. The versions Available list shows a half row: size it
   to whole rows or let it scroll with a visible edge. Owners: `shell/inspector.rs`, `features/versions`.

Nits (do them if cheap; say why not in the Log otherwise):

7. `jobs-finished` error hints: flags and commands in mono, no break inside `--tcp-port`. `cloud-auth-key-dialog-error`
   says "not saved" twice.
8. Cloud status chip: give it a status dot (02-ux vocabulary); "read-only · offline" and "sign in again" should be the
   same chip with different status, not plain text vs a red chip.
9. `env-tags-confirm-typed`: the placeholder is the exact required text, so the field looks filled; use a neutral
   placeholder ("Type the name to confirm") and actually type a partial name in the scene.
10. Versions dialogs: same title/subtitle spacing as the env and Cloud dialogs; don't break a path mid-segment.
11. The ⌃\` keybind chip in the palette's "Toggle dock" row is still a speck (FU-01 fixed only the dock row): reuse the
    same chip.
12. One fixture project root across scenes (`/home/user/acme` vs `/fixture/acme`).

Noted elsewhere, not here: no scene shows the prod editor's red top edge and read-only chip — that is WB-049's scene
(and the yellow rule under the query toolbar must not be mistaken for it). Signed-in Cloud scenes have no Cloud sidebar
section yet — that is WB-017.

## Acceptance criteria

- [ ] Fixes 1–6 done, checked by `--snap` review of every affected scene against `theme-gallery.png` and its neighbours.
- [ ] Each nit done or given a one-line reason in the Log.
- [ ] Existing `--tree`/Runtime tests pass; no element keys change (if one must, update its tests in the same commit).

## Files

The owners named above; `shell/mod.rs` (shared empty state and command card, if they need a small public helper).

## Log


- 2026-11-06 — merged. Fixes 1–6: no yellow status badges (outline "active", neutral "default"); "in progress" with
  the amber glyph for running statements and jobs, neutral Query API chip; the shared empty state in the command
  log, jobs, env tags, versions and (wave 5) bridge; new `shell::command_card` / `no_break` used by the inspector,
  Cloud auth popover, command-log inspector and typed confirm; the toast stack sits on one opaque tray with a
  full-width "+N more" card (Runtime test with a mutation check); the inspector's cut edge fades (test that it
  scrolls) and the versions Available list shows whole rows. Nits 7–12 all done; one fixture root, `/fixture/acme`,
  for every scene (unit tests and captured chctl fixtures keep `/home/user/acme`). No key changed; new keys
  `toast/more-card`, `commandlog/inspector/copy-command`, `env_tags/confirm/command/<i>`. Verifier round 1 (pane
  text visible between toasts) fixed; passed round 2. Seen twice under parallel load: wb-chctl
  `runner::concurrency_is_limited` timing flake (FU-06).
  Merge-time fix (orchestrator): rebased over WB-027's `pub(super) fn behind` in `query/scenes.rs` (kept both changes),
  and moved WB-030's new completion scene onto `/fixture/acme` too.
