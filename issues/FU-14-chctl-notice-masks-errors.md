# FU-14 — chctl's update notice masks real errors (schema pane showed "run clickhousectl update")

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M2 | wb-chctl, wb-app | S | WB-004, WB-024-c, WB-029 | — |

## Summary

Found by the user in the real app: expanding a database's tables in the Schema pane on a Cloud service showed only
"There is a new version of clickhousectl. Update with `clickhousectl update`." The same action worked on another
service. Cause: clickhousectl prints that notice to stderr at the very end of every command that runs without
`--json` (`update::print_cached_update_notice`, gated by `should_show_update_notice`). When such a command fails
without a JSON envelope, `wb_chctl::error::map_exit` sets the message to `last_line(stderr)`, which is the notice. So
a real failure (the Cloud Query API call behind the Schema pane on that service) was replaced by the notice, and the
person never saw the actual error.

clickhousectl itself is out of scope (it is not changed from `workbench/`); the app must be robust to the notice.

## Fixes

1. **Strip the notice from stderr** before any parsing in `wb-chctl`: drop the update-notice line(s) and the blank
   line before them (match the stable prefix "There is a new version of clickhousectl"; keep the matcher in one
   place with a comment pointing at `update.rs`). Apply it in `map_exit` (all exit codes: `last_line`, envelope
   parsing, `Crashed.stderr_tail`) and anywhere else stderr becomes user-visible text (runner, PTY login output,
   command log `stderr_tail`).
2. **Never show an empty message.** If stripping leaves nothing, the message is "clickhousectl exited <code> with no
   error message", with the redacted stderr tail in details.
3. **Prefer `--json` where chctl supports it** for invocations whose stdout the app doesn't need as data (so chctl
   both suppresses the notice and gives a structured error). Check each invocation the app builds against
   `design/03-chctl-contract.md`; don't add `--json` where it changes the data format the app parses (e.g. query
   output formats) — item 1 covers those.
4. **Schema pane error.** The Schema pane's per-database load error uses the shared error envelope (message, Details
   with the stderr tail, Retry), not the bare message line, so the real cause is readable.
5. **Notice, once.** Optionally surface "A newer clickhousectl is available" once per session as a muted note in the
   command log or About, never as an error. Skip if it needs new state beyond a bool.

## Acceptance criteria

- [ ] Unit tests in `wb-chctl` error.rs: stderr ending with the notice (exit 1 without envelope, exit 1 with envelope,
      exit 4, crash) gives the real last line / envelope; notice-only stderr gives the item-2 message.
- [ ] Runtime test: a FakeChctl scenario where the schema tables query fails with "Code: 497 … ACCESS_DENIED" plus the
      notice shows the 497 message in the Schema pane, with Retry. New scene `schema-error-notice`, PNG looked at.
- [ ] `scripts/check.sh` green.
- [ ] No live Cloud calls. If a live read-only check is wanted, it may only target the CLICKHOUSECTL_CLI org
      (`5fae43a3-8a6e-49c4-b317-6e139718b9a3`), never any other org.

## Files

`wb-chctl/src/{error.rs,runner.rs,envelope.rs}` (+ a small `notice.rs` if cleaner), `wb-app/src/features/schema`,
`wb-core` command log only if it stores raw stderr, fixtures under `fixtures/scenarios/`.

## Log

## Log


- 2026-11-07 — merged. Found by the user in the real app: a failed Schema-pane load on a Cloud service showed only
  chctl's "There is a new version…" notice, because `map_exit` took the last stderr line. Landed: `wb-chctl/notice.rs`
  (the one place that knows the notice; `strip` before `map_exit` for every exit code), "clickhousectl exited N with
  no error message" fallback with the stderr tail in details, PTY login last line skips it; `--json` audit (all data
  invocations already pass it; query paths can't, stripping covers them); Schema pane `LoadError` with Details/Retry
  and an inspector error card; scene `schema-error-notice`; contract row in 03-chctl-contract.md. Item 5 (optional
  once-per-session notice) skipped. Passed round 1.
