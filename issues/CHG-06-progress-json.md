# CHG-06 — JSON-lines progress for install and pull

| Area | Needed by | Fallback in the app |
| --- | --- | --- |
| `local install`, `local use`, `local clickhouse start` (auto-install), `local postgres start` and `local install postgres@<tag>` (image pull), `update` | WB-010 (job progress), WB-013, WB-014, WB-015, WB-004 | Indeterminate spinner |

## Problem

Installing a ClickHouse version (~150 MB) or pulling a Postgres image takes tens of seconds. In human mode chctl
draws an `indicatif` bar or Docker-style lines; in JSON mode (`--json` or a detected agent) both are silenced
(`structured_output` hides the bar; `PullProgressMode::Silent`), so a program gets nothing until the final object.
The workbench can only show a spinner, and an agent can't tell a slow download from a hang.

## Proposal

A `--progress <MODE>` flag (`value_enum`: `auto`, `jsonl`, `none`; default `auto` = today's behaviour) on the commands
above. With `jsonl`, progress goes to **stderr** as one JSON object per line; stdout keeps the single result object.

```json
{"progress":{"op":"install","phase":"resolve","version":"latest"}}
{"progress":{"op":"install","phase":"download","artifact":"clickhouse 26.9.1.1312 macos-aarch64","bytes_done":52428800,"bytes_total":157286400}}
{"progress":{"op":"install","phase":"extract"}}
{"progress":{"op":"install","phase":"done","version":"26.9.1.1312"}}
{"progress":{"op":"postgres_pull","phase":"pull","image":"postgres:18","layers_done":3,"layers_total":7,"bytes_done":41943040,"bytes_total":null}}
{"progress":{"op":"start","phase":"wait_ready","name":"default","elapsed_ms":2100,"timeout_ms":30000}}
```

- The top-level key `progress` never collides with the error envelope's `error`; on failure the envelope is still the
  last JSON object on stderr, which the automation reference already allows ("progress … diagnostics can precede the
  object").
- `op`: `install`, `postgres_pull`, `start`, `update`. `phase`: `resolve`, `download`, `verify`, `extract`, `install`,
  `pull`, `wait_ready`, `done`. Every phase change is emitted; within a phase at most 10 lines a second, plus a final
  line at 100%. `bytes_total` is `null` when the server sends no length (Docker layers often don't).
- Content is names and numbers only: version, artifact name, image reference, server name. No download URLs, local
  paths, registry credentials or Docker daemon text.
- `none` silences progress in every mode (for CI logs). `auto` stays as today, so nothing changes for existing users.

## Tests

- Clap: `try_parse_from` for `--progress` on each listed command: default `auto`, the three values, rejection of others.
- Pure logic: inline tests for the reporter with a fake clock (throttling, phase lines always emitted, final 100% line,
  `bytes_total: null`), and for mapping Docker pull JSON messages (existing `progress_detail` parsing in
  `src/local/docker.rs`) to `layers_done`/`bytes_done`.
- Local subprocess: extend `tests/local_docker_pull_progress_test.rs` (fake Docker) for `--progress jsonl` with and
  without `--json`; extend `tests/local_install_local_first_test.rs` (mock download server) to assert ordered phases,
  monotonic `bytes_done`, a clean stdout result object, and the envelope last on a failed download (`download_failed`).
- Classifier entries only if new files are added.

## Docs to update

`docs/reference/automation.md` ("Check status and stderr": the progress line format and the guarantee that the
envelope stays last), `docs/guides/local-development.md` (installing versions), help text through the `cli-help-text`
skill (the flag's one-line help; no CONTEXT line needed).

## Open questions

- Should `--json` imply `--progress jsonl`? It would give agents liveness for free, but adds stderr lines existing
  scripts may not expect. Recommend opt-in now, reconsider once agents are observed handling it.
- An env var (`CLICKHOUSECTL_PROGRESS=jsonl`) for wrappers that can't add flags to every call? The workbench always
  builds argv, so not needed for it.
- Cloud long operations stay poll-based (no `--wait`, per the automation reference); this issue does not add
  progress for them.
