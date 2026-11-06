# CHG-08 — `cloud auth login` reads the API secret from stdin

| Area | Needed by | Fallback in the app |
| --- | --- | --- |
| `cloud auth login` (`AuthCommands::Login` in `src/cloud/auth.rs`) | WB-016 (API-key login), and any script, CI job or agent that saves a key without a TTY | Drive `cloud auth login --interactive` over a PTY (`wb_term::Pty`) |

## Problem

Saving an API key with `cloud auth login` takes the secret in one of two ways today: `--api-key K --api-secret S`
(the secret is in argv, so it shows in `ps`, shell history, CI logs and any wrapper's command log), or
`--interactive`, which prints `API Key: `, reads the key from stdin with `read_line`, then prints `API Secret: `
and reads the secret with `rpassword::read_password()`, which reads `/dev/tty`, not stdin. So a non-TTY caller
cannot pipe the secret in: the workbench has to run the login inside a pseudo-terminal and answer prompts by
matching their text, a scraping contract nobody documents. The `CLICKHOUSE_CLOUD_API_KEY`/`_SECRET` variables
authenticate single commands but are never saved by `login`.

## Proposal

```
clickhousectl cloud auth login --api-key <KEY> --api-secret-stdin [--json]
```

- `--api-secret-stdin` (bool): read the secret from stdin until EOF, strip one trailing `\n` or `\r\n`, and use it
  exactly as `--api-secret` would be used: verify with whoami, save to `<cwd>/.clickhouse/credentials.json` only if
  the API does not reject it, print the same `{saved, identity, verification, warning?}` report.
- Requires `--api-key`; conflicts with `--api-secret` and `--interactive` (clap `requires` / `conflicts_with`, so
  misuse is a usage error, exit 2). An empty secret after stripping is a usage error with the message pattern
  `login_validation_error` already uses for `--api-secret ""`. A secret containing a newline other than the trailing
  one is rejected (it is almost certainly a pasted file).
- Stdin is read with a bounded buffer (for example 4 KiB); more is a usage error. The secret is held in a
  zeroizing buffer and never echoed, logged or put in an error message; the exit codes are today's (0, 1, 4 when
  the key is rejected and not saved).
- Works the same with stdin a pipe, a file or a TTY (on a TTY it waits for EOF, Ctrl-D; `--interactive` stays the
  friendly path for people).
- Telemetry and the journal (CHG-02) record the flag name `api-secret-stdin` only.

## Tests

- Clap (`src/cloud/auth.rs`, next to the definition): `--api-key K --api-secret-stdin` parses;
  `--api-secret-stdin` without `--api-key`, with `--api-secret`, or with `--interactive` is rejected; existing
  `login_validation_error` cases unchanged.
- Pure logic (inline `mod tests` in `src/cloud/auth.rs`): the stdin reader strips exactly one trailing `\n`/`\r\n`,
  rejects empty input, an embedded newline and input over the bound, and never includes the secret in the error.
- Cloud subprocess + wiremock (`tests/cli_request_shape_test.rs`): spawn the binary in a temp cwd with the secret on
  piped stdin; the whoami request carries the key pair; `credentials.json` holds it; stdout, stderr and the
  telemetry payload never contain the secret; a 401 exits 4 and writes no file; `--json` prints the report object.
- Help: structural assertions only (the `cli-help-text` skill); the login CONTEXT block keeps its line budget.

## Docs to update

`docs/reference/authentication.md` (API-key login: add the stdin form next to `--interactive`, and say why argv is
worse), `docs/reference/automation.md` (non-interactive login for scripts and CI), help text through the
`cli-help-text` skill (flag help, and the CONTEXT line for `--api-key/--api-secret` points at the stdin form).

## Open questions

- Should the key id also be readable from stdin (`--credentials-stdin` taking `KEY\nSECRET`)? The key id is not a
  secret and is useful in the command log; recommend secret only.
- Should `login` also save `CLICKHOUSE_CLOUD_API_KEY`/`_SECRET` from the environment (`--from-env`)? Environment
  values are visible to the same user through process inspection and are inherited by children; recommend stdin
  only for now.
- Should `--interactive` read the secret from stdin when stdin is not a TTY, instead of a new flag? It would change a
  documented prompt flow silently; recommend the explicit flag.
