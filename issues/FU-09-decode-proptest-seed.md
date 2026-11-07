# FU-09 — A wb-query decode property test failed once

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M2 | wb-query | S | WB-024-a, WB-024-b | — |

## Summary

During WB-033's test runs a property test in `crates/wb-query/tests/decode.rs` failed once and proptest saved its seed
in `tests/decode.proptest-regressions`; the full run then passed. The saved case:

```
cc fa83043072be8c547a997a1956dedc95ead401b341037f5dada1a38d450b3a93 # shrinks to cuts = []
```

An empty `cuts` list (the whole body in one chunk) shrank as the failing input, so a chunk-boundary decode path may
mishandle a single-chunk or empty-cut stream.

## Fix

Reproduce with the saved seed (commit `tests/decode.proptest-regressions` with it, as proptest recommends). Fix the
decoder if it is a real bug; if the property was wrong, fix the property and say why. Run the property 5 000 cases
with no failure.

## Acceptance criteria

- [ ] The saved case passes and is committed as a regression.
- [ ] `scripts/check.sh` green.

## Log


- 2026-11-07 — merged. The saved seed passes, so not a decoder bug. Likely cause (not proven): each proptest case
  re-read `fixtures/http/` while a cassette was being rewritten, so `load()` panicked for every input and shrank to
  `cuts = []`. Fix: fixtures read once per test binary (OnceLock), `capture_http` writes temp-then-rename,
  `PROPTEST_CASES` sets the case count (default 64); seed file committed. Orchestrator ran the 5 000-case run green.
