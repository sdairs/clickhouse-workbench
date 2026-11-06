# WB-NNN — Title

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M? | wb-… | S/M/L | WB-… | WB-… |

## Summary

Two or three sentences: what this adds and where a person sees it.

## Why

The user problem it solves, tied to a persona or a vision item in [00-vision.md](../design/00-vision.md).

## User stories

- As a <persona>, I <do something> so that <outcome>.

## Behaviour

The precise spec. States, transitions, edge cases, empty and error states, keyboard behaviour. Tables and
wireframes welcome. Say what happens when chctl fails, when a target is unreachable, and when data is huge.

## Data and commands

- clickhousectl commands (exact argv, `--json`) and the fields read — checked against `--help`.
- SQL run against ClickHouse (exact queries against `system.*`).
- Types added or changed (Rust signatures for the public surface of the crate).

## UI

Wireframe, the Rune / rune-kit components used, element keys that tests rely on, scenes to add.

## Acceptance criteria

Checkable statements. Each one names how it is checked: unit test, `rune::Runtime` test, `--tree` assertion,
`--snap` reviewed, scripted walkthrough.

- [ ] …

## Out of scope

What this issue deliberately does not do, and which issue does it instead.

## Files

The files and modules this issue owns (creates or is the main editor of), and the shared registration points it
touches with one line each.

## Notes

Risks, open questions, links to Rune docs sections or clickhousectl references.
